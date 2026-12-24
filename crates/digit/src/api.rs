//! DIGIT's API, read-only: one sign-in, whose token goes in the body of each
//! search, and paged searches.

use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Duration;

use fhir_pipes::error::{PipesError, Result};
use fhir_pipes::http::{Auth, FetchError, FhirClient};
use serde_json::{Value, json};

/// The rows asked for in a page. A service may give fewer: the project
/// search gives 200 at most.
const PAGE: usize = 1000;

/// The client every DIGIT installation has for people who sign in with a
/// password. It has no secret.
const CLIENT: &str = "egov-user-client";

/// Where the DIGIT server is, and how to sign in.
#[derive(clap::Args, Debug, Clone)]
pub struct Conn {
    /// The server's address, e.g. https://digit.example.org; falls back to $FHIR_PIPES_DIGIT_URL
    #[arg(long = "digit", env = "FHIR_PIPES_DIGIT_URL")]
    pub url: String,
    /// The tenant to read, e.g. mz; falls back to $FHIR_PIPES_DIGIT_TENANT
    #[arg(long, env = "FHIR_PIPES_DIGIT_TENANT")]
    pub tenant: String,
    /// The username of an employee account; falls back to $FHIR_PIPES_DIGIT_USER
    #[arg(long = "digit-user", env = "FHIR_PIPES_DIGIT_USER")]
    pub user: String,
    /// Its password; falls back to $FHIR_PIPES_DIGIT_PASSWORD
    #[arg(
        long = "digit-password",
        env = "FHIR_PIPES_DIGIT_PASSWORD",
        hide_env_values = true
    )]
    pub password: String,
    /// Attempts per request
    #[arg(long, default_value_t = 5)]
    pub retries: usize,
    /// Total timeout per HTTP request, in seconds
    #[arg(long, default_value_t = 180)]
    pub timeout: u64,
}

pub struct Digit {
    base: String,
    conn: Conn,
    client: FhirClient,
    /// Has the client's name as its credentials.
    sign_in: FhirClient,
    /// `RequestInfo`, which carries the token.
    info: RefCell<Value>,
}

/// The address without a slash at its end, checked.
fn base(url: &str) -> Result<String> {
    let base = url.trim().trim_end_matches('/');
    let parsed = url::Url::parse(base).ok();
    let Some(parsed) = parsed.filter(|u| matches!(u.scheme(), "http" | "https")) else {
        return Err(PipesError::Usage(format!(
            "--digit must be an http(s) URL, got {:?}",
            fhir_pipes::redact::url(url)
        )));
    };
    // Credentials in the URL would be printed wherever the URL is.
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(PipesError::Usage(
            "--digit: give the user name and password with --digit-user and \
             $FHIR_PIPES_DIGIT_PASSWORD, not in the URL"
                .into(),
        ));
    }
    Ok(base.to_string())
}

/// What DIGIT says is wrong, out of its JSON.
fn in_its_words(e: FetchError) -> FetchError {
    let FetchError::Status { status, body } = e else {
        return e;
    };
    let said = serde_json::from_str::<Value>(&body).ok().and_then(|v| {
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let first = &v["Errors"][0];
        text(&first["message"])
            .or_else(|| text(&first["code"]))
            .or_else(|| text(&v["error_description"]))
    });
    FetchError::Status {
        status,
        body: said.unwrap_or(body),
    }
}

impl Digit {
    /// Signs in, so a wrong address or password fails before any search.
    pub fn connect(conn: &Conn) -> Result<Self> {
        let base = base(&conn.url)?;
        let client = |auth| {
            let timeout = Duration::from_secs(conn.timeout);
            FhirClient::new(auth, conn.retries, timeout).map(|c| c.for_server(&base))
        };
        let digit = Digit {
            client: client(Auth::None)?,
            sign_in: client(Auth::basic(CLIENT, ""))?,
            info: RefCell::new(Value::Null),
            conn: conn.clone(),
            base,
        };
        digit.sign_in()?;
        Ok(digit)
    }

    pub fn tenant(&self) -> &str {
        &self.conn.tenant
    }

