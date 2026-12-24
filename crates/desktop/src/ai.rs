// ABOUTME: The AI services that can draft a view, Claude and Gemini: their models, settings and API calls.
// ABOUTME: Holds no window code. API keys are in the macOS Keychain and never in the settings file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::settings;

/// The longest an answer may take. A long one takes a minute or two.
const TIMEOUT: Duration = Duration::from_secs(300);
/// The waits before a request that a busy service turned away is sent again.
const WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];
/// The most tokens of an answer, with the model's thinking, which counts too.
const MAX_TOKENS: u32 = 16_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    #[default]
    Claude,
    Gemini,
}

/// A model that can be chosen.
#[derive(Debug, PartialEq, Eq)]
pub struct Model {
    pub id: &'static str,
    pub title: &'static str,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Claude, Provider::Gemini];

    pub fn title(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Gemini => "Gemini",
        }
    }

    pub fn maker(self) -> &'static str {
        match self {
            Provider::Claude => "Anthropic",
            Provider::Gemini => "Google",
        }
    }

    /// Where a person makes an API key.
    pub fn key_page(self) -> &'static str {
        match self {
            Provider::Claude => "https://platform.claude.com/settings/keys",
            Provider::Gemini => "https://aistudio.google.com/apikey",
        }
    }

    /// The first is used until another is chosen.
    pub fn models(self) -> &'static [Model] {
        const fn model(id: &'static str, title: &'static str) -> Model {
            Model { id, title }
        }
        match self {
            Provider::Claude => {
                const {
                    &[
                        model("claude-opus-5-6", "Claude Opus 5.6"),
                        model("claude-sonnet-5-6", "Claude Sonnet 5.6"),
                        model("claude-haiku-5-5", "Claude Haiku 5.5"),
                    ]
                }
            }
            // Helium also works with keys that have no billing.
            Provider::Gemini => {
                const {
                    &[
                        model("gemini-helium", "Gemini Helium"),
                        model("gemini-4-neon", "Gemini Neon"),
                        model("gemini-4-carbon", "Gemini Carbon"),
                    ]
                }
            }
        }
    }

    /// The address its key has in the Keychain.
    pub fn keychain_url(self) -> &'static str {
        match self {
            Provider::Claude => "fhir-pipes-desktop://ai/claude",
            Provider::Gemini => "fhir-pipes-desktop://ai/gemini",
        }
    }

    fn address(self) -> String {
        if let Some(address) = stand_in_address() {
            return address;
        }
        match self {
            Provider::Claude => "https://api.anthropic.com",
            Provider::Gemini => "https://generativelanguage.googleapis.com",
        }
        .to_string()
    }
}

/// Where a debug build is to be tried on a stand-in server.
pub fn stand_in_address() -> Option<String> {
    let address = std::env::var("FHIR_PIPES_DESKTOP_AI_URL").ok();
    address.filter(|_| cfg!(debug_assertions))
}

/// What is chosen for AI help, and its file.
#[derive(Debug, Clone)]
pub struct Choices {
    path: PathBuf,
    pub saved: Saved,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub provider: Provider,
    /// The ids of the chosen models, where one was chosen.
    pub claude_model: Option<String>,
    pub gemini_model: Option<String>,
    /// The services whose key is in the Keychain. Looking there could make
    /// macOS ask for permission.
    pub keys: Vec<Provider>,
}

impl Saved {
    pub fn model(&self, provider: Provider) -> &'static Model {
        let chosen = match provider {
            Provider::Claude => &self.claude_model,
            Provider::Gemini => &self.gemini_model,
        };
        let models = provider.models();
        let chosen = |m: &&Model| chosen.as_deref() == Some(m.id);
        models.iter().find(chosen).unwrap_or(&models[0])
    }

    pub fn set_model(&mut self, provider: Provider, id: &str) {
        let model = match provider {
            Provider::Claude => &mut self.claude_model,
            Provider::Gemini => &mut self.gemini_model,
        };
        *model = Some(id.to_string());
    }

    pub fn has_key(&self, provider: Provider) -> bool {
        self.keys.contains(&provider)
    }

    pub fn set_has_key(&mut self, provider: Provider, has: bool) {
        self.keys.retain(|p| *p != provider);
        if has {
            self.keys.push(provider);
        }
    }
}

