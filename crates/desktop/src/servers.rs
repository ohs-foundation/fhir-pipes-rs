// ABOUTME: The saved FHIR servers: what each type needs, and the settings file they are kept in.
// ABOUTME: Secrets are never written here; the window keeps them in the macOS Keychain.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::settings;

const MEDPLUM_BASE: &str = "/fhir/R4";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Generic,
    Hapi,
    /// A HAPI server's PostgreSQL database, read in place of its API.
    HapiDatabase,
    Medplum,
    Aidbox,
    Google,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Generic,
        Kind::Hapi,
        Kind::HapiDatabase,
        Kind::Medplum,
        Kind::Aidbox,
        Kind::Google,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Generic => "Any FHIR R4 server",
            Kind::Hapi => "HAPI FHIR",
            Kind::HapiDatabase => "HAPI FHIR database",
            Kind::Medplum => "Medplum",
            Kind::Aidbox => "Aidbox",
            Kind::Google => "Google Cloud Healthcare",
        }
    }

    /// The value of `--server-kind`.
    pub fn flag(self) -> &'static str {
        match self {
            Kind::Generic | Kind::Google => "generic",
            Kind::Hapi | Kind::HapiDatabase => "hapi",
            Kind::Medplum => "medplum",
            Kind::Aidbox => "aidbox",
        }
    }

    pub fn url_example(self) -> &'static str {
        match self {
            Kind::Generic => "https://example.org/fhir",
            Kind::Hapi => "https://hapi.example.org/fhir",
            Kind::HapiDatabase => "",
            Kind::Medplum => "https://api.medplum.com/fhir/R4",
            Kind::Aidbox => "https://example.aidbox.app/fhir",
            Kind::Google => "projects/…/locations/…/datasets/…/fhirStores/…",
        }
    }

    /// What a Bulk Data `$export` needs from a server of this type, or `None`
    /// when it has none.
    pub fn bulk_export(self) -> Option<&'static str> {
        match self {
            Kind::Generic | Kind::Google => Some("The server must support it."),
            Kind::Hapi => Some("HAPI FHIR needs hapi.fhir.bulk_export_enabled=true."),
            Kind::HapiDatabase => None,
            Kind::Medplum => {
                Some("The AccessPolicy of the client must also allow reading AsyncJob and Binary.")
            }
            Kind::Aidbox => Some(
                "Aidbox needs a storage provider: BOX_FHIR_BULK_STORAGE_PROVIDER is gcp, aws or \
                 azure, with the account to use. It runs one export at a time.",
            ),
        }
    }

    /// The ways to sign in that can be chosen; a type with one has no choice.
    pub fn sign_ins(self) -> &'static [SignIn] {
        match self {
            Kind::Generic | Kind::Hapi => &[
                SignIn::None,
                SignIn::Token,
                SignIn::Password,
                SignIn::ClientSecret,
                SignIn::ClientKey,
            ],
            // Its address is in the connection string, with the password.
            Kind::HapiDatabase => &[SignIn::ConnectionString],
            Kind::Medplum => &[SignIn::ClientSecret],
            // Aidbox takes a Client's id and secret as HTTP Basic auth.
            Kind::Aidbox => &[SignIn::Password],
            Kind::Google => &[SignIn::Google],
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignIn {
    #[default]
    None,
    Token,
    Password,
    ClientSecret,
    ClientKey,
    Google,
    ConnectionString,
}

impl SignIn {
    pub fn title(self) -> &'static str {
        match self {
            SignIn::None => "None",
            SignIn::Token => "Token",
            SignIn::Password => "Username and password",
            SignIn::ClientSecret => "Client ID and secret",
            SignIn::ClientKey => "Client ID and private key (SMART)",
            SignIn::Google => "Google account or key file",
            SignIn::ConnectionString => "Connection string",
        }
    }

    pub fn has_secret(self) -> bool {
        matches!(
            self,
            SignIn::Token | SignIn::Password | SignIn::ClientSecret | SignIn::ConnectionString
        )
    }
}

/// A saved server. A field its type and sign-in do not use is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub url: String,
    pub sign_in: SignIn,
    /// The username or client id.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub account: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token_url: String,
    /// The client id and secret go to the token URL in a Basic header.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub token_basic: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope: String,
    /// Where the private key or Google key file is; it is not copied.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key_file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key_id: String,
}

