// ABOUTME: Tries a view that is being written: checks it, and runs it on the first resources of an export.
// ABOUTME: Holds no window code; fhir-pipes does the work, on private temporary files.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::cases;
use crate::fields::Types;
use crate::process::{Call, Event, Outcome};
use crate::tables::{Rows, read_rows};

/// The most rows of a trial that are shown.
const ROWS: usize = 10_000;
/// The column that says which resource a row came from. It is added to the
/// view for the trial and taken out of its rows.
const SOURCE: &str = "fhir_pipes_source";

/// The first resources of one type in an export's folder.
pub struct Sample {
    pub folder: PathBuf,
    pub resource: String,
    pub size: usize,
    lines: Vec<String>,
    by_id: HashMap<String, usize>,
    file: tempfile::NamedTempFile,
}

impl Sample {
    pub fn read(folder: &Path, resource: &str, size: usize) -> Result<Sample, String> {
        #[derive(Deserialize)]
        struct Id {
            id: Option<String>,
        }
        let name = format!("{resource}.ndjson");
        let failed = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::NotFound => format!("The folder has no {name}."),
            _ => format!("Could not read {name}: {e}"),
        };
        let export = std::fs::File::open(folder.join(&name)).map_err(failed)?;
        let mut file = tempfile::Builder::new()
            .suffix(".ndjson")
            .tempfile()
            .map_err(failed)?;
        let mut lines = Vec::new();
        let mut by_id = HashMap::new();
        for line in BufReader::new(export).lines().take(size) {
            let line = line.map_err(failed)?;
            writeln!(file, "{line}").map_err(failed)?;
            if let Ok(Id { id: Some(id) }) = serde_json::from_str(&line) {
                by_id.insert(id, lines.len());
            }
            lines.push(line);
        }
        file.flush().map_err(failed)?;
        Ok(Sample {
            folder: folder.to_path_buf(),
            resource: resource.to_string(),
            size,
            lines,
            by_id,
            file,
        })
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// The resource with this id, as it is in the export.
    pub fn resource(&self, id: &str) -> Option<&str> {
        self.by_id.get(id).map(|i| self.lines[*i].as_str())
    }
}

/// A place in a view's text. Lines and columns count from 0, columns in
/// characters; the end is just after the last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// Something wrong, or likely wrong, with a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Else it is a warning, and the view can be used.
    pub error: bool,
    /// The rule it breaks, such as FH01.
    pub code: Option<String>,
    pub message: String,
    pub span: Option<Span>,
    /// What to put at `span` instead.
    pub replacement: Option<String>,
    /// The JSON pointer of what it is about.
    pub pointer: Option<String>,
}

impl Problem {
    pub fn error(message: String) -> Problem {
        Problem {
            error: true,
            code: None,
            message,
            span: None,
            replacement: None,
            pointer: None,
        }
    }
}

/// A finding of `fhir-pipes views lint --json`. Versions before 0.9 do not
/// say where it is.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Finding {
    code: String,
    severity: String,
    message: String,
    line: Option<u32>,
    column: Option<u32>,
    end_line: Option<u32>,
    end_column: Option<u32>,
    replacement: Option<String>,
    pointer: Option<String>,
}

impl From<Finding> for Problem {
    fn from(f: Finding) -> Problem {
        let from_0 = |n: Option<u32>| n.map(|n| n.saturating_sub(1));
        let span = (|| {
            Some(Span {
                line: from_0(f.line)?,
                column: from_0(f.column)?,
                end_line: from_0(f.end_line)?,
                end_column: from_0(f.end_column)?,
            })
        })();
        Problem {
            error: f.severity == "error",
            code: Some(f.code),
            message: f.message,
            span,
            replacement: f.replacement,
            pointer: f.pointer,
        }
    }
}

/// An error of a JSON parser: what is wrong, and where when its message says.
fn placed(message: &str) -> Problem {
    let parts = message.rsplit_once(" at line ").and_then(|(what, at)| {
        let (line, column) = at.split_once(" column ")?;
        let line = line.parse::<u32>().ok()?.saturating_sub(1);
        let column = column.trim().parse::<u32>().ok()?.saturating_sub(1);
        Some((what, line, column))
    });
    match parts {
        None => Problem::error(message.to_string()),
        Some((what, line, column)) => Problem {
            span: Some(Span {
                line,
                column,
                end_line: line,
                end_column: column + 1,
            }),
            ..Problem::error(what.to_string())
        },
    }
}

