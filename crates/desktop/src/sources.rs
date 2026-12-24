// ABOUTME: The saved external sources: how each is reached, what is imported from it, and their settings file.
// ABOUTME: Secrets are never written here; the pages keep them in the macOS Keychain.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::conversions::{self, Which};
use crate::places::Places;
use crate::process::Call;
use crate::servers::web_address;
use crate::settings;

/// The longest short name fhir-pipes-dhis2 takes. It is in every id, and an id
/// has 64 characters at most.
const INSTANCE_MAX: usize = 16;

const USER_ENV: &str = "FHIR_PIPES_DHIS2_USER";
const PASSWORD_ENV: &str = "FHIR_PIPES_DHIS2_PASSWORD";
const TOKEN_ENV: &str = "FHIR_PIPES_DHIS2_TOKEN";
const DIGIT_USER_ENV: &str = "FHIR_PIPES_DIGIT_USER";
const DIGIT_PASSWORD_ENV: &str = "FHIR_PIPES_DIGIT_PASSWORD";

/// What `digit extract` reads: its name there, and what the page says.
pub const DIGIT_PARTS: [(&str, &str); 6] = [
    ("campaigns", "Campaigns"),
    ("projects", "Projects and their targets"),
    (
        "project-types",
        "Project types, with their rounds and doses",
    ),
    ("products", "Products"),
    ("boundaries", "Boundaries"),
    ("facilities", "Facilities"),
];

/// The system a source is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Dhis2,
    /// The health campaign platform.
    Digit,
    /// Any system: its records are files that another program wrote.
    Records,
    /// GeoJSON of boundaries, and CSV of sites.
    Places,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Dhis2, Kind::Digit, Kind::Records, Kind::Places];

    /// Whether it is a server, which has an address and an account.
    pub fn is_server(self) -> bool {
        matches!(self, Kind::Dhis2 | Kind::Digit)
    }

    /// The conversion for what is read from it, when it is one system.
    pub fn conversion(self) -> Option<Which> {
        let name = match self {
            Kind::Dhis2 => conversions::DHIS2,
            Kind::Digit => conversions::DIGIT,
            Kind::Records | Kind::Places => return None,
        };
        Some(Which::Included(name.into()))
    }

    /// What it is called where one is added.
    pub fn adds(self) -> &'static str {
        match self {
            Kind::Dhis2 => "DHIS2 server",
            Kind::Digit => "DIGIT server",
            Kind::Records => "Other system",
            Kind::Places => "Boundaries and sites",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Dhis2 => "DHIS2",
            Kind::Digit => "DIGIT",
            Kind::Records => "Files of records",
            Kind::Places => "Boundaries and sites",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignIn {
    #[default]
    Password,
    Token,
}

impl SignIn {
    pub const ALL: [SignIn; 2] = [SignIn::Password, SignIn::Token];

    pub fn title(self) -> &'static str {
        match self {
            SignIn::Password => "Username and password",
            SignIn::Token => "Personal access token",
        }
    }

    pub fn secret_label(self) -> &'static str {
        match self {
            SignIn::Password => "Password",
            SignIn::Token => "Token",
        }
    }
}

/// A saved source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// The part of a DIGIT server that is read.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    /// In the id of every resource made from a server.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub instance: String,
    pub sign_in: SignIn,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// The folder of the files, when it is not a server.
    #[serde(skip_serializing_if = "path_is_empty")]
    pub records: PathBuf,
    /// What makes FHIR resources of its records, if one was chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion: Option<Which>,
    /// The files of boundaries and sites, when it has those.
    #[serde(skip_serializing_if = "no_places")]
    pub places: Places,
    pub import: Import,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<LastImport>,
}

fn no_places(places: &Places) -> bool {
    *places == Places::default()
}

fn path_is_empty(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

/// What is imported from a source, and where to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Import {
    /// Indicators and their values are imported, and not only org units.
    pub values: bool,
    pub indicators: Vec<Chosen>,
    pub levels: Vec<Level>,
    /// DHIS2 periods and date ranges, as they were typed.
    pub periods: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub country_code: String,
    /// The names of the parts in `DIGIT_PARTS` that are not read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
    pub out: PathBuf,
}

impl Default for Import {
    fn default() -> Self {
        Import {
            values: true,
            indicators: Vec::new(),
            levels: Vec::new(),
            periods: "LAST_12_MONTHS".into(),
            country_code: String::new(),
            left_out: Vec::new(),
            out: PathBuf::new(),
        }
    }
}

/// Something in DHIS2 that says which values to get.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub list: List,
    pub id: String,
    pub name: String,
}