impl Server {
    /// What a person calls the account and the secret of this server.
    pub fn account_label(&self) -> Option<&'static str> {
        match (self.kind, self.sign_in) {
            (Kind::Aidbox, SignIn::Password) => Some("Client ID"),
            (_, SignIn::Password) => Some("Username"),
            (_, SignIn::ClientSecret | SignIn::ClientKey) => Some("Client ID"),
            _ => None,
        }
    }

    pub fn secret_label(&self) -> Option<&'static str> {
        match (self.kind, self.sign_in) {
            (_, SignIn::Token) => Some("Token"),
            (Kind::Aidbox, SignIn::Password) | (_, SignIn::ClientSecret) => Some("Client secret"),
            (_, SignIn::Password) => Some("Password"),
            (_, SignIn::ConnectionString) => Some("Connection string"),
            _ => None,
        }
    }

    /// Whether it has a web address of its own to enter.
    pub fn asks_url(&self) -> bool {
        self.kind != Kind::HapiDatabase
    }

    /// What is wrong with a secret typed for this server, if anything.
    pub fn secret_problem(&self, secret: &str) -> Option<&'static str> {
        (self.sign_in == SignIn::ConnectionString && !is_postgres_url(secret))
            .then_some("The connection string must start with postgres:// or postgresql://.")
    }

    /// Whether the token URL and scope are asked for. Medplum's token URL
    /// follows from its base URL.
    pub fn asks_token_url(&self) -> bool {
        self.kind != Kind::Medplum
            && matches!(self.sign_in, SignIn::ClientSecret | SignIn::ClientKey)
    }

    /// The server with surrounding spaces and the fields it does not use
    /// removed, or what is wrong with it.
    pub fn checked(mut self) -> Result<Server, String> {
        for field in [
            &mut self.name,
            &mut self.url,
            &mut self.account,
            &mut self.token_url,
            &mut self.scope,
            &mut self.key_file,
            &mut self.key_id,
        ] {
            *field = field.trim().to_string();
        }
        self.url.truncate(self.url.trim_end_matches('/').len());
        if self.account_label().is_none() {
            self.account.clear();
        }
        if !self.asks_token_url() {
            self.token_url.clear();
            self.scope.clear();
        }
        if !self.asks_token_url() || self.sign_in != SignIn::ClientSecret {
            self.token_basic = false;
        }
        if !matches!(self.sign_in, SignIn::ClientKey | SignIn::Google) {
            self.key_file.clear();
        }
        if self.sign_in != SignIn::ClientKey {
            self.key_id.clear();
        }

        if self.name.is_empty() {
            return Err("Enter a name.".into());
        }
        if !self.asks_url() {
            self.url.clear();
            return Ok(self);
        }
        if self.url.is_empty() {
            return Err("Enter the server's address.".into());
        }
        let store_path = self.kind == Kind::Google && self.url.starts_with("projects/");
        if !store_path {
            web_address(&self.url, "The server's address")?;
        }
        if self.kind == Kind::Medplum && !self.url.ends_with(MEDPLUM_BASE) {
            return Err(format!(
                "A Medplum address ends in {MEDPLUM_BASE}, such as {}.",
                Kind::Medplum.url_example()
            ));
        }
        if let Some(label) = self.account_label()
            && self.account.is_empty()
        {
            return Err(format!("Enter the {}.", in_sentence(label)));
        }
        if self.asks_token_url() {
            if self.token_url.is_empty() {
                return Err("Enter the token URL.".into());
            }
            web_address(&self.token_url, "The token URL")?;
        }
        if self.sign_in == SignIn::ClientKey {
            if self.key_file.is_empty() {
                return Err("Choose the private key file.".into());
            }
            if self.key_id.is_empty() {
                return Err("Enter the key ID.".into());
            }
        }
        if !self.key_file.is_empty() && !Path::new(&self.key_file).is_file() {
            return Err(format!("There is no file {}.", self.key_file));
        }
        Ok(self)
    }

    /// The variables that sign fhir-pipes in to this server.
    pub fn env(&self, secret: Option<&str>) -> Vec<(&'static str, String)> {
        let secret = secret.unwrap_or_default().to_string();
        let account = self.account.clone();
        let mut env = match self.sign_in {
            SignIn::None => vec![],
            SignIn::Token => vec![("FHIR_PIPES_TOKEN", secret)],
            SignIn::Password => vec![
                ("FHIR_PIPES_USERNAME", account),
                ("FHIR_PIPES_PASSWORD", secret),
            ],
            SignIn::ClientSecret => vec![
                ("FHIR_PIPES_CLIENT_ID", account),
                ("FHIR_PIPES_CLIENT_SECRET", secret),
                ("FHIR_PIPES_TOKEN_URL", self.token_endpoint()),
            ],
            SignIn::ClientKey => vec![
                ("FHIR_PIPES_CLIENT_ID", account),
                ("FHIR_PIPES_CLIENT_KEY", self.key_file.clone()),
                ("FHIR_PIPES_CLIENT_KEY_ID", self.key_id.clone()),
                ("FHIR_PIPES_TOKEN_URL", self.token_endpoint()),
            ],
            SignIn::ConnectionString => vec![("FHIR_PIPES_HAPI_DATABASE_URL", secret)],
            SignIn::Google => {
                let mut env = vec![("FHIR_PIPES_GOOGLE_AUTH", "1".to_string())];
                if !self.key_file.is_empty() {
                    env.push(("GOOGLE_APPLICATION_CREDENTIALS", self.key_file.clone()));
                }
                env
            }
        };
        if self.token_basic {
            env.push(("FHIR_PIPES_TOKEN_AUTH", "basic".into()));
        }
        if !self.scope.is_empty() {
            env.push(("FHIR_PIPES_SCOPE", self.scope.clone()));
        }
        env
    }

    pub fn token_endpoint(&self) -> String {
        match self.url.strip_suffix(MEDPLUM_BASE) {
            Some(origin) if self.kind == Kind::Medplum => format!("{origin}/oauth2/token"),
            _ => self.token_url.clone(),
        }
    }

    /// The address its secret has in the Keychain.
    pub fn keychain_url(&self) -> String {
        format!("fhir-pipes-desktop://{}", self.id)
    }
}