impl Choices {
    /// Reads `ai.json` in `settings`.
    pub fn read(settings: &Path) -> Result<Choices, String> {
        let path = settings.join("ai.json");
        let saved = settings::read(&path)?;
        Ok(Choices { path, saved })
    }

    /// Changes what is chosen. When the file cannot be written, nothing
    /// changes.
    pub fn change(&mut self, change: impl FnOnce(&mut Saved)) -> Result<(), String> {
        let mut saved = self.saved.clone();
        change(&mut saved);
        settings::write(&self.path, &saved)?;
        self.saved = saved;
        Ok(())
    }
}

/// A model and the key to use it with. Not `Debug`, so that the key is not
/// printed by accident.
#[derive(Clone)]
pub struct Service {
    provider: Provider,
    model: &'static Model,
    key: String,
    address: String,
}

/// A question whose answer is an object of strings.
pub struct Question {
    /// What the model is to do, the same for every question of a kind.
    pub task: &'static str,
    pub text: String,
    /// The names of the answer's strings, and what each is.
    pub fields: &'static [(&'static str, &'static str)],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// An object with the question's fields.
    pub value: Value,
    pub tokens: Tokens,
}

/// The tokens a service charges for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub read: u64,
    pub written: u64,
}

impl std::ops::AddAssign for Tokens {
    fn add_assign(&mut self, more: Tokens) {
        self.read += more.read;
        self.written += more.written;
    }
}

impl Service {
    pub fn new(provider: Provider, model: &'static Model, key: String) -> Service {
        Service {
            provider,
            model,
            key,
            address: provider.address(),
        }
    }

    /// Asks the model, and waits for the whole answer. Dropping the future
    /// gives up on it, but a request that was sent is still charged for.
    pub async fn ask(&self, question: &Question) -> Result<Answer, String> {
        let (path, body) = match self.provider {
            Provider::Claude => ("/v1/messages", claude_body(self.model.id, question)),
            Provider::Gemini => ("/v1beta/interactions", gemini_body(self.model.id, question)),
        };
        let reply = self.send(path.to_string(), Some(body)).await?;
        let (text, tokens) = match self.provider {
            Provider::Claude => claude_answer(&reply),
            Provider::Gemini => gemini_answer(&reply),
        }?;
        let value: Value = serde_json::from_str(&text).map_err(|_| self.unusable())?;
        if !question
            .fields
            .iter()
            .all(|(name, _)| value[name].is_string())
        {
            return Err(self.unusable());
        }
        Ok(Answer { value, tokens })
    }

    /// Whether the key works and can use the model. This costs nothing.
    pub async fn check(&self) -> Result<(), String> {
        let version = match self.provider {
            Provider::Claude => "v1",
            Provider::Gemini => "v1beta",
        };
        let path = format!("/{version}/models/{}", self.model.id);
        self.send(path, None).await.map(|_| ())
    }

    fn unusable(&self) -> String {
        format!(
            "{}'s answer could not be used. Try again.",
            self.provider.title()
        )
    }

    /// Sends a request from a thread of its own.
    async fn send(&self, path: String, body: Option<Value>) -> Result<Value, String> {
        let (sender, receiver) = async_channel::bounded(1);
        let service = self.clone();
        std::thread::spawn(move || {
            let mut waits = WAITS.iter();
            let result = loop {
                let result = service.send_once(&path, body.as_ref());
                match (result, waits.next()) {
                    (Err(Failure { busy: true, .. }), Some(wait)) => std::thread::sleep(*wait),
                    (Err(failure), _) => break Err(failure.why),
                    (Ok(reply), _) => break Ok(reply),
                }
                // Nobody waits for it any more.
                if sender.is_closed() {
                    return;
                }
            };
            let _ = sender.send_blocking(result);
        });
        receiver
            .recv()
            .await
            .unwrap_or_else(|_| Err("The request ended without an answer.".into()))
    }

