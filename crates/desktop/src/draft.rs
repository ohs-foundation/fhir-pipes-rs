// ABOUTME: Drafts a view or a query from a request in plain words: asks the model, has fhir-pipes check the draft, and has it corrected.
// ABOUTME: Only the request, the text, what is wrong with it and the names of fields or columns are sent.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ai::{Question, Service, Tokens};
use crate::queries::{self, Table};
use crate::trial::{self, Data, Problem};
use crate::views::starters;

const VIEW_TASK: &str = include_str!("draft_task.md");
const QUERY_TASK: &str = include_str!("draft_query_task.md");
/// How often a draft with mistakes is sent back.
const CORRECTIONS: usize = 2;
/// How many resources of a type are looked at for the fields they have.
const RESOURCES: usize = 200;
/// The most fields that are sent, in all and of one type.
const FIELDS: usize = 600;
const FIELDS_OF_TYPE: usize = 200;
/// The most columns of tables that are sent.
const COLUMNS: usize = 2_000;

/// What a draft is of, as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    View {
        json: String,
        /// The folder of the export that the view is for.
        data: Option<PathBuf>,
    },
    Query {
        sql: String,
        /// The folder of the tables it reads, once there is one.
        folder: Option<PathBuf>,
        tables: Vec<Table>,
    },
}

/// What is to be drafted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wish {
    /// The person's words.
    pub request: String,
    pub subject: Subject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Writing,
    Correcting,
}

#[derive(Debug)]
pub struct Draft {
    /// The view or the SQL, or `None` when none does what was asked.
    pub text: Option<String>,
    /// What the model says about it.
    pub note: String,
    /// What is still wrong with it.
    pub problems: Vec<Problem>,
    pub tokens: Tokens,
}

/// Drafts what `wish` asks for. `step` is told what is being done.
pub async fn run(
    program: PathBuf,
    service: Service,
    wish: Wish,
    step: impl Fn(Step),
) -> Result<Draft, String> {
    let Wish { request, subject } = wish;
    // Nothing is paid for when the draft could not be checked.
    let known_good = match &subject {
        Subject::View { .. } => starters().remove(0).json,
        Subject::Query { folder: None, .. } => {
            return Err("Choose an export or a warehouse that has tables first.".into());
        }
        Subject::Query { .. } => "SELECT 1".to_string(),
    };
    let found = check(&program, &subject, known_good).await;
    if let Some(problem) = found.into_iter().find(is_error) {
        return Err(format!(
            "Drafts can't be checked on this Mac: {}",
            problem.message
        ));
    }
    let names = names(&subject);
    let mut text = subject.text().to_string();
    let mut problems = match text.trim().is_empty() {
        true => Vec::new(),
        false => check(&program, &subject, text.clone()).await,
    };
    let mut tokens = Tokens::default();
    let mut corrections = 0;
    step(Step::Writing);
    loop {
        let message = message(&subject, &request, &text, &problems, &names);
        let correcting = match corrections {
            0 => String::new(),
            _ => format!(
                "\nYou wrote this {} for the request. Correct its errors. \
                 The note is about it, not about the correction.\n",
                subject.word()
            ),
        };
        let question = Question {
            task: subject.task(),
            text: message + &correcting,
            fields: subject.answer(),
        };
        let answer = service.ask(&question).await?;
        tokens += answer.tokens;
        let [drafted, note] = [0, 1].map(|i| {
            let value = &answer.value[question.fields[i].0];
            value.as_str().unwrap_or_default().trim().to_string()
        });
        if drafted.is_empty() {
            return Ok(Draft {
                text: None,
                note,
                problems: Vec::new(),
                tokens,
            });
        }
        text = subject.tidy(&drafted);
        problems = check(&program, &subject, text.clone()).await;
        if corrections == CORRECTIONS || !problems.iter().any(is_error) {
            return Ok(Draft {
                text: Some(text),
                note,
                problems,
                tokens,
            });
        }
        corrections += 1;
        step(Step::Correcting);
    }
}