fn in_sentence(label: &str) -> String {
    label[..1].to_lowercase() + &label[1..]
}

pub fn is_postgres_url(text: &str) -> bool {
    text.starts_with("postgres://") || text.starts_with("postgresql://")
}

pub fn web_address(url: &str, what: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| format!("{what} must start with https:// or http://."))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() {
        return Err(format!("{what} has no host name."));
    }
    // It would be saved in the settings file and shown in the output.
    if host.contains('@') {
        return Err(format!(
            "{what} has a username or password in it. Enter them under Sign-in."
        ));
    }
    Ok(())
}

/// An id for a new server; its Keychain item is found by it.
pub fn new_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{:x}", now.as_nanos())
}

/// The saved servers, in the order they were added, and their file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Store {
    path: PathBuf,
    pub servers: Vec<Server>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    servers: Vec<Server>,
}

impl Store {
    /// Reads `servers.json` in `dir`; without one there are no servers yet.
    pub fn read(dir: &Path) -> Result<Store, String> {
        let path = dir.join("servers.json");
        let file: File = settings::read(&path)?;
        Ok(Store {
            path,
            servers: file.servers,
        })
    }

    /// Whether another server has this one's name.
    pub fn name_is_taken(&self, server: &Server) -> bool {
        self.servers
            .iter()
            .any(|s| s.id != server.id && s.name.eq_ignore_ascii_case(&server.name))
    }

    /// Adds `server`, or puts it in place of the one with its id. When the
    /// file cannot be written nothing changes.
    pub fn save(&mut self, server: Server) -> Result<(), String> {
        self.change(|servers| {
            let id = server.id.clone();
            settings::put(servers, server, |saved| saved.id == id);
        })
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.change(|servers| servers.retain(|saved| saved.id != id))
    }