    fn send_once(&self, path: &str, body: Option<&Value>) -> Result<Value, Failure> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .timeout_connect(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            // The key goes nowhere else.
            .max_redirects(0)
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into();
        let url = format!("{}{path}", self.address);
        let headers = match self.provider {
            Provider::Claude => [
                ("x-api-key", self.key.as_str()),
                ("anthropic-version", "2026-10-21"),
            ],
            Provider::Gemini => [
                ("x-goog-api-key", self.key.as_str()),
                ("api-revision", "2026-05-20"),
            ],
        };
        let sent = match body {
            None => headers
                .iter()
                .fold(agent.get(&url), |r, (name, value)| r.header(*name, *value))
                .call(),
            Some(body) => headers
                .iter()
                .fold(agent.post(&url), |r, (name, value)| r.header(*name, *value))
                .header("content-type", "application/json")
                .send(body.to_string()),
        };
        let unreached = |e: ureq::Error| Failure {
            why: match e {
                ureq::Error::Timeout(_) => {
                    format!("{} took too long to answer.", self.provider.title())
                }
                e => format!("Could not reach {}: {e}", self.provider.title()),
            },
            busy: false,
        };
        let mut response = sent.map_err(unreached)?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(unreached)?;
        let reply = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status == 200 {
            return Ok(reply);
        }
        Err(self.failure(status, &reply))
    }

    fn failure(&self, status: u16, reply: &Value) -> Failure {
        // Gemini puts some errors in a list.
        let error = match reply {
            Value::Array(list) => list.first().map_or(&Value::Null, |first| &first["error"]),
            reply => &reply["error"],
        };
        let refused_key = status == 401
            || error["details"]
                .as_array()
                .is_some_and(|details| details.iter().any(|d| d["reason"] == "API_KEY_INVALID"));
        let (title, model) = (self.provider.title(), self.model.title);
        let message = error["message"].as_str().unwrap_or("no reason was given");
        // It should not be there, but this is shown on the screen.
        let message = message.replace(&self.key, "…");
        let why = if refused_key {
            format!(
                "{} did not accept the API key. Enter it again in Settings.",
                self.provider.maker()
            )
        } else if status == 404 {
            format!("This API key can't use {model}. Choose another model in Settings.")
        } else {
            format!("{title} answered with an error ({status}): {message}")
        };
        Failure {
            why,
            busy: matches!(status, 408 | 429 | 500 | 502 | 503 | 504 | 529),
        }
    }
}

struct Failure {
    why: String,
    /// It may work a little later.
    busy: bool,
}

/// The JSON schema of the answer.
fn schema(question: &Question) -> Value {
    let properties: serde_json::Map<String, Value> = question
        .fields
        .iter()
        .map(|(name, about)| {
            let field = json!({"type": "string", "description": about});
            (name.to_string(), field)
        })
        .collect();
    let names: Vec<&str> = question.fields.iter().map(|(name, _)| *name).collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": names,
        "additionalProperties": false
    })
}

fn claude_body(model: &str, question: &Question) -> Value {
    json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "system": question.task,
        "messages": [{"role": "user", "content": question.text}],
        "output_config": {
            "effort": "medium",
            "format": {"type": "json_schema", "schema": schema(question)}
        }
    })
}

fn claude_answer(reply: &Value) -> Result<(String, Tokens), String> {
    match reply["stop_reason"].as_str() {
        Some("end_turn") => {}
        Some("refusal") => return Err("Claude declined this request.".into()),
        Some("max_tokens") => return Err(CUT_OFF.into()),
        _ => return Err("Claude did not finish its answer. Try again.".into()),
    }
    let blocks = reply["content"].as_array().into_iter().flatten();
    let text = blocks
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    let count = |name: &str| reply["usage"][name].as_u64().unwrap_or(0);
    let tokens = Tokens {
        read: count("input_tokens"),
        written: count("output_tokens"),
    };
    Ok((text, tokens))
}