/// The rows a view made of a sample.
pub struct Made {
    pub rows: Rows,
    /// The id of the resource each row came from.
    pub sources: Vec<String>,
    pub sample: Arc<Sample>,
}

/// What came of trying a view.
pub struct Trial {
    pub problems: Vec<Problem>,
    /// Its rows and the time the run took, or why there are none. `None`
    /// when it was only checked, or has an error that keeps it from running.
    pub made: Option<Result<(Made, Duration), String>>,
}

/// What to run a view on.
#[derive(Clone)]
pub enum Data {
    /// Only check it.
    None,
    /// An export's folder, and how many of its resources to read.
    Export(PathBuf, usize),
}

/// Checks the view in `text` and runs it. `earlier` is the sample of the last
/// trial, used again when it is the right one. Dropping the future stops
/// what it started.
pub async fn run(
    program: PathBuf,
    text: String,
    data: Data,
    earlier: Option<Arc<Sample>>,
) -> Trial {
    let view: Value = match serde_json::from_str(&text) {
        Ok(view) => view,
        Err(e) => {
            return Trial {
                problems: vec![placed(&e.to_string())],
                made: None,
            };
        }
    };
    let (problems, made) = match TempDir::new().map(Arc::new) {
        Err(e) => (
            vec![Problem::error(format!(
                "Could not make a temporary folder: {e}"
            ))],
            None,
        ),
        Ok(dir) => {
            // Both are started, then waited for.
            let checking = start_check(&program, dir.path(), &text);
            let made = match data {
                Data::None => None,
                Data::Export(folder, size) => {
                    Some(make_rows(&program, &dir, &view, &folder, size, earlier).await)
                }
            };
            (finish_check(checking).await, made)
        }
    };
    // Why it failed is among the problems, said better.
    let known = problems.iter().any(|p| p.error);
    Trial {
        problems,
        made: made.filter(|made| made.is_ok() || !known),
    }
}

pub struct Started {
    /// Stops the program when dropped.
    _run: crate::process::Run,
    events: async_channel::Receiver<Event>,
    at: Instant,
}

pub struct Ended {
    pub out: String,
    pub err: Vec<String>,
    pub outcome: Outcome,
    pub took: Duration,
}

impl Ended {
    /// Why it failed: the last thing it said.
    pub fn why(&self) -> String {
        let line = self.err.iter().rev().find(|line| !line.trim().is_empty());
        match (line, &self.outcome) {
            (Some(line), _) => line.trim_start_matches("fhir-pipes: ").to_string(),
            (None, Outcome::Failed(why)) => why.clone(),
            (None, _) => "it was stopped".to_string(),
        }
    }
}

/// Starts fhir-pipes, whose output [`end`] collects.
pub fn start(program: &Path, call: impl Into<Call>) -> Result<Started, String> {
    let at = Instant::now();
    let (run, events) = call
        .into()
        .start(program)
        .map_err(|e| format!("Could not run {}: {e}", program.display()))?;
    Ok(Started {
        _run: run,
        events,
        at,
    })
}

pub async fn end(started: Started) -> Ended {
    end_with(started, |_| false).await
}

/// As [`end`], with `take` given each line of standard error first. What it
/// takes in, for which it says `true`, is not collected.
pub async fn end_with(started: Started, mut take: impl FnMut(&str) -> bool) -> Ended {
    let mut ended = Ended {
        out: String::new(),
        err: Vec::new(),
        outcome: Outcome::Stopped,
        took: Duration::ZERO,
    };
    while let Ok(event) = started.events.recv().await {
        match event {
            Event::Out(line) => {
                ended.out.push_str(&line);
                ended.out.push('\n');
            }
            Event::Err(line) if take(&line) => {}
            Event::Err(line) => ended.err.push(line),
            Event::Ended(outcome) => {
                ended.outcome = outcome;
                break;
            }
        }
    }
    ended.took = started.at.elapsed();
    ended
}

fn start_check(program: &Path, dir: &Path, text: &str) -> Result<Started, String> {
    let file = dir.join("view.json");
    std::fs::write(&file, text).map_err(|e| format!("Could not write a temporary file: {e}"))?;
    start(
        program,
        vec!["views".into(), "lint".into(), file.into(), "--json".into()],
    )
}