    /// Changes the list as the file has it now, which others may have changed.
    fn change(&mut self, change: impl FnOnce(&mut Vec<Server>)) -> Result<(), String> {
        let file = settings::update(&self.path, |file: &mut File| {
            change(&mut file.servers);
            Ok(())
        })?;
        self.servers = file.servers;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn server(kind: Kind, sign_in: SignIn, url: &str) -> Server {
        Server {
            id: "1".into(),
            name: "Test".into(),
            kind,
            url: url.into(),
            sign_in,
            account: "me".into(),
            token_url: "https://auth.example.org/token".into(),
            token_basic: true,
            scope: "system/*.read".into(),
            key_file: "/dev/null".into(),
            key_id: "k1".into(),
        }
    }

    /// The variables, without the values this file's readers can see above.
    fn env(server: Server) -> String {
        let vars: Vec<String> = server
            .env(Some("s3cret"))
            .into_iter()
            .map(|(name, value)| format!("{}={value}", name.trim_start_matches("FHIR_PIPES_")))
            .collect();
        vars.join(" ")
    }

    #[test]
    fn each_sign_in_sets_only_its_own_variables() {
        let url = "https://example.org/fhir";
        let keyed = Server {
            key_file: file!().into(),
            ..server(Kind::Hapi, SignIn::ClientKey, url)
        };
        for (server, expected) in [
            (server(Kind::Generic, SignIn::None, url), String::new()),
            (
                server(Kind::Generic, SignIn::Token, url),
                "TOKEN=s3cret".into(),
            ),
            (
                server(Kind::Aidbox, SignIn::Password, url),
                "USERNAME=me PASSWORD=s3cret".into(),
            ),
            (
                server(Kind::Generic, SignIn::ClientSecret, url),
                "CLIENT_ID=me CLIENT_SECRET=s3cret TOKEN_URL=https://auth.example.org/token \
                 TOKEN_AUTH=basic SCOPE=system/*.read"
                    .into(),
            ),
            (
                server(
                    Kind::Medplum,
                    SignIn::ClientSecret,
                    "https://api.medplum.com/fhir/R4/",
                ),
                "CLIENT_ID=me CLIENT_SECRET=s3cret TOKEN_URL=https://api.medplum.com/oauth2/token"
                    .into(),
            ),
            (
                keyed,
                format!(
                    "CLIENT_ID=me CLIENT_KEY={} CLIENT_KEY_ID=k1 \
                     TOKEN_URL=https://auth.example.org/token SCOPE=system/*.read",
                    file!()
                ),
            ),
            (
                Server {
                    key_file: String::new(),
                    ..server(Kind::Google, SignIn::Google, "projects/p/locations/l")
                },
                "GOOGLE_AUTH=1".into(),
            ),
            (
                Server {
                    key_file: file!().into(),
                    ..server(Kind::Google, SignIn::Google, "projects/p/locations/l")
                },
                format!("GOOGLE_AUTH=1 GOOGLE_APPLICATION_CREDENTIALS={}", file!()),
            ),
        ] {
            assert_eq!(env(server.checked().unwrap()), expected);
        }
    }

    #[test]
    fn what_is_missing_or_wrong_is_named() {
        let good = server(
            Kind::Generic,
            SignIn::ClientSecret,
            "https://example.org/fhir",
        );
        let wrong = |change: fn(&mut Server)| {
            let mut s = good.clone();
            change(&mut s);
            s.checked().unwrap_err()
        };
        assert!(wrong(|s| s.name = " ".into()).contains("name"));
        assert!(wrong(|s| s.url = "example.org".into()).contains("https://"));
        assert!(wrong(|s| s.url = "https://me:pw@example.org".into()).contains("password"));
        assert!(wrong(|s| s.account.clear()).contains("client ID"));
        assert!(wrong(|s| s.token_url.clear()).contains("token URL"));
        assert!(wrong(|s| s.kind = Kind::Medplum).contains("/fhir/R4"));
        assert!(
            wrong(|s| {
                s.sign_in = SignIn::ClientKey;
                s.key_file = "/no/such/key.pem".into();
            })
            .contains("no file")
        );
    }

    #[test]
    fn servers_are_kept_in_a_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("new");
        let mut store = Store::read(&dir).unwrap();
        // Another copy of the app.
        let mut other = store.clone();
        assert!(store.servers.is_empty());
        let a = server(Kind::Hapi, SignIn::Token, "https://a.example.org/fhir");
        let b = Server {
            id: "2".into(),
            name: "Other".into(),
            ..a.clone()
        };
        store.save(a.clone()).unwrap();
        other.save(b.clone()).unwrap();
        let mut store = Store::read(&dir).unwrap();
        assert_eq!(store.servers, [a.clone(), b.clone()]);
        let mode = std::fs::metadata(dir.join("servers.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        assert!(!store.name_is_taken(&a));
        assert!(store.name_is_taken(&Server {
            name: "other".into(),
            ..a
        }));
        store.remove("1").unwrap();
        assert_eq!(Store::read(&dir).unwrap().servers, [b]);
    }

    #[test]
    fn a_damaged_file_is_an_error_and_not_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("servers.json"), "{").unwrap();
        assert!(
            Store::read(dir.path())
                .unwrap_err()
                .contains("servers.json")
        );
    }
}