impl Subject {
    /// What it is, in a word.
    pub fn word(&self) -> &'static str {
        match self {
            Subject::View { .. } => "view",
            Subject::Query { .. } => "query",
        }
    }

    fn text(&self) -> &str {
        match self {
            Subject::View { json, .. } => json,
            Subject::Query { sql, .. } => sql,
        }
    }

    fn task(&self) -> &'static str {
        match self {
            Subject::View { .. } => VIEW_TASK,
            Subject::Query { .. } => QUERY_TASK,
        }
    }

    /// The parts of the model's answer: the draft, then the note.
    fn answer(&self) -> &'static [(&'static str, &'static str)] {
        const NOTE: (&str, &str) = (
            "note",
            "One to three short, plain sentences for the person.",
        );
        match self {
            Subject::View { .. } => {
                const {
                    &[
                        (
                            "view",
                            "The whole ViewDefinition as JSON text, or empty when no view can help.",
                        ),
                        NOTE,
                    ]
                }
            }
            Subject::Query { .. } => {
                const {
                    &[
                        (
                            "sql",
                            "The whole query, or empty when the tables cannot answer the request.",
                        ),
                        NOTE,
                    ]
                }
            }
        }
    }

    /// A draft laid out as the app's own texts are.
    fn tidy(&self, draft: &str) -> String {
        match self {
            Subject::View { .. } => match serde_json::from_str::<Value>(draft) {
                Ok(view) => format!("{view:#}\n"),
                Err(_) => draft.to_string(),
            },
            Subject::Query { .. } => format!("{}\n", without_semicolon(draft)),
        }
    }
}

fn is_error(problem: &Problem) -> bool {
    problem.error
}

async fn check(program: &Path, subject: &Subject, text: String) -> Vec<Problem> {
    match subject {
        Subject::View { .. } => {
            trial::run(program.to_path_buf(), text, Data::None, None)
                .await
                .problems
        }
        Subject::Query { folder, .. } => match folder {
            Some(folder) => check_query(program, folder, &text).await,
            None => Vec::new(),
        },
    }
}

/// What DuckDB finds wrong with `sql` before it reads a row. The error of a
/// run could quote a value, and is not for the model.
async fn check_query(program: &Path, folder: &Path, sql: &str) -> Vec<Problem> {
    const BEFORE: &str = "SELECT * FROM (\n";
    let sql = without_semicolon(sql);
    // The query can end in a comment.
    let whole = format!("{BEFORE}{sql}\n) LIMIT 0");
    let Err(wrong) = queries::run(program, folder, &whole, 1).await else {
        return Vec::new();
    };
    let start = wrong.at.and_then(|at| at.start.checked_sub(BEFORE.len()));
    let line = start.and_then(|start| Some(sql.get(..start)?.matches('\n').count() + 1));
    let place = line.map_or(String::new(), |line| format!("Line {line}: "));
    vec![Problem::error(format!("{place}{}", wrong.message))]
}

fn without_semicolon(sql: &str) -> &str {
    sql.trim_end_matches(|c: char| c == ';' || c.is_whitespace())
}

/// All that is sent to draft `wish`, for the person to see. `problems` are
/// found when it is sent.
pub fn sent(wish: &Wish) -> String {
    let Wish { request, subject } = wish;
    message(subject, request, subject.text(), &[], &names(subject))
}

fn message(
    subject: &Subject,
    request: &str,
    text: &str,
    problems: &[Problem],
    names: &str,
) -> String {
    let tag = match subject {
        Subject::View { .. } => "fields",
        Subject::Query { .. } => "tables",
    };
    let word = subject.word();
    let mut message = format!(
        "<{tag}>\n{names}</{tag}>\n\n<{word}>\n{}\n</{word}>\n",
        text.trim()
    );
    if !problems.is_empty() {
        message.push_str("\n<problems>\n");
        for problem in problems {
            let kind = if problem.error { "Error" } else { "Warning" };
            let line = problem
                .span
                .map(|span| format!(" on line {}", span.line + 1));
            message.push_str(&format!(
                "{kind}{}: {}\n",
                line.unwrap_or_default(),
                problem.message
            ));
        }
        message.push_str("</problems>\n");
    }
    message.push_str(&format!("\n<request>\n{}\n</request>\n", request.trim()));
    message
}

/// The names that a draft can use: the fields of the export, or the columns
/// of the tables.
fn names(subject: &Subject) -> String {
    match subject {
        Subject::View { json, data } => match data {
            Some(folder) => fields(json, folder),
            None => String::new(),
        },
        Subject::Query { tables, .. } => columns(tables),
    }
}

fn columns(tables: &[Table]) -> String {
    let mut text = String::new();
    let mut left = COLUMNS;
    for table in tables {
        text.push_str(&format!("{}\n", queries::quoted(&table.name)));
        for (name, ty) in table.columns.iter().take(left) {
            text.push_str(&format!("  {}: {ty}\n", queries::quoted(name)));
        }
        left = left.saturating_sub(table.columns.len());
    }
    text
}

