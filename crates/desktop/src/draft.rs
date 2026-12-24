// ABOUTME: Drafts a view from a request in plain words: asks the model, has fhir-pipes check the draft, and has it corrected.
// ABOUTME: Only the request, the view, what is wrong with it and the names of the data's fields are sent.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ai::{Question, Service, Tokens};
use crate::trial::{self, Data, Problem};
use crate::views::starters;

const TASK: &str = include_str!("draft_task.md");
/// How often a draft with mistakes is sent back.
const CORRECTIONS: usize = 2;
/// How many resources of a type are looked at for the fields they have.
const RESOURCES: usize = 200;
/// The most fields that are sent, in all and of one type.
const FIELDS: usize = 600;
const FIELDS_OF_TYPE: usize = 200;

/// What is to be drafted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wish {
    /// The person's words.
    pub request: String,
    /// The view as it is now.
    pub view: String,
    /// The folder of the export that the view is for.
    pub data: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Writing,
    Correcting,
}

#[derive(Debug)]
pub struct Draft {
    /// The view, or `None` when no view does what was asked.
    pub view: Option<String>,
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
    // Nothing is paid for when the draft could not be checked.
    let known_good = starters().remove(0).json;
    if let Some(problem) = check(&program, known_good).await.into_iter().find(is_error) {
        return Err(format!(
            "Drafts can't be checked on this Mac: {}",
            problem.message
        ));
    }
    let fields = fields(&wish);
    let mut problems = check(&program, wish.view.clone()).await;
    let mut view = wish.view.clone();
    let mut tokens = Tokens::default();
    let mut corrections = 0;
    step(Step::Writing);
    loop {
        let question = Question {
            task: TASK,
            text: message(&wish.request, &view, &problems, &fields, corrections > 0),
            fields: &[
                (
                    "view",
                    "The whole ViewDefinition as JSON text, or empty when no view can help.",
                ),
                (
                    "note",
                    "One to three short, plain sentences for the person.",
                ),
            ],
        };
        let answer = service.ask(&question).await?;
        tokens += answer.tokens;
        let text = |name: &str| answer.value[name].as_str().unwrap_or_default().trim();
        let note = text("note").to_string();
        if text("view").is_empty() {
            return Ok(Draft {
                view: None,
                note,
                problems: Vec::new(),
                tokens,
            });
        }
        view = tidy(text("view"));
        problems = check(&program, view.clone()).await;
        if corrections == CORRECTIONS || !problems.iter().any(is_error) {
            return Ok(Draft {
                view: Some(view),
                note,
                problems,
                tokens,
            });
        }
        corrections += 1;
        step(Step::Correcting);
    }
}

fn is_error(problem: &Problem) -> bool {
    problem.error
}

async fn check(program: &Path, view: String) -> Vec<Problem> {
    trial::run(program.to_path_buf(), view, Data::None, None)
        .await
        .problems
}

/// The view laid out as the app's own are, when it is JSON.
fn tidy(view: &str) -> String {
    match serde_json::from_str::<Value>(view) {
        Ok(view) => format!("{view:#}\n"),
        Err(_) => view.to_string(),
    }
}

/// All that is sent to draft `wish`, for the person to see. `problems` are
/// found when it is sent.
pub fn sent(wish: &Wish) -> String {
    message(&wish.request, &wish.view, &[], &fields(wish), false)
}

fn message(
    request: &str,
    view: &str,
    problems: &[Problem],
    fields: &str,
    correcting: bool,
) -> String {
    let mut text = format!(
        "<fields>\n{fields}</fields>\n\n<view>\n{}\n</view>\n",
        view.trim()
    );
    if !problems.is_empty() {
        text.push_str("\n<problems>\n");
        for problem in problems {
            let kind = if problem.error { "Error" } else { "Warning" };
            let line = problem
                .span
                .map(|span| format!(" on line {}", span.line + 1));
            text.push_str(&format!(
                "{kind}{}: {}\n",
                line.unwrap_or_default(),
                problem.message
            ));
        }
        text.push_str("</problems>\n");
    }
    text.push_str(&format!("\n<request>\n{}\n</request>\n", request.trim()));
    if correcting {
        text.push_str(
            "\nYou wrote this view for the request. Correct its errors. \
             The note is about the view, not about the correction.\n",
        );
    }
    text
}

/// The fields that the export's resources have, those of the view's own
/// type first. Their values are not in it.
fn fields(wish: &Wish) -> String {
    let Some(folder) = &wish.data else {
        return String::new();
    };
    let view: Value = serde_json::from_str(&wish.view).unwrap_or_default();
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
            view: VIEW.into(),
            data: Some(export),
        };

        let replies = vec![
            answer(r#"{"path": "familly"}"#),
            answer(r#"{"path":"family"}"#),
        ];
        let (draft, steps, sent) = draft(&program, wish.clone(), replies);
        let draft = draft.unwrap();
        assert_eq!(draft.view.unwrap(), "{\n  \"path\": \"family\"\n}\n");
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
        let (draft, _, sent) = draft(&program, Wish::default(), replies);
        assert_eq!(sent.len(), 1 + CORRECTIONS);
        assert_eq!(draft.unwrap().problems.len(), 1);
    }

    #[test]
    fn no_view_is_an_answer_too() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), LINT);
        let (draft, _, _) = draft(&program, Wish::default(), vec![answer("")]);
        let draft = draft.unwrap();
        assert!(draft.view.is_none() && !draft.note.is_empty());
    }

    #[test]
    fn nothing_is_sent_when_drafts_cannot_be_checked() {
        let (draft, steps, _) = draft(Path::new("/nonexistent"), Wish::default(), Vec::new());
        assert!(draft.unwrap_err().contains("can't be checked"));
        assert!(steps.is_empty());
    }
}