async fn finish_check(checking: Result<Started, String>) -> Vec<Problem> {
    let ended = match checking {
        Ok(started) => end(started).await,
        Err(why) => return vec![Problem::error(why)],
    };
    match serde_json::from_str::<Vec<Finding>>(&ended.out) {
        Ok(findings) => {
            let mut problems: Vec<Problem> = findings.into_iter().map(Problem::from).collect();
            problems.sort_by_key(|p| (!p.error, p.span.map(|s| (s.line, s.column))));
            problems
        }
        // It could not be read as a view. The file's name is the app's.
        Err(_) => {
            let why = ended.why();
            let what = why
                .split_once("view.json: ")
                .map_or(why.as_str(), |(_, what)| what);
            vec![placed(what)]
        }
    }
}

async fn make_rows(
    program: &Path,
    dir: &Arc<TempDir>,
    view: &Value,
    folder: &Path,
    size: usize,
    earlier: Option<Arc<Sample>>,
) -> Result<(Made, Duration), String> {
    let Some(resource) = view["resource"].as_str().filter(|r| is_type_name(r)) else {
        return Err("The view does not say which resources it reads.".to_string());
    };
    let same = |s: &Arc<Sample>| s.folder == folder && s.resource == resource && s.size == size;
    let sample = match earlier.filter(same) {
        Some(sample) => sample,
        None => Arc::new(Sample::read(folder, resource, size)?),
    };
    let mut view = view.clone();
    if let Some(selects) = view["select"].as_array_mut() {
        selects.push(json!({"column": [
            {"name": SOURCE, "path": "getResourceKey()", "type": "string"}
        ]}));
    }
    let (file, out) = (dir.path().join("run.json"), dir.path().join("rows.csv"));
    std::fs::write(&file, view.to_string())
        .map_err(|e| format!("Could not write a temporary file: {e}"))?;
    let args = vec![
        "views".into(),
        "run".into(),
        file.into(),
        "--input".into(),
        sample.file.path().into(),
        "--out".into(),
        out.clone().into(),
    ];
    let call = Call::new(args, Vec::new()).keeping(dir);
    let ended = end(start(program, call)?).await;
    if ended.outcome != Outcome::Succeeded {
        return Err(ended.why());
    }
    let mut rows = read_rows(&out, ROWS).map_err(|e| format!("Could not read the rows: {e}"))?;
    let sources = match rows.columns.last() {
        Some(last) if last == SOURCE => {
            rows.columns.pop();
            rows.rows
                .iter_mut()
                .map(|row| row.pop().unwrap_or_default())
                .collect()
        }
        _ => Vec::new(),
    };
    Ok((
        Made {
            rows,
            sources,
            sample,
        },
        ended.took,
    ))
}

/// Runs the tests in `doc`, a file of the SQL-on-FHIR test format, with the
/// view in `text`. Gives how each ended, and the time the run took. Dropping
/// the future stops the run.
pub async fn test(
    program: PathBuf,
    text: String,
    doc: Value,
) -> Result<(Vec<cases::Ended>, Duration), String> {
    let unwritten = |e: std::io::Error| format!("Could not write a temporary file: {e}");
    let dir = TempDir::new().map_err(unwritten)?;
    let (view, tests) = (dir.path().join("view.json"), dir.path().join("tests.json"));
    std::fs::write(&view, text).map_err(unwritten)?;
    std::fs::write(&tests, doc.to_string()).map_err(unwritten)?;
    let args = vec![
        "views".into(),
        "test".into(),
        tests.into(),
        "--view".into(),
        view.into(),
        "--json".into(),
    ];
    let ended = end(start(&program, args)?).await;
    // It also ends as failed when only a test did.
    let results = serde_json::from_str(&ended.out).map_err(|_| ended.why())?;
    Ok((results, ended.took))
}

/// The types of resource there are.
pub async fn types(program: PathBuf) -> Result<Vec<String>, String> {
    let args = vec!["views".into(), "fields".into(), "--json".into()];
    let ended = end(start(&program, args)?).await;
    serde_json::from_str(&ended.out).map_err(|_| ended.why())
}

/// The fields of a resource type and of the types they lead to.
pub async fn fields(program: PathBuf, resource: String) -> Result<Types, String> {
    let args = vec![
        "views".into(),
        "fields".into(),
        resource.into(),
        "--json".into(),
    ];
    let ended = end(start(&program, args)?).await;
    serde_json::from_str(&ended.out).map_err(|_| ended.why())
}