/// The fields that the export's resources have, those of the view's own
/// type first. Their values are not in it.
fn fields(view: &str, folder: &Path) -> String {
    let view: Value = serde_json::from_str(view).unwrap_or_default();
    let own = view["resource"].as_str().unwrap_or_default();
    let mut types: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let name = name.strip_suffix(".ndjson")?;
            is_name(name).then(|| name.to_string())
        })
        .collect();
    types.sort_by_key(|name| (name != own, name.clone()));

    let mut text = String::new();
    let mut left = FIELDS;
    for name in types {
        text.push_str(&name);
        text.push('\n');
        // The names of the types are all sent; the fields until it is a lot.
        if left == 0 {
            continue;
        }
        let found = fields_of(&folder.join(format!("{name}.ndjson")));
        for (path, kind) in found.iter().take(left.min(FIELDS_OF_TYPE)) {
            text.push_str(&format!("  {path}: {kind}\n"));
            left -= 1;
        }
    }
    text
}

fn fields_of(file: &Path) -> BTreeMap<String, &'static str> {
    let mut found = BTreeMap::new();
    let Ok(file) = std::fs::File::open(file) else {
        return found;
    };
    for line in BufReader::new(file).lines().take(RESOURCES) {
        let Ok(line) = line else { break };
        if let Ok(resource) = serde_json::from_str::<Value>(&line) {
            add_fields("", &resource, &mut found);
        }
    }
    found
}

fn add_fields(path: &str, value: &Value, found: &mut BTreeMap<String, &'static str>) {
    let kind = match value {
        Value::Object(object) => {
            for (name, value) in object {
                // A resource inside another has its own type's fields.
                if !is_name(name) || matches!(name.as_str(), "resourceType" | "contained") {
                    continue;
                }
                let dot = if path.is_empty() { "" } else { "." };
                add_fields(&format!("{path}{dot}{name}"), value, found);
            }
            return;
        }
        Value::Array(list) => {
            let path = format!("{path}[]");
            for value in list {
                add_fields(&path, value, found);
            }
            return;
        }
        Value::Null => return,
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
    };
    if !found.contains_key(path) {
        found.insert(path.to_string(), kind);
    }
}

/// Whether it can be the name of a FHIR type or element. Data that is not
/// FHIR could have anything as a key, a person's name too.
fn is_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::Provider;
    use crate::ai::tests::{reply, service, stand_in};
    use crate::process::tests::script;
    use serde_json::json;
    use std::cell::RefCell;

    const VIEW: &str =
        r#"{"resourceType":"ViewDefinition","name":"V","resource":"Patient","select":[]}"#;

    /// Finds an error in a view that has `familly` in it.
    const LINT: &str = r#"if grep -q familly "$3"; then
