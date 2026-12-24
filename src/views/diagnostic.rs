//! Rustc-style rendering of lint findings for the CLI.
//!
//! Uses `annotate-snippets` (the renderer the Rust compiler itself uses) to
//! print each finding with a `severity[CODE]:` header, the offending source
//! line from the ViewDefinition JSON, and a caret underline. A finding has the
//! JSON pointer of the value it is about; where that value is in the source is
//! found by reading the JSON again.

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::ops::Range;

use annotate_snippets::{AnnotationKind, Group, Level, Renderer, Snippet};
use fhir_pipes_sof_lint::{Finding, Severity};
use serde_json::value::RawValue;

/// Whether coloured output should be used: not forced off, `NO_COLOR` unset,
/// and the stream is a TTY.
pub fn use_color(force_no_color: bool) -> bool {
    if force_no_color || std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::io::stdout().is_terminal()
}

fn level_of(severity: Severity) -> Level<'static> {
    match severity {
        Severity::Error => Level::ERROR,
        Severity::Warning => Level::WARNING,
    }
}

/// The bytes of `source` that `finding` is about: the part of a string it
/// names, the string without its quotes, or a whole object.
fn find_span(source: &str, finding: &Finding) -> Option<Range<usize>> {
    let value = value_at(source, finding.pointer.as_deref()?)?;
    let text = &source[value.clone()];
    if !text.starts_with('"') {
        return Some(value);
    }
    let inside = value.start + 1..value.end - 1;
    match &finding.span {
        // An escape is longer in the source than in the string.
        Some(span) if !text.contains('\\') && span.end <= inside.len() => {
            Some(inside.start + span.start..inside.start + span.end)
        }
        _ => Some(inside),
    }
}

/// The bytes of the JSON value at `pointer`, or of the nearest one around it
/// that there is. The pointers of findings need no escapes.
fn value_at(source: &str, pointer: &str) -> Option<Range<usize>> {
    let mut value: &RawValue = serde_json::from_str(source).ok()?;
    for step in pointer.split('/').skip(1) {
        let inner: Option<&RawValue> = match step.parse::<usize>() {
            Ok(i) => serde_json::from_str::<Vec<&RawValue>>(value.get())
                .ok()
                .and_then(|items| items.get(i).copied()),
            Err(_) => serde_json::from_str::<BTreeMap<String, &RawValue>>(value.get())
                .ok()
                .and_then(|fields| fields.get(step).copied()),
        };
        match inner {
            Some(inner) => value = inner,
            None => break,
        }
    }
    // Each value borrows from `source`.
    let start = value.get().as_ptr() as usize - source.as_ptr() as usize;
    Some(start..start + value.get().len())
}

/// The line and column of byte `at`, each counted from 1, the column in
/// characters.
pub fn position(source: &str, at: usize) -> (usize, usize) {
    let before = &source[..at];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (
        before.matches('\n').count() + 1,
        before[line_start..].chars().count() + 1,
    )
}

/// Render findings against the source as a rustc-style report.
pub fn render_findings(origin: &str, source: &str, findings: &[Finding], color: bool) -> String {
    let renderer = if color {
        Renderer::styled()
    } else {
        Renderer::plain()
    };

    let mut out = String::new();
    for f in findings {
        let level = level_of(f.severity);
        let span = find_span(source, f);
        let help = f.help_url.as_ref().map(|u| format!("see {u}"));

        let mut message = Group::with_title(level.primary_title(&f.message).id(&f.code));
        if let Some(span) = span {
            let snippet = Snippet::source(source)
                .path(origin)
                .fold(true)
                .annotation(AnnotationKind::Primary.span(span));
            message = message.element(snippet);
        }
        if let Some(help) = &help {
            message = message.element(Level::HELP.message(help));
        }
        out.push_str(&renderer.render(&[message]));
        out.push('\n');
    }
    out
}

/// Render findings as a machine-readable JSON array.
pub fn render_findings_json(source: &str, findings: &[Finding]) -> String {
    let items: Vec<serde_json::Value> = findings
        .iter()
        .map(|f| {
            let mut item = serde_json::json!({
                "code": f.code,
                "severity": f.severity.to_string(),
                "message": f.message,
                "location": f.location,
                "pointer": f.pointer,
                "helpUrl": f.help_url,
            });
            if let Some(span) = find_span(source, f) {
                let (line, column) = position(source, span.start);
                let (end_line, end_column) = position(source, span.end);
                item["line"] = line.into();
                item["column"] = column.into();
                item["endLine"] = end_line.into();
                item["endColumn"] = end_column.into();
            }
            if let Some(replacement) = &f.replacement {
                item["replacement"] = replacement.as_str().into();
            }
            item
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::Value::Array(items)).unwrap_or_default()
}

/// Render findings as SARIF 2.1.0 for CI code-scanning ingestion. `origin` is
/// the analysed file, used as the result artifact URI.
pub fn render_findings_sarif(origin: &str, source: &str, findings: &[Finding]) -> String {
    // Unique rules (id -> helpUri) for tool.driver.rules.
    let mut rules: BTreeMap<&str, Option<&str>> = BTreeMap::new();
    for f in findings {
        rules
            .entry(f.code.as_str())
            .or_insert(f.help_url.as_deref());
    }
    let rule_objs: Vec<serde_json::Value> = rules
        .iter()
        .map(|(id, help)| {
            let mut r = serde_json::json!({ "id": id });
            if let Some(uri) = help {
                r["helpUri"] = serde_json::json!(uri);
            }
            r
        })
        .collect();

    let results: Vec<serde_json::Value> = findings
        .iter()
        .map(|f| {
            let level = match f.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            };
            let mut result = serde_json::json!({
                "ruleId": f.code,
                "level": level,
                "message": { "text": f.message },
                "locations": [{
                    "physicalLocation": {
                        "artifactLocation": { "uri": origin }
                    }
                }],
            });
            if let Some(span) = find_span(source, f) {
                let (line, column) = position(source, span.start);
                let (end_line, end_column) = position(source, span.end);
                result["locations"][0]["physicalLocation"]["region"] = serde_json::json!({
                    "startLine": line,
                    "startColumn": column,
                    "endLine": end_line,
                    "endColumn": end_column,
                });
            }
            if let Some(loc) = &f.location {
                result["locations"][0]["logicalLocations"] = serde_json::json!([{ "name": loc }]);
            }
            result
        })
        .collect();

    let sarif = serde_json::json!({
        "version": "2.1.0",
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "octofhir-sof",
                    "informationUri": "https://github.com/octofhir/sof",
                    "version": env!("CARGO_PKG_VERSION"),
                    "rules": rule_objs,
                }
            },
            "results": results,
        }],
    });
    serde_json::to_string_pretty(&sarif).unwrap_or_default()
}

