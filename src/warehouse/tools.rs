//! Running the external tools: duckdb, tippecanoe, rclone and hooks.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// True when a tool or hook program is given as a path rather than a name to
/// look up on PATH: it contains `/`, or on Windows also `\`.
pub fn is_path(tool: &str) -> bool {
    tool.contains('/') || (cfg!(windows) && tool.contains('\\'))
}

/// The file names a tool can have: on Windows `duckdb` is `duckdb.exe` (or a
/// `.cmd` or `.bat` script) unless it already has an extension.
fn candidates(tool: &str) -> Vec<String> {
    if cfg!(windows) && Path::new(tool).extension().is_none() {
        [".exe", ".cmd", ".bat", ""]
            .iter()
            .map(|ext| format!("{tool}{ext}"))
            .collect()
    } else {
        vec![tool.to_string()]
    }
}

/// Where a tool is: a path as given, else the one that comes with
/// fhir-pipes (`shipped`), else the first match on PATH.
pub fn find(tool: &str) -> Option<PathBuf> {
    if is_path(tool) {
        return candidates(tool)
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_file());
    }
    if let Some(shipped) = shipped(tool) {
        return Some(shipped);
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).find_map(|dir| {
        candidates(tool)
            .into_iter()
            .map(|name| dir.join(name))
            .find(|p| p.is_file())
    })
}

/// The usual names of the tools that the desktop app ships with fhir-pipes,
/// at versions that are known to work.
const SHIPPED: [&str; 3] = ["duckdb", "tippecanoe", "rclone"];

/// The tool that comes with this program, when `tool` is the name of one.
fn shipped(tool: &str) -> Option<PathBuf> {
    beside(&std::env::current_exe().ok()?, tool)
}

/// The tool in the same directory as the program `exe`.
fn beside(exe: &Path, tool: &str) -> Option<PathBuf> {
    if !SHIPPED.contains(&tool) {
        return None;
    }
    candidates(tool)
        .into_iter()
        .map(|name| exe.with_file_name(name))
        .find(|p| p.is_file())
}

/// Fail early, before any step runs, when a tool a selected step needs is missing.
pub fn require(tools: &[(&str, &str)]) -> Result<()> {
    let missing: Vec<String> = tools
        .iter()
        .filter(|(tool, _)| find(tool).is_none())
        .map(|(tool, why)| format!("{tool} (for {why})"))
        .collect();
    if !missing.is_empty() {
        bail!("not found: {}", missing.join(", "));
    }
    Ok(())
}

/// A command that runs `tool`, the one that comes with fhir-pipes if it does.
pub fn command(tool: &str) -> Command {
    match shipped(tool) {
        Some(path) => Command::new(path),
        None => Command::new(tool),
    }
}

/// Run a command, letting its output through, and fail if it fails. A stop
/// (stop.rs) reaches it while it runs; it then fails as stopped.
pub fn run(cmd: &mut Command) -> Result<()> {
    let shown = show(cmd);
    let mut child = cmd.spawn().with_context(|| format!("starting {shown}"))?;
    let status = {
        let _registered = crate::stop::register(child.id());
        child
            .wait()
            .with_context(|| format!("waiting for {shown}"))?
    };
    if !status.success() {
        return Err(failed(&shown, status));
    }
    Ok(())
}

/// Run a command and return its standard output; standard error passes through.
pub fn output(cmd: &mut Command) -> Result<String> {
    let shown = show(cmd);
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("starting {shown}"))?;
    let out = {
        let _registered = crate::stop::register(child.id());
        child
            .wait_with_output()
            .with_context(|| format!("waiting for {shown}"))?
    };
    if !out.status.success() {
        return Err(failed(&shown, out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The error for a tool that failed: stopped, when a stop ended it.
fn failed(shown: &str, status: std::process::ExitStatus) -> anyhow::Error {
    if crate::stop::requested() {
        anyhow::Error::from(crate::error::PipesError::Stopped).context(shown.to_string())
    } else {
        anyhow::anyhow!("{shown} failed ({status})")
    }
}

/// A file with no SQL, given to duckdb's `-init`.
const NO_INIT: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// `duckdb` with `-init` an empty file, so the user's `~/.duckdbrc` does not
/// run first: it could change settings or the output format a step reads,
/// or run statements of its own. Every duckdb fhir-pipes starts is made here.
/// Agent mode, which changes the output when a coding agent runs fhir-pipes,
/// is off.
pub fn duckdb_command(duckdb: &str) -> Command {
    let mut c = command(duckdb);
    c.args(["-init", NO_INIT]).env("DUCKDB_AGENT_MODE", "0");
    c
}

/// Run a duckdb SQL script, discarding its result table.
pub fn duckdb(duckdb: &str, sql: &str) -> Result<()> {
    output(duckdb_command(duckdb).args(["-c", sql])).map(|_| ())
}

fn show(cmd: &Command) -> String {
    let program = Path::new(cmd.get_program())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let first = cmd
        .get_args()
        .next()
        .map(|a| format!(" {}", a.to_string_lossy()))
        .unwrap_or_default();
    format!("`{program}{first}`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn find_uses_path_and_explicit_paths() {
        assert!(find("sh").is_some());
        assert!(find("/bin/sh").is_some());
        assert!(find("/no/such/tool").is_none());
        assert!(find("no-such-tool-anywhere").is_none());
    }

    #[test]
    #[cfg(windows)]
    fn find_adds_exe_on_windows() {
        // cmd.exe is on every Windows PATH; it is found by its bare name.
        let cmd = find("cmd").expect("cmd on PATH");
        assert!(find(cmd.to_str().unwrap()).is_some());
        assert!(find(r"C:\no\such\tool").is_none());
        assert!(find("no-such-tool-anywhere").is_none());
    }

    #[test]
    fn a_tool_beside_the_program_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("fhir-pipes");
        for tool in SHIPPED {
            assert_eq!(beside(&exe, tool), None);
            let path = dir.path().join(&candidates(tool)[0]);
            std::fs::write(&path, "").unwrap();
            assert_eq!(beside(&exe, tool), Some(path));
        }
        // A hook's program with another name is not looked for there.
        std::fs::write(dir.path().join(&candidates("other")[0]), "").unwrap();
        assert_eq!(beside(&exe, "other"), None);
    }

    #[test]
    fn paths_and_names() {
        assert!(is_path("./tool"));
        assert!(is_path("/usr/bin/duckdb"));
        assert!(!is_path("duckdb"));
        assert_eq!(is_path(r"tools\duckdb"), cfg!(windows));
    }
}