fn gemini_body(model: &str, question: &Question) -> Value {
    json!({
        "model": model,
        // Else Google keeps the request for up to 55 days.
        "store": false,
        "system_instruction": question.task,
        "input": question.text,
        "generation_config": {"max_output_tokens": MAX_TOKENS},
        "response_format": {
            "type": "text",
            "mime_type": "application/json",
            "schema": schema(question)
        }
    })
}

fn gemini_answer(reply: &Value) -> Result<(String, Tokens), String> {
    match reply["status"].as_str() {
        Some("completed") => {}
        Some("incomplete") => return Err(CUT_OFF.into()),
        _ => return Err("Gemini did not finish its answer. Try again.".into()),
    }
    let steps = reply["steps"].as_array().into_iter().flatten();
    let text = steps
        .filter(|step| step["type"] == "model_output")
        .filter_map(|step| step["content"].as_array())
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect();
    let count = |name: &str| reply["usage"][name].as_u64().unwrap_or(0);
    let tokens = Tokens {
        read: count("total_input_tokens"),
        written: count("total_output_tokens") + count("total_thought_tokens"),
    };
    Ok((text, tokens))
}

const CUT_OFF: &str = "The answer was too long and was cut off. Ask for less at once.";

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;

    /// A server that gives these replies, one to a request, and then the
    /// requests it got.
    pub fn stand_in(
        replies: Vec<(u16, Value)>,
    ) -> (String, std::thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let serving = std::thread::spawn(move || {
            let serve = |(status, reply): (u16, Value)| {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    let line = line.to_ascii_lowercase();
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let reply = reply.to_string();
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
                (head, serde_json::from_slice(&body).unwrap_or(Value::Null))
            };
            replies.into_iter().map(serve).collect()
        });
        (address, serving)
    }

    pub fn service(provider: Provider, address: String) -> Service {
        Service {
            address,
            ..Service::new(provider, &provider.models()[0], "k3y".into())
        }
    }

    /// What the service sends for an answer of this text.
    pub fn reply(provider: Provider, text: &str) -> Value {
        match provider {
            Provider::Claude => json!({
                "stop_reason": "end_turn",
                "content": [
                    {"type": "thinking", "thinking": "", "signature": "x"},
                    {"type": "text", "text": text}
                ],
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }),
            Provider::Gemini => json!({
                "status": "completed",
                "steps": [
                    {"type": "thought", "signature": "x"},
                    {"type": "model_output", "content": [{"type": "text", "text": text}]}
                ],
                "usage": {
                    "total_input_tokens": 10, "total_output_tokens": 3, "total_thought_tokens": 2
                }
            }),
        }
    }

    const QUESTION: Question = Question {
        task: "Greet.",
        text: String::new(),
        fields: &[("greeting", "A greeting.")],
    };

    fn ask(provider: Provider, replies: Vec<(u16, Value)>) -> Result<Answer, String> {
        let (address, _) = stand_in(replies);
        gpui_kit::block_on(service(provider, address).ask(&QUESTION))
    }

    #[test]
    fn each_service_is_asked_in_its_own_way() {
        for (provider, path, key) in [
            (Provider::Claude, "post /v1/messages ", "x-api-key: k3y"),
            (
                Provider::Gemini,
                "post /v1beta/interactions ",
                "x-goog-api-key: k3y",
            ),
        ] {
            let (address, serving) = stand_in(vec![(200, reply(provider, r#"{"greeting":"Hi"}"#))]);
            let question = Question {
                text: "Now".into(),
                ..QUESTION
            };
            let answer =
                gpui_kit::block_on(service(provider, address).ask(&question)).expect("an answer");
            assert_eq!(answer.value["greeting"], "Hi");
            let tokens = Tokens {
                read: 10,
                written: 5,
            };
            assert_eq!(answer.tokens, tokens);

            let (head, body) = serving.join().unwrap().remove(0);
            assert!(head.starts_with(path) && head.contains(key), "{head}");
            assert_eq!(body["model"], provider.models()[0].id);
            let schema = match provider {
                Provider::Claude => {
                    assert_eq!(body["system"], "Greet.");
                    assert_eq!(body["messages"][0]["content"], "Now");
                    &body["output_config"]["format"]["schema"]
                }
                Provider::Gemini => {
                    assert_eq!(body["system_instruction"], "Greet.");
                    assert_eq!(body["input"], "Now");
                    assert_eq!(body["store"], false);
                    &body["response_format"]["schema"]
                }
            };
            assert_eq!(schema["required"], json!(["greeting"]));
        }
    }

    #[test]
    fn a_failure_is_said_plainly_and_without_the_key() {
        let claude = |status, message: &str| {
            let error = json!({"type": "error", "error": {"message": message}});
            ask(Provider::Claude, vec![(status, error)]).unwrap_err()
        };
        assert!(claude(401, "invalid x-api-key").contains("Anthropic did not accept"));
        assert!(claude(404, "model: x").contains("can't use Claude Opus 5.6"));
        let why = claude(400, "Your credit balance is too low, k3y");
        assert!(
            why.contains("credit balance") && !why.contains("k3y"),
            "{why}"
        );

        // As Gemini sends it, status 400 and in a list.
        let error = json!([{"error": {
            "code": 400, "message": "API key not valid.",
            "details": [{"reason": "API_KEY_INVALID"}]
        }}]);
        let why = ask(Provider::Gemini, vec![(400, error)]).unwrap_err();
        assert!(why.contains("Google did not accept"), "{why}");
    }

    #[test]
    fn an_answer_that_did_not_end_well_is_not_used() {
        let text = r#"{"greeting":"Hi"}"#;
        for (provider, field, value, why) in [
            (Provider::Claude, "stop_reason", "refusal", "declined"),
            (Provider::Claude, "stop_reason", "max_tokens", "cut off"),
            (
                Provider::Claude,
                "stop_reason",
                "schema_enforcement_failed",
                "did not finish",
            ),
            (Provider::Gemini, "status", "incomplete", "cut off"),
            (Provider::Gemini, "status", "failed", "did not finish"),
        ] {
            let mut reply = reply(provider, text);
            reply[field] = value.into();
            let got = ask(provider, vec![(200, reply)]).unwrap_err();
            assert!(got.contains(why), "{value}: {got}");
        }
        for text in ["Hello!", r#"{"greeting": 1}"#] {
            let got = ask(Provider::Claude, vec![(200, reply(Provider::Claude, text))]);
            assert!(got.unwrap_err().contains("could not be used"));
        }
    }

    #[test]
    fn a_busy_service_is_asked_again() {
        let busy = json!({"error": {"message": "overloaded"}});
        let text = r#"{"greeting":"Hi"}"#;
        let replies = vec![(529, busy), (200, reply(Provider::Claude, text))];
        assert!(ask(Provider::Claude, replies).is_ok());
    }

    #[test]
    fn checking_a_key_asks_for_the_model_and_sends_nothing_else() {
        let (address, serving) = stand_in(vec![(200, json!({}))]);
        gpui_kit::block_on(service(Provider::Gemini, address).check()).unwrap();
        let (head, body) = serving.join().unwrap().remove(0);
        assert!(
            head.starts_with("get /v1beta/models/gemini-helium "),
            "{head}"
        );
        assert!(body.is_null());
    }

    #[test]
    fn choices_are_kept_and_a_model_that_is_gone_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let mut choices = Choices::read(dir.path()).unwrap();
        choices
            .change(|saved| {
                saved.provider = Provider::Gemini;
                saved.set_model(Provider::Gemini, "gemini-4-neon");
                saved.set_model(Provider::Claude, "claude-gone");
                saved.set_has_key(Provider::Gemini, true);
            })
            .unwrap();
        let saved = Choices::read(dir.path()).unwrap().saved;
        assert_eq!(saved, choices.saved);
        assert_eq!(saved.model(Provider::Gemini).title, "Gemini Neon");
        assert_eq!(saved.model(Provider::Claude).id, "claude-opus-5-6");
        assert!(saved.has_key(Provider::Gemini) && !saved.has_key(Provider::Claude));
    }
}