    fn sign_in(&self) -> Result<()> {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("username", &self.conn.user)
            .append_pair("password", &self.conn.password)
            .append_pair("userType", "EMPLOYEE")
            .append_pair("scope", "read")
            .append_pair("grant_type", "password")
            .append_pair("tenantId", &self.conn.tenant)
            .finish();
        let url = format!("{}/user/oauth/token", self.base);
        let got = self
            .sign_in
            .post_for_json(&url, "application/x-www-form-urlencoded", form.into_bytes())
            .map_err(|e| match in_its_words(e) {
                e @ FetchError::Status {
                    status: 400 | 401 | 403,
                    ..
                } => PipesError::Usage(format!(
                    "DIGIT at {} refused the sign-in ({e}); check the username, the password and \
                     the tenant",
                    self.base
                )),
                e => PipesError::Environment(format!("{url}: {e}")),
            })?;
        let got: Value = serde_json::from_slice(&got.body).unwrap_or_default();
        if !got["access_token"].is_string() {
            return Err(PipesError::Environment(format!(
                "{url}: the answer has no access_token; is this the address of a DIGIT server?"
            )));
        }
        *self.info.borrow_mut() = json!({
            "apiId": "fhir-pipes",
            "msgId": "1|en_IN",
            "authToken": got["access_token"],
            "userInfo": got["UserRequest"],
        });
        Ok(())
    }

    /// One search. A token that has ended is replaced once.
    pub fn search(&self, path: &str, query: &[(&str, &str)], criteria: &Value) -> Result<Value> {
        let mut url = url::Url::parse(&format!("{}{path}", self.base))
            .map_err(|e| PipesError::Usage(format!("{}{path}: {e}", self.base)))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let ask = || {
            let mut body = criteria.clone();
            body["RequestInfo"] = self.info.borrow().clone();
            let body = body.to_string().into_bytes();
            self.client
                .post_for_json(url.as_str(), "application/json", body)
        };
        let mut got = ask();
        if matches!(got, Err(FetchError::Status { status: 401, .. })) {
            self.sign_in()?;
            got = ask();
        }
        let got = got.map_err(|e| match in_its_words(e) {
            e @ FetchError::Status {
                status: 401 | 403, ..
            } => PipesError::Usage(format!(
                "{} may not read {path} ({e}); use another account for it, or leave it out with \
                 --only",
                self.conn.user
            )),
            e => PipesError::Environment(format!("{}{path}: {e}", self.base)),
        })?;
        serde_json::from_slice(&got.body)
            .map_err(|e| PipesError::Environment(format!("{}{path}: not JSON: {e}", self.base)))
    }

    /// Every row of a search, a page at a time to `each`. `page` runs the
    /// search for a limit and an offset; `key` has the rows. Rows are given
    /// once each, by id, though one can move to another page meanwhile.
    pub fn pages(
        &self,
        key: &str,
        page: impl Fn(usize, usize) -> Result<Value>,
        mut each: impl FnMut(&Value) -> Result<()>,
    ) -> Result<()> {
        let mut seen = HashSet::new();
        let mut offset = 0;
        loop {
            let got = page(PAGE, offset)?;
            let rows = match &got[key] {
                Value::Array(rows) => rows.as_slice(),
                // Some services leave the list out when it is empty.
                Value::Null => &[],
                _ => {
                    return Err(PipesError::Environment(format!(
                        "DIGIT's answer has a {key} that is not a list"
                    )));
                }
            };
            let mut new = 0;
            for row in rows {
                // A row without an id is known by all of it.
                let id = row["id"].as_str().map(str::to_string);
                if seen.insert(id.unwrap_or_else(|| row.to_string())) {
                    new += 1;
                    each(row)?;
                }
            }
            offset += rows.len();
            let total = got["TotalCount"].as_u64().or(got["totalCount"].as_u64());
            // Not by a short page: a service can have a lower limit. And a
            // service that ignores the offset gives nothing new.
            if new == 0 || total.is_some_and(|total| offset as u64 >= total) {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_http_and_has_no_password() {
        assert_eq!(base(" https://d.org/ ").unwrap(), "https://d.org");
        assert!(base("d.org").is_err());
        let why = base("https://me:secret@d.org").unwrap_err().to_string();
        assert!(!why.contains("secret"), "{why}");
    }

    #[test]
    fn an_error_is_told_in_digits_words() {
        let said = |body: &str| {
            let status = FetchError::Status {
                status: 400,
                body: body.into(),
            };
            in_its_words(status).to_string()
        };
        let body = r#"{"Errors": [{"code": "X", "message": "No such tenant"}]}"#;
        assert_eq!(said(body), "HTTP 400: No such tenant");
        let body = r#"{"error": "invalid", "error_description": "Bad login"}"#;
        assert_eq!(said(body), "HTTP 400: Bad login");
        assert_eq!(said("<html>"), "HTTP 400: <html>");
    }
}