/// A level of the org unit tree; the top is 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Level {
    pub level: u32,
    pub name: String,
}

/// The lists of a DHIS2 server that indicators are chosen from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum List {
    IndicatorGroups,
    Indicators,
    DataElementGroups,
    DataElements,
    DataSets,
}

impl List {
    pub const ALL: [List; 5] = [
        List::IndicatorGroups,
        List::Indicators,
        List::DataElementGroups,
        List::DataElements,
        List::DataSets,
    ];

    pub fn title(self) -> &'static str {
        match self {
            List::IndicatorGroups => "Indicator groups",
            List::Indicators => "Indicators",
            List::DataElementGroups => "Data element groups",
            List::DataElements => "Data elements",
            List::DataSets => "Data sets (reporting rates)",
        }
    }

    /// What `dhis2 list` calls it.
    fn argument(self) -> &'static str {
        match self {
            List::IndicatorGroups => "indicator-groups",
            List::Indicators => "indicators",
            List::DataElementGroups => "data-element-groups",
            List::DataElements => "data-elements",
            List::DataSets => "data-sets",
        }
    }

    /// The option of `dhis2 extract` that takes a UID of it.
    fn option(self) -> &'static str {
        match self {
            List::IndicatorGroups => "--indicator-group",
            List::Indicators => "--indicator",
            List::DataElementGroups => "--data-element-group",
            List::DataElements => "--data-element",
            List::DataSets => "--data-set",
        }
    }
}

/// The last import that finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastImport {
    pub at: Timestamp,
    pub seconds: u64,
    /// How many resources of each type it wrote.
    pub counts: BTreeMap<String, u64>,
}

impl Source {
    /// The source with surrounding spaces and the fields it does not use
    /// removed, or what is wrong with it.
    pub fn checked(mut self) -> Result<Source, String> {
        for field in [
            &mut self.name,
            &mut self.url,
            &mut self.tenant,
            &mut self.instance,
            &mut self.user,
        ] {
            *field = field.trim().to_string();
        }
        self.url.truncate(self.url.trim_end_matches('/').len());
        if self.kind == Kind::Digit {
            self.sign_in = SignIn::Password;
        } else {
            self.tenant.clear();
        }
        if self.sign_in == SignIn::Token {
            self.user.clear();
        }
        if self.name.is_empty() {
            return Err("Enter a name.".into());
        }
        if !self.kind.is_server() {
            return Ok(self);
        }
        if self.url.is_empty() {
            let title = self.kind.title();
            return Err(format!("Enter the address of the {title} server."));
        }
        web_address(&self.url, "The address")?;
        if self.kind == Kind::Digit && self.tenant.is_empty() {
            return Err("Enter the tenant, such as mz.".into());
        }
        if self.instance.is_empty() {
            self.instance = short_name(&self.name);
        }
        let valid = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if self.instance.is_empty()
            || self.instance.len() > INSTANCE_MAX
            || !self.instance.chars().all(valid)
        {
            return Err(format!(
                "Enter a short name of up to {INSTANCE_MAX} letters, digits and hyphens, such as sl-demo."
            ));
        }
        if self.sign_in == SignIn::Password && self.user.is_empty() {
            return Err("Enter the username.".into());
        }
        Ok(self)
    }

    /// The conversion that was chosen, or the one for its kind.
    pub fn conversion(&self) -> Option<Which> {
        self.conversion.clone().or_else(|| self.kind.conversion())
    }

    /// What tells its resources from those of another server, as values for
    /// the parameters a conversion may have. DHIS2's are in its records.
    pub fn parameters(&self) -> Vec<(&'static str, String)> {
        if self.kind != Kind::Digit {
            return Vec::new();
        }
        vec![
            ("instance", self.instance.clone()),
            ("instanceTitle", self.name.clone()),
            ("idPrefix", format!("{}-", self.instance)),
        ]
    }

    /// The variables that sign the connector in to this source.
    fn env(&self, secret: &str) -> Vec<(&'static str, String)> {
        if self.kind == Kind::Digit {
            return vec![
                (DIGIT_USER_ENV, self.user.clone()),
                (DIGIT_PASSWORD_ENV, secret.to_string()),
            ];
        }
        match self.sign_in {
            SignIn::Password => vec![
                (USER_ENV, self.user.clone()),
                (PASSWORD_ENV, secret.to_string()),
            ],
            SignIn::Token => vec![(TOKEN_ENV, secret.to_string())],
        }
    }