/// Whether it can be a resource type, which is also a file's name here.
fn is_type_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::tests::script;

    fn export(dir: &Path) -> PathBuf {
        let export = dir.join("export");
        std::fs::create_dir(&export).unwrap();
        let lines: String = (0..5)
            .map(|i| format!("{{\"resourceType\":\"Patient\",\"id\":\"p{i}\"}}\n"))
            .collect();
        std::fs::write(export.join("Patient.ndjson"), lines).unwrap();
        export
    }

    const VIEW: &str = r#"{"resourceType":"ViewDefinition","name":"V","resource":"Patient",
        "select":[{"column":[{"name":"id","path":"id"}]}]}"#;

    fn try_view(program: &Path, text: &str, data: Data) -> Trial {
        gpui_kit::block_on(run(program.to_path_buf(), text.to_string(), data, None))
    }

    #[test]
    fn rows_come_with_the_resource_they_were_made_of() {
        let dir = tempfile::tempdir().unwrap();
        // The run gets the view with the source column, and three resources.
        let program = script(
            dir.path(),
            r#"if [ "$2" = lint ]; then echo '[]'; exit; fi
grep -q fhir_pipes_source "$3" || exit 9
(echo id,fhir_pipes_source; sed 's/.*"id":"\(p[0-9]*\)".*/x\1,\1/' "$5") > "$7""#,
        );
        let trial = try_view(&program, VIEW, Data::Export(export(dir.path()), 3));
        assert!(trial.problems.is_empty(), "{:?}", trial.problems);
        let (made, _) = trial.made.unwrap().unwrap();
        assert_eq!(made.rows.columns, ["id"]);
        assert_eq!(made.rows.rows, [["xp0"], ["xp1"], ["xp2"]]);
        assert_eq!(made.sources, ["p0", "p1", "p2"]);
        assert_eq!(made.sample.len(), 3);
        assert!(made.sample.resource("p2").unwrap().contains("Patient"));
        assert!(made.sample.resource("p4").is_none());
    }

    #[test]
    fn findings_are_problems_at_their_place_errors_first() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"echo '[{"code":"FH06","severity":"warning","message":"w","line":1,"column":1,"endLine":1,"endColumn":2},
{"code":"FH01","severity":"error","message":"e","line":3,"column":5,"endLine":3,"endColumn":9,"replacement":"name"}]'; exit 1"#,
        );
        let trial = try_view(&program, VIEW, Data::None);
        assert!(trial.made.is_none());
        let first = &trial.problems[0];
        assert_eq!((first.error, first.code.as_deref()), (true, Some("FH01")));
        assert_eq!(first.replacement.as_deref(), Some("name"));
        let span = Span {
            line: 2,
            column: 4,
            end_line: 2,
            end_column: 8,
        };
        assert_eq!(first.span, Some(span));
        assert!(!trial.problems[1].error);
    }

    #[test]
    fn what_keeps_a_view_from_running_is_said_with_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"echo "fhir-pipes: parsing ViewDefinition $3: missing field \`name\` at line 2 column 7" >&2; exit 2"#,
        );
        let trial = try_view(&program, VIEW, Data::Export(export(dir.path()), 3));
        // Not also why the run failed.
        assert!(trial.made.is_none());
        assert_eq!(trial.problems.len(), 1);
        assert_eq!(trial.problems[0].message, "missing field `name`");
        assert_eq!(trial.problems[0].span.unwrap().line, 1);

        let trial = try_view(&program, "{\n  \"a\" 1}", Data::None);
        let problem = &trial.problems[0];
        assert_eq!(problem.message, "expected `:`");
        let span = problem.span.unwrap();
        assert_eq!((span.line, span.column), (1, 6));
    }

    #[test]
    fn a_type_the_export_does_not_have_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "echo '[]'");
        let made = |view: &str| {
            let export = dir.path().to_path_buf();
            try_view(&program, view, Data::Export(export, 3)).made
        };
        let Some(Err(why)) = made(VIEW) else {
            panic!("there is no export");
        };
        assert_eq!(why, "The folder has no Patient.ndjson.");
        let Some(Err(why)) = made(&VIEW.replace("Patient", "../Patient")) else {
            panic!("it is not a type");
        };
        assert!(why.contains("which resources"), "{why}");
    }
}