echo '[{"code":"FH01","severity":"error","message":"unknown element `familly`","line":4}]'; exit 1
fi; echo '[]'"#;

    fn wish() -> Wish {
        Wish {
            request: "names".into(),
            subject: Subject::View {
                json: VIEW.into(),
                data: None,
            },
        }
    }

    fn answer(view: &str) -> (u16, Value) {
        let text = json!({"view": view, "note": "A row is a patient."}).to_string();
        (200, reply(Provider::Claude, &text))
    }

    fn draft(
        program: &Path,
        wish: Wish,
        replies: Vec<(u16, Value)>,
    ) -> (Result<Draft, String>, Vec<Step>, Vec<String>) {
        let (address, serving) = stand_in(replies);
        let steps = RefCell::new(Vec::new());
        let draft = gpui_kit::block_on(run(
            program.to_path_buf(),
            service(Provider::Claude, address),
            wish,
            |step| steps.borrow_mut().push(step),
        ));
        let sent = match &draft {
            Ok(_) => serving.join().unwrap(),
            Err(_) => Vec::new(),
        };
        let text = |(_, body): (String, Value)| {
            let text = body["messages"][0]["content"].as_str();
            text.unwrap().to_string()
        };
        (
            draft,
            steps.into_inner(),
            sent.into_iter().map(text).collect(),
        )
    }

    #[test]
    fn a_draft_with_a_mistake_is_sent_back_and_no_value_is_ever_sent() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), LINT);
        let export = dir.path().join("export");
        std::fs::create_dir(&export).unwrap();
        let patient = json!({
            "resourceType": "Patient", "id": "Okoro-1", "active": true,
            "name": [{"family": "Okoro", "given": ["Ada"]}],
            "Okoro, Ada": "x",
            "contained": [{"resourceType": "Group", "quantity": 7}]
        });
        std::fs::write(export.join("Patient.ndjson"), format!("{patient}\n")).unwrap();
        std::fs::write(export.join("Account.ndjson"), "{\"id\":\"a\"}\n").unwrap();
        std::fs::write(export.join("Okoro, Ada.ndjson"), "{}").unwrap();
        let wish = Wish {
            request: "family names".into(),
            subject: Subject::View {
                json: VIEW.into(),
                data: Some(export),
            },
        };

        let replies = vec![
            answer(r#"{"path": "familly"}"#),
            answer(r#"{"path":"family"}"#),
        ];
        let (draft, steps, sent) = draft(&program, wish.clone(), replies);
        let draft = draft.unwrap();
        assert_eq!(draft.text.unwrap(), "{\n  \"path\": \"family\"\n}\n");
        assert_eq!(draft.note, "A row is a patient.");
        assert!(draft.problems.is_empty());
        assert_eq!((draft.tokens.read, draft.tokens.written), (20, 10));
        assert_eq!(steps, [Step::Writing, Step::Correcting]);

        // The person is shown the same text that is sent.
        assert_eq!(sent[0], super::sent(&wish));
        let fields = "<fields>\nPatient\n  active: boolean\n  id: string\n  \
                      name[].family: string\n  name[].given[]: string\n\
                      Account\n  id: string\n</fields>";
        assert!(sent[0].starts_with(fields), "{}", sent[0]);
        assert!(sent[0].contains("family names") && !sent[0].contains("<problems>"));
        assert!(sent[1].contains("unknown element `familly`"), "{}", sent[1]);
        assert!(sent.iter().all(|text| !text.contains("Okoro")));
    }

    #[test]
    fn a_draft_that_stays_wrong_is_given_with_its_problems() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), LINT);
        let replies = vec![
            answer("familly"),
            answer("familly"),
            answer("{\"familly\":1}"),
        ];
        let (draft, _, sent) = draft(&program, wish(), replies);
        assert_eq!(sent.len(), 1 + CORRECTIONS);
        assert_eq!(draft.unwrap().problems.len(), 1);
    }

    #[test]
    fn no_view_is_an_answer_too() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), LINT);
        let (draft, _, _) = draft(&program, wish(), vec![answer("")]);
        let draft = draft.unwrap();
        assert!(draft.text.is_none() && !draft.note.is_empty());
    }

    #[test]
    fn nothing_is_sent_when_drafts_cannot_be_checked() {
        let (draft, steps, _) = draft(Path::new("/nonexistent"), wish(), Vec::new());
        assert!(draft.unwrap_err().contains("can't be checked"));
        assert!(steps.is_empty());
    }

    /// Finds an error in a query that has `nam ` in it, and gives no rows.
    const QUERY: &str = r#"for sql; do :; done; case "$sql" in
*"LIMIT 0") ;; *) echo '{"error":{"message":"Okoro was read"}}'; exit 1;; esac
case "$sql" in *"nam "*)
echo '{"error":{"message":"nam not found","offset":26,"length":3}}'; exit 1;; esac
echo '{"columns":[],"rows":[],"truncated":false,"elapsed_ms":1}'"#;

    #[test]
    fn a_query_is_drafted_from_the_columns_and_checked_without_reading_rows() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), QUERY);
        let table = Table {
            name: "patients".into(),
            rows: Some(41),
            columns: vec![
                ("name".into(), "VARCHAR".into()),
                ("Group".into(), "DATE".into()),
            ],
        };
        let query = |folder| Wish {
            request: "the names".into(),
            subject: Subject::Query {
                sql: String::new(),
                folder,
                tables: vec![table.clone()],
            },
        };
        let answer = |sql: &str| {
            let text = json!({"sql": sql, "note": "A row is a patient."}).to_string();
            (200, reply(Provider::Claude, &text))
        };

        let wish = query(Some(dir.path().to_path_buf()));
        let replies = vec![
            answer("SELECT id,\n  nam FROM patients;"),
            answer("SELECT name FROM patients;\n"),
        ];
        let (draft, steps, sent) = draft(&program, wish.clone(), replies);
        assert_eq!(draft.unwrap().text.unwrap(), "SELECT name FROM patients\n");
        assert_eq!(steps, [Step::Writing, Step::Correcting]);
        assert_eq!(sent[0], super::sent(&wish));
        let tables = "<tables>\npatients\n  name: VARCHAR\n  \"Group\": DATE\n</tables>";
        assert!(sent[0].starts_with(tables), "{}", sent[0]);
        assert!(!sent[0].contains("41") && !sent[0].contains("<problems>"));
        assert!(
            sent[1].contains("Error: Line 1: nam not found"),
            "{}",
            sent[1]
        );

        let (draft, _, _) = self::draft(&program, query(None), Vec::new());
        assert!(draft.unwrap_err().contains("Choose an export"));
    }
}