    fn call(&self, args: Vec<OsString>, secret: &str) -> Call {
        let (connector, address) = match self.kind {
            Kind::Digit => ("digit", "--digit"),
            _ => ("dhis2", "--dhis2"),
        };
        let mut all: Vec<OsString> = vec![connector.into()];
        all.extend(args);
        all.push(option(address, &self.url));
        if self.kind == Kind::Digit {
            all.push(option("--tenant", &self.tenant));
        }
        Call::new(all, self.env(secret))
    }

    /// Signs in, to see whether that works.
    pub fn try_it(&self, secret: &str) -> Call {
        match self.kind {
            Kind::Digit => self.call(vec!["check".into()], secret),
            // Every server has levels.
            _ => self.list_levels(secret),
        }
    }

    pub fn list_levels(&self, secret: &str) -> Call {
        self.list("org-unit-levels", secret)
    }

    pub fn list_of(&self, list: List, secret: &str) -> Call {
        self.list(list.argument(), secret)
    }

    fn list(&self, what: &str, secret: &str) -> Call {
        let args = ["list", what, "--format=json"].map(OsString::from);
        self.call(args.into(), secret)
    }

    /// Writes the records of what is imported to the folder `records`.
    pub fn extract(&self, records: &Path, secret: &str) -> Call {
        let import = &self.import;
        if self.kind == Kind::Digit {
            let mut args = vec!["extract".into(), path_option("--out", records)];
            if !import.left_out.is_empty() {
                let parts = import.digit_parts();
                args.extend(parts.map(|(name, _)| option("--only", name)));
            }
            return self.call(args, secret);
        }
        let mut args: Vec<OsString> = vec!["extract".into(), "all".into()];
        args.push(option("--instance", &self.instance));
        if !import.country_code.is_empty() {
            args.push(option("--country-code", &import.country_code));
        }
        if import.values {
            for chosen in &import.indicators {
                args.push(option(chosen.list.option(), &chosen.id));
            }
            for level in &import.levels {
                args.push(option("--level", &level.level.to_string()));
            }
            for period in periods(&import.periods) {
                let name = if period.contains(':') {
                    "--range"
                } else {
                    "--period"
                };
                args.push(option(name, period));
            }
        } else {
            args.extend(["--skip=measures", "--skip=reports"].map(OsString::from));
        }
        args.push(path_option("--out", records));
        self.call(args, secret)
    }

    /// The address its secret has in the Keychain.
    pub fn keychain_url(&self) -> String {
        format!("fhir-pipes-desktop://source/{}", self.id)
    }

    /// The account name the Keychain shows; a token has none, so the
    /// source's name.
    pub fn account(&self) -> &str {
        if self.user.is_empty() {
            &self.name
        } else {
            &self.user
        }
    }
}

impl Import {
    /// The parts of a DIGIT server that are read.
    pub fn digit_parts(&self) -> impl Iterator<Item = (&'static str, &'static str)> {
        let read = |(name, _): &(&str, &str)| !self.left_out.iter().any(|out| out == name);
        DIGIT_PARTS.into_iter().filter(read)
    }

    /// The settings, or what is missing from them.
    pub fn checked(mut self) -> Result<Import, String> {
        self.country_code = self.country_code.trim().to_string();
        if self.values {
            if self.indicators.is_empty() {
                return Err("Choose at least one indicator group or indicator.".into());
            }
            if self.levels.is_empty() {
                return Err("Choose at least one org unit level.".into());
            }
            if periods(&self.periods).next().is_none() {
                return Err("Enter at least one period, such as 2025 or LAST_12_MONTHS.".into());
            }
        }
        if self.out.as_os_str().is_empty() {
            return Err("Choose an output folder.".into());
        }
        if !self.out.is_absolute() {
            return Err("Choose the output folder, or enter its whole path.".into());
        }
        Ok(self)
    }
}

/// `--name=value`, so that a value that begins with a hyphen is not taken for
/// an option.
fn option(name: &str, value: &str) -> OsString {
    format!("{name}={value}").into()
}

pub fn path_option(name: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(format!("{name}="));
    arg.push(path);
    arg
}

fn periods(typed: &str) -> impl Iterator<Item = &str> {
    typed
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
}

/// A short name made from `name`: `Sierra Leone (demo)` is `sierra-leone-dem`.
pub fn short_name(name: &str) -> String {
    let mut short = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            short.push(c.to_ascii_lowercase());
        } else if !short.is_empty() && !short.ends_with('-') {
            short.push('-');
        }
    }
    if short.len() > INSTANCE_MAX {
        // Whole words where there is more than one.
        let cut = short[..=INSTANCE_MAX].rfind('-').unwrap_or(INSTANCE_MAX);
        short.truncate(cut);
    }
    short.trim_end_matches('-').to_string()
}