/// A green status line (e.g. `valid`), plain when colour is off.
pub fn ok(msg: &str, color: bool) -> String {
    paint(msg, "32", color)
}

/// A green/red PASS or FAIL marker.
pub fn marker(pass: bool, color: bool) -> String {
    if pass {
        paint("PASS", "32", color)
    } else {
        paint("FAIL", "31", color)
    }
}

fn paint(msg: &str, code: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{msg}\x1b[0m")
    } else {
        msg.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fhir_pipes_sof_lint::Finding;

    #[test]
    fn caret_when_locatable() {
        let source = r#"{"select":[{"column":[{"name":"id","path":"name.family"}]}]}"#;
        let findings = vec![
            Finding::fhir("FH04", Severity::Error, "array into scalar")
                .at("id")
                .pointing("/select/0/column/0/path"),
        ];
        let out = render_findings("view.json", source, &findings, false);
        assert!(out.contains("FH04"));
        assert!(out.contains("^"), "expected a caret underline:\n{out}");
        assert!(out.contains("name.family"));
    }

    #[test]
    fn a_finding_has_the_place_of_what_it_is_about() {
        let source = "{\n  \"é\": \"name\", \"select\": [\n    {\"path\": \"name.frist()\"}]}";
        let at = |pointer: &str, span| {
            let mut f = Finding::fhir("FH12", Severity::Error, "x").pointing(pointer);
            f.span = span;
            let json: serde_json::Value =
                serde_json::from_str(&render_findings_json(source, &[f])).unwrap();
            ["line", "column", "endLine", "endColumn"].map(|k| json[0][k].as_u64().unwrap())
        };
        assert_eq!(at("/select/0/path", Some(5..10)), [3, 20, 3, 25]);
        assert_eq!(at("/select/0/path", None), [3, 15, 3, 27]);
        assert_eq!(at("/é", None), [2, 9, 2, 13]);
        // What is not there is reported on what should have it.
        assert_eq!(at("/select/0/name", None), [3, 5, 3, 29]);
    }

    #[test]
    fn falls_back_without_location() {
        let findings = vec![Finding::fhir("FH10", Severity::Error, "no columns")];
        let out = render_findings("view.json", "{}", &findings, false);
        assert!(out.contains("FH10"));
        assert!(out.contains("no columns"));
        assert!(!out.contains("^"));
    }

    #[test]
    fn warning_with_unicode_location_and_help_is_plain() {
        let source = r#"{"path":"имя.family"}"#;
        let finding = Finding {
            code: "FH01".into(),
            message: "unknown element".into(),
            severity: Severity::Warning,
            location: Some("имя.family".into()),
            pointer: Some("/path".into()),
            span: None,
            replacement: None,
            help_url: Some("https://example.com/help".into()),
        };
        let out = render_findings("view.json", source, &[finding], false);
        assert!(out.contains("warning[FH01]"), "{out}");
        assert!(out.contains("имя.family"));
        assert!(out.contains("^"));
        assert!(out.contains("https://example.com/help"));
        assert!(!out.contains('\u{1b}'));
    }

    #[test]
    fn machine_reports_keep_their_public_fields() {
        let findings = vec![Finding::fhir("FH04", Severity::Error, "array into scalar").at("name")];
        let json: serde_json::Value =
            serde_json::from_str(&render_findings_json("{}", &findings)).unwrap();
        assert_eq!(json[0]["code"], "FH04");
        assert_eq!(json[0]["severity"], "error");
        assert_eq!(json[0]["message"], "array into scalar");
        assert_eq!(json[0]["location"], "name");
        assert!(json[0]["helpUrl"].as_str().unwrap().contains("fh04"));
        let sarif: serde_json::Value =
            serde_json::from_str(&render_findings_sarif("view.json", "{}", &findings)).unwrap();
        assert_eq!(sarif["version"], "2.1.0");
        let run = &sarif["runs"][0];
        assert_eq!(run["tool"]["driver"]["rules"][0]["id"], "FH04");
        assert_eq!(run["results"][0]["level"], "error");
        assert_eq!(
            run["results"][0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "view.json"
        );
    }
}
