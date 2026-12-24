//! Checking a view's paths without running it: whether each parses, uses
//! only constants the view has, and calls only functions there are.

use std::ops::Range;

use octofhir_fhirpath::parse_ast;
use octofhir_fhirpath::parser::parse_with_analysis;

use super::evaluator::Evaluator;
use super::parallel::blocking;
use super::rewrite::called_functions;
use crate::view_definition::ViewDefinition;
use crate::{Error, Result};

/// What is wrong with a FHIRPath expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathProblem {
    /// It does not parse.
    Syntax {
        /// What the parser met.
        message: String,
        /// The bytes of the path it is about, if known: empty at the path's
        /// end when the path stops too early.
        span: Option<Range<usize>>,
    },
    /// It calls a function, of this name, that there is not.
    UnknownFunction(String),
    /// It is refused for another reason, such as an undefined constant.
    Refused(String),
}

/// Checks the paths of one view, with its constants.
pub struct PathChecker {
    ev: Evaluator,
    functions: Vec<String>,
}

impl PathChecker {
    /// Build a checker for `view`'s paths, for non-async callers.
    ///
    /// # Errors
    ///
    /// Returns an error if a constant has no value or one of a type that
    /// constants cannot have.
    pub fn new_blocking(view: &ViewDefinition) -> Result<Self> {
        let ev = blocking(Evaluator::new(view, None))?;
        let mut functions: Vec<String> = super::functions::registry()
            .list_functions()
            .into_iter()
            .cloned()
            .collect();
        functions.sort_unstable();
        Ok(Self { ev, functions })
    }

    /// The names of the functions a path can call, in alphabetical order.
    pub fn functions(&self) -> &[String] {
        &self.functions
    }

    /// Check a column's, `where`'s or `forEach`'s path.
    ///
    /// # Errors
    ///
    /// Returns what is wrong with `path`.
    pub fn check(&self, path: &str) -> std::result::Result<(), PathProblem> {
        let Ok(ast) = parse_ast(path) else {
            return Err(syntax_problem(path));
        };
        if let Some(name) = called_functions(&ast)
            .into_iter()
            .find(|name| self.functions.binary_search(name).is_err())
        {
            return Err(PathProblem::UnknownFunction(name));
        }
        self.ev
            .compile_path(path, None)
            .map(|_| ())
            .map_err(|e| refused(&e))
    }

    /// Check a `repeat` path, which can only go down the resource.
    ///
    /// # Errors
    ///
    /// Returns what is wrong with `path`.
    pub fn check_repeat(&self, path: &str) -> std::result::Result<(), PathProblem> {
        self.check(path)?;
        let ast = parse_ast(path).map_err(|_| syntax_problem(path))?;
        crate::repeat_path::check(path, &ast, &self.ev.resource_type).map_err(|e| refused(&e))
    }
}

fn refused(error: &Error) -> PathProblem {
    PathProblem::Refused(match error {
        Error::InvalidPath(why) | Error::InvalidViewDefinition(why) | Error::FhirPath(why) => {
            why.clone()
        }
        other => other.to_string(),
    })
}

/// The parser's codes for a bracket and a string left open.
const UNCLOSED: &str = "FP0008";
const UNTERMINATED: &str = "FP0009";

/// Why `path` does not parse. The parser lists every token that could have
/// come next; what it found, and an open bracket or string, says more.
fn syntax_problem(path: &str) -> PathProblem {
    let found = parse_with_analysis(path).diagnostics;
    let with_code = |code| found.iter().find(|d| d.code.code == code);
    let open = with_code(UNTERMINATED).or_else(|| with_code(UNCLOSED));
    let Some(location) = open
        .or(found.first())
        .and_then(|d| d.location.as_ref())
        .filter(|l| path.is_char_boundary(l.offset))
    else {
        return PathProblem::Syntax {
            message: "this is not valid FHIRPath".to_string(),
            span: None,
        };
    };
    let rest = &path[location.offset..];
    let (message, length) = match rest.chars().next() {
        None if path.trim().is_empty() => ("the path is empty".to_string(), 0),
        None => ("the path ends too early".to_string(), 0),
        Some(c) if open.is_some_and(|d| d.code.code == UNTERMINATED) => (
            format!("the text that starts with {c} is not closed"),
            rest.len(),
        ),
        Some(c) if open.is_some() => (format!("this {c} is not closed"), c.len_utf8()),
        Some(_) => {
            let length = token_length(rest);
            (format!("unexpected `{}`", &rest[..length]), length)
        }
    };
    PathProblem::Syntax {
        message,
        span: Some(location.offset..location.offset + length),
    }
}

/// The bytes of the word at the start of `text`, or else of its first
/// character.
fn token_length(text: &str) -> usize {
    let word = text
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(text.len());
    match word {
        0 => text.chars().next().map_or(0, char::len_utf8),
        n => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn checker() -> PathChecker {
        let view = ViewDefinition::from_json(&json!({
            "resource": "Patient",
            "constant": [{ "name": "use", "valueCode": "official" }],
            "select": [{ "column": [{ "name": "id", "path": "id" }] }]
        }))
        .unwrap();
        PathChecker::new_blocking(&view).unwrap()
    }

    #[test]
    fn a_syntax_error_is_shown_where_it_is() {
        let checker = checker();
        for (path, message, at) in [
            ("name.where(", "this ( is not closed", "("),
            ("name[0", "this [ is not closed", "["),
            (
                "name.where(use = 'x)",
                "the text that starts with ' is not closed",
                "'x)",
            ),
            ("name..family", "unexpected `.`", "."),
            ("name family", "unexpected `family`", "family"),
            ("name.first)", "unexpected `)`", ")"),
            ("name.family.", "the path ends too early", ""),
            ("", "the path is empty", ""),
        ] {
            let Err(PathProblem::Syntax { message: got, span }) = checker.check(path) else {
                panic!("{path} was accepted");
            };
            assert_eq!(got, message, "{path}");
            assert_eq!(&path[span.unwrap()], at, "{path}");
        }
    }

    #[test]
    fn unknown_functions_and_constants_are_found_and_known_ones_are_not() {
        let checker = checker();
        for path in [
            "name.where(use = %use).family.first()",
            "getResourceKey()",
            "managingOrganization.getReferenceKey(Organization)",
            "name.given.join(' ')",
            "birthDate.lowBoundary()",
            "iif(active, 'yes', 'no')",
            "name.defineVariable('n').select(%n)",
            "%resource.id",
        ] {
            assert_eq!(checker.check(path), Ok(()), "{path}");
        }
        assert_eq!(
            checker.check("name.frist().family"),
            Err(PathProblem::UnknownFunction("frist".into()))
        );
        let Err(PathProblem::Refused(why)) = checker.check("name.where(use = %usual)") else {
            panic!("an undefined constant was accepted");
        };
        assert!(why.contains("usual"), "{why}");
        assert!(matches!(
            checker.check_repeat("$this"),
            Err(PathProblem::Refused(_))
        ));
        assert_eq!(checker.check_repeat("contact"), Ok(()));
    }
}