/// The saved sources, in the order they were added, and their file.
#[derive(Debug, Clone)]
pub struct Sources {
    path: PathBuf,
    pub sources: Vec<Source>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    sources: Vec<Source>,
}

impl Sources {
    /// Reads `sources.json` in `dir`; without one there are no sources yet.
    pub fn read(dir: &Path) -> Result<Sources, String> {
        let path = dir.join("sources.json");
        let File { sources } = settings::read(&path)?;
        Ok(Sources { path, sources })
    }

    pub fn get(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }

    /// Whether another source has the name or short name of `source`. Two
    /// with one short name would give their resources the same ids.
    pub fn taken(&self, source: &Source) -> Option<String> {
        let others = || self.sources.iter().filter(|s| s.id != source.id);
        if others().any(|s| s.name.eq_ignore_ascii_case(&source.name)) {
            return Some(format!("There is already a source named {}.", source.name));
        }
        if source.instance.is_empty() {
            return None;
        }
        let other = others().find(|s| s.instance.eq_ignore_ascii_case(&source.instance))?;
        Some(format!(
            "{} already has the short name {}. Enter another.",
            other.name, source.instance
        ))
    }

    /// Adds `source`, or puts it in place of the one with its id. When the
    /// file cannot be written nothing changes.
    pub fn save(&mut self, source: Source) -> Result<(), String> {
        self.change(|sources| {
            let id = source.id.clone();
            settings::put(sources, source, |saved| saved.id == id);
            Ok(())
        })
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.change(|sources| {
            sources.retain(|saved| saved.id != id);
            Ok(())
        })
    }

    /// Changes the list as the file has it now, which others may have changed.
    fn change(
        &mut self,
        change: impl FnOnce(&mut Vec<Source>) -> Result<(), String>,
    ) -> Result<(), String> {
        let file = settings::update(&self.path, |file: &mut File| change(&mut file.sources))?;
        self.sources = file.sources;
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::{collect, script};

    pub fn demo() -> Source {
        Source {
            id: "1".into(),
            name: "Sierra Leone demo".into(),
            url: "https://dhis2.example.org/demo".into(),
            instance: "sl-demo".into(),
            user: "admin".into(),
            import: Import {
                indicators: vec![
                    Chosen {
                        list: List::IndicatorGroups,
                        id: "srxUNt2w5jn".into(),
                        name: "Immunization".into(),
                    },
                    Chosen {
                        list: List::DataSets,
                        id: "lyLU2wR22tC".into(),
                        name: "ART monthly summary".into(),
                    },
                ],
                levels: vec![Level {
                    level: 2,
                    name: "District".into(),
                }],
                periods: "2025, LAST_12_MONTHS\n2026-04-05:2026-05-20".into(),
                country_code: "SLE".into(),
                out: "/data/dhis2".into(),
                ..Import::default()
            },
            ..Source::default()
        }
    }

    /// The arguments and the credentials the program gets.
    fn given(call: &Call) -> String {
        let dir = tempfile::tempdir().unwrap();
        let body = r#"echo "$*"; env | grep -E '^FHIR_PIPES_(DHIS2|DIGIT)' | sort"#;
        let program = script(dir.path(), body);
        let (_run, events) = call.start(&program).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded);
        lines.join("\n")
    }

    #[test]
    fn an_import_is_given_as_options_and_the_password_is_not() {
        let mut source = demo();
        assert_eq!(
            given(&source.extract(Path::new("/tmp/r"), "s3cret")),
            "dhis2 extract all --instance=sl-demo --country-code=SLE \
             --indicator-group=srxUNt2w5jn --data-set=lyLU2wR22tC --level=2 --period=2025 \
             --period=LAST_12_MONTHS --range=2026-04-05:2026-05-20 --out=/tmp/r \
             --dhis2=https://dhis2.example.org/demo\n\
             FHIR_PIPES_DHIS2_PASSWORD=s3cret\nFHIR_PIPES_DHIS2_USER=admin"
        );
        source.import.values = false;
        source.sign_in = SignIn::Token;
        assert_eq!(
            given(&source.extract(Path::new("/tmp/r"), "s3cret")),
            "dhis2 extract all --instance=sl-demo --country-code=SLE --skip=measures \
             --skip=reports --out=/tmp/r --dhis2=https://dhis2.example.org/demo\n\
             FHIR_PIPES_DHIS2_TOKEN=s3cret"
        );
        assert_eq!(
            given(&source.list_of(List::Indicators, "s3cret")),
            "dhis2 list indicators --format=json --dhis2=https://dhis2.example.org/demo\n\
             FHIR_PIPES_DHIS2_TOKEN=s3cret"
        );
    }

