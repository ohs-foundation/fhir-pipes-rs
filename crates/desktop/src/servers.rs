// ABOUTME: The saved FHIR servers: what each type needs, and the settings file they are kept in.
// ABOUTME: Secrets are never written here; the window keeps them in the macOS Keychain.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Names the folder of the settings file, in place of the one in
/// ~/Library/Application Support.
pub const DIR_ENV: &str = "FHIR_PIPES_DESKTOP_DIR";

/// Every variable fhir-pipes reads credentials from.
pub const AUTH_ENV: [&str; 11] = [
    "FHIR_PIPES_TOKEN",
    "FHIR_PIPES_CLIENT_ID",
    "FHIR_PIPES_CLIENT_SECRET",
    "FHIR_PIPES_CLIENT_KEY",
    "FHIR_PIPES_CLIENT_KEY_ID",
    "FHIR_PIPES_TOKEN_URL",
    "FHIR_PIPES_TOKEN_AUTH",
    "FHIR_PIPES_SCOPE",
    "FHIR_PIPES_USERNAME",
    "FHIR_PIPES_PASSWORD",
    "FHIR_PIPES_GOOGLE_AUTH",
];

const MEDPLUM_BASE: &str = "/fhir/R4";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Generic,
    Hapi,
    Medplum,
    Aidbox,
    Google,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Generic,
        Kind::Hapi,
        Kind::Medplum,
        Kind::Aidbox,
        Kind::Google,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Generic => "Any FHIR R4 server",
            Kind::Hapi => "HAPI FHIR",
            Kind::Medplum => "Medplum",
            Kind::Aidbox => "Aidbox",
            Kind::Google => "Google Cloud Healthcare",
        }
    }

    /// The value of `--server-kind`.
    pub fn flag(self) -> &'static str {
        match self {
            Kind::Generic | Kind::Google => "generic",
            Kind::Hapi => "hapi",
            Kind::Medplum => "medplum",
            Kind::Aidbox => "aidbox",
        }
    }

    pub fn url_example(self) -> &'static str {
        match self {
            Kind::Generic => "https://example.org/fhir",
            Kind::Hapi => "https://hapi.example.org/fhir",
            Kind::Medplum => "https://api.medplum.com/fhir/R4",
            Kind::Aidbox => "https://example.aidbox.app/fhir",
            Kind::Google => "projects/…/locations/…/datasets/…/fhirStores/…",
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
        }
    }

    pub fn has_secret(self) -> bool {
        matches!(
            self,
            SignIn::Token | SignIn::Password | SignIn::ClientSecret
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
            _ => None,
        }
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

    fn token_endpoint(&self) -> String {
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

fn web_address(url: &str, what: &str) -> Result<(), String> {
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
        let file: File = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("Could not read {}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => File::default(),
            Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
        };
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

    /// The store with `server` added, or in place of the one with its id.
    pub fn with(&self, server: Server) -> Store {
        let mut store = self.clone();
        match store.servers.iter_mut().find(|s| s.id == server.id) {
            Some(saved) => *saved = server,
            None => store.servers.push(server),
        }
        store
    }

    pub fn without(&self, id: &str) -> Store {
        let mut store = self.clone();
        store.servers.retain(|s| s.id != id);
        store
    }

    /// Writes the file whole or not at all, readable by its owner only.
    pub fn write(&self) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("Could not save {}: {e}", self.path.display());
        let dir = self.path.parent().unwrap_or(Path::new("."));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(failed)?;
        let partial = self.path.with_extension("json.tmp");
        let mut json = serde_json::to_vec_pretty(&File {
            servers: self.servers.clone(),
        })
        .map_err(|e| failed(e.into()))?;
        json.push(b'\n');
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&partial)
            .map_err(failed)?;
        file.write_all(&json).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        std::fs::rename(&partial, &self.path).map_err(failed)
    }
}

/// `$FHIR_PIPES_DESKTOP_DIR`, else `FHIR Pipes` in the person's
/// Application Support folder.
pub fn settings_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(DIR_ENV).filter(|d| !d.is_empty()) {
        return dir.into();
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    Path::new(&home).join("Library/Application Support/FHIR Pipes")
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
        let store = Store::read(&dir).unwrap();
        assert!(store.servers.is_empty());
        let a = server(Kind::Hapi, SignIn::Token, "https://a.example.org/fhir");
        let b = Server {
            id: "2".into(),
            name: "Other".into(),
            ..a.clone()
        };
        store.with(a.clone()).with(b.clone()).write().unwrap();
        let store = Store::read(&dir).unwrap();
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
        store.without("1").write().unwrap();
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