    #[test]
    fn a_digit_server_is_read_by_its_own_connector() {
        let source = Source {
            kind: Kind::Digit,
            tenant: " mz ".into(),
            sign_in: SignIn::Token,
            ..demo()
        };
        let mut source = source.checked().unwrap();
        let signs_in = "--digit=https://dhis2.example.org/demo --tenant=mz\n\
                        FHIR_PIPES_DIGIT_PASSWORD=s3cret\nFHIR_PIPES_DIGIT_USER=admin";
        assert_eq!(
            given(&source.try_it("s3cret")),
            format!("digit check {signs_in}")
        );
        let out = Path::new("/tmp/r");
        assert_eq!(
            given(&source.extract(out, "s3cret")),
            format!("digit extract --out=/tmp/r {signs_in}")
        );
        let parts = ["campaigns", "projects", "project-types", "boundaries"];
        source.import.left_out = parts.map(String::from).into();
        assert_eq!(
            given(&source.extract(out, "s3cret")),
            format!("digit extract --out=/tmp/r --only=products --only=facilities {signs_in}")
        );
        let has = source.conversion().unwrap().parameters();
        for (name, _) in source.parameters() {
            assert!(has.contains(name), "{name}");
        }
        source.tenant.clear();
        assert!(source.checked().unwrap_err().contains("tenant"));
    }

    #[test]
    fn a_source_is_checked_and_gets_a_short_name() {
        let source = Source {
            name: " Sierra Leone (demo) ".into(),
            url: "https://dhis2.example.org/demo/ ".into(),
            user: "admin".into(),
            ..Source::default()
        };
        let checked = source.clone().checked().unwrap();
        assert_eq!(checked.url, "https://dhis2.example.org/demo");
        assert_eq!(checked.instance, "sierra-leone");
        let problem = |change: fn(&mut Source)| {
            let mut source = source.clone();
            change(&mut source);
            source.checked().unwrap_err()
        };
        assert!(problem(|s| s.name.clear()).contains("name"));
        assert!(problem(|s| s.url = "dhis2.example.org".into()).contains("https://"));
        assert!(problem(|s| s.url = "https://a:b@example.org".into()).contains("password"));
        assert!(problem(|s| s.instance = "sl_demo".into()).contains("short name"));
        assert!(problem(|s| s.name = "سيراليون".into()).contains("short name"));
        assert!(problem(|s| s.user.clear()).contains("username"));
    }

    #[test]
    fn a_source_of_files_needs_a_name_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut sources = Sources::read(dir.path()).unwrap();
        for (id, name) in [("1", "Visits"), ("2", "Stock")] {
            let source = Source {
                id: id.into(),
                name: name.into(),
                kind: Kind::Records,
                ..Source::default()
            };
            let source = source.checked().unwrap();
            assert_eq!(sources.taken(&source), None);
            assert_eq!(source.conversion(), None);
            sources.save(source).unwrap();
        }
        let dhis2 = Which::Included(conversions::DHIS2.into());
        assert_eq!(demo().conversion(), Some(dhis2));
    }

    #[test]
    fn what_an_import_lacks_is_named() {
        let problem = |change: fn(&mut Import)| {
            let mut import = demo().import;
            change(&mut import);
            import.checked().unwrap_err()
        };
        assert!(demo().import.checked().is_ok());
        assert!(problem(|i| i.indicators.clear()).contains("indicator"));
        assert!(problem(|i| i.levels.clear()).contains("level"));
        assert!(problem(|i| i.periods = " , ".into()).contains("period"));
        assert!(problem(|i| i.out = PathBuf::new()).contains("folder"));
        assert!(problem(|i| i.out = "dhis2".into()).contains("whole path"));
        let org_units = Import {
            values: false,
            out: "/data".into(),
            ..Import::default()
        };
        assert!(org_units.checked().is_ok());
    }

    #[test]
    fn sources_are_saved_without_a_secret_and_names_are_not_shared() {
        let dir = tempfile::tempdir().unwrap();
        let mut sources = Sources::read(dir.path()).unwrap();
        sources.save(demo()).unwrap();
        let mut sources = Sources::read(dir.path()).unwrap();
        assert_eq!(sources.get("1"), Some(&demo()));
        assert!(sources.taken(&demo()).is_none());
        let other = Source {
            id: "2".into(),
            ..demo()
        };
        assert!(sources.taken(&other).unwrap().contains("named"));
        let other = Source {
            name: "Another".into(),
            ..other
        };
        assert!(sources.taken(&other).unwrap().contains("short name"));
        sources.remove("1").unwrap();
        assert!(Sources::read(dir.path()).unwrap().sources.is_empty());
    }
}
