// ABOUTME: Runs `fhir-pipes export` as a subprocess and reports its output lines and exit.
// ABOUTME: Holds no window code, so it is tested without one.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use async_channel::{Receiver, Sender};

/// Names the fhir-pipes binary to run, in place of the one next to this
/// program or on the PATH.
pub const PROGRAM_ENV: &str = "FHIR_PIPES_BIN";

/// What the window asks to have downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub server: String,
    pub types: Vec<String>,
    pub out: PathBuf,
    pub incremental: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Line(String),
    Ended(Outcome),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Stopped,
    Failed(String),
}

impl Export {
    /// The export for the text typed into the window, or what is missing
    /// from it. Types are separated by commas or spaces.
    pub fn from_fields(
        server: &str,
        types: &str,
        out: &str,
        incremental: bool,
    ) -> Result<Export, &'static str> {
        let server = server.trim();
        let out = out.trim();
        let types: Vec<String> = types
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect();
        if server.is_empty() {
            return Err("Enter the FHIR server's base URL.");
        }
        if types.is_empty() {
            return Err("Enter at least one resource type, such as Patient.");
        }
        if out.is_empty() {
            return Err("Choose an output folder.");
        }
        Ok(Export {
            server: server.to_string(),
            types,
            out: PathBuf::from(out),
            incremental,
        })
    }

    fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["export".into(), "--server".into()];
        args.push(self.server.clone().into());
        for t in &self.types {
            args.push("--type".into());
            args.push(t.into());
        }
        args.push("--out".into());
        args.push(self.out.clone().into());
        if self.incremental {
            args.push("--incremental".into());
        }
        args
    }

    /// Start `program` on this export. Credentials are not arguments: the
    /// program reads the `FHIR_PIPES_*` variables this process was given.
    pub fn start(&self, program: &Path) -> std::io::Result<(Run, Receiver<Event>)> {
        let mut child = Command::new(program)
            .args(self.args())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (events, receiver) = async_channel::unbounded();
        let readers = [
            forward_lines(child.stdout.take().expect("stdout is piped"), &events),
            forward_lines(child.stderr.take().expect("stderr is piped"), &events),
        ];
        let state = Arc::new(Mutex::new(State {
            child,
            stopped: false,
        }));
        let run = Run(state.clone());
        thread::spawn(move || {
            for reader in readers {
                let _ = reader.join();
            }
            // Both pipes are closed, so the program has exited or is about to.
            let mut state = state.lock().unwrap();
            let status = state.child.wait();
            let _ = events.send_blocking(Event::Ended(outcome(status, state.stopped)));
        });
        Ok((run, receiver))
    }
}

struct State {
    child: Child,
    stopped: bool,
}

/// A started export.
pub struct Run(Arc<Mutex<State>>);

impl Run {
    /// Ask the program to stop. Its files are renamed into place only when
    /// complete, so an earlier download in the folder stays whole.
    pub fn stop(&self) {
        let mut state = self.0.lock().unwrap();
        // `try_wait` reaps a program that has ended; its id is not signalled.
        if matches!(state.child.try_wait(), Ok(None)) {
            state.stopped = true;
            // SAFETY: kill(2) on a child that has not been reaped.
            unsafe {
                libc::kill(state.child.id() as i32, libc::SIGTERM);
            }
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

fn forward_lines(
    pipe: impl Read + Send + 'static,
    events: &Sender<Event>,
) -> thread::JoinHandle<()> {
    let events = events.clone();
    thread::spawn(move || {
        for line in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            if events.send_blocking(Event::Line(line)).is_err() {
                break;
            }
        }
    })
}

fn outcome(status: std::io::Result<ExitStatus>, stopped: bool) -> Outcome {
    match status {
        Ok(s) if s.success() => Outcome::Succeeded,
        _ if stopped => Outcome::Stopped,
        Ok(s) => Outcome::Failed(s.to_string()),
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

/// The fhir-pipes binary to run: `$FHIR_PIPES_BIN`, else the one in this
/// program's folder, else whichever the PATH has.
pub fn program() -> PathBuf {
    if let Some(path) = std::env::var_os(PROGRAM_ENV).filter(|p| !p.is_empty()) {
        return path.into();
    }
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("fhir-pipes"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| "fhir-pipes".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn export(out: &Path) -> Export {
        Export::from_fields(
            " https://example.org/fhir ",
            "Patient, Encounter\nObservation",
            out.to_str().unwrap(),
            true,
        )
        .unwrap()
    }

    /// A program that stands in for fhir-pipes.
    fn script(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("program");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn collect(events: &Receiver<Event>) -> (Vec<String>, Outcome) {
        let mut lines = Vec::new();
        loop {
            match events.recv_blocking().unwrap() {
                Event::Line(l) => lines.push(l),
                Event::Ended(o) => return (lines, o),
            }
        }
    }

    #[test]
    fn missing_fields_are_named() {
        let missing = |s, t, o| Export::from_fields(s, t, o, false).unwrap_err();
        assert!(missing(" ", "Patient", "/tmp/x").contains("server"));
        assert!(missing("https://x", " , ", "/tmp/x").contains("resource type"));
        assert!(missing("https://x", "Patient", "").contains("folder"));
    }

    #[test]
    fn the_program_gets_the_export_as_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), r#"printf '%s\n' "$@""#);
        let (_run, events) = export(Path::new("/data/raw")).start(&program).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded);
        assert_eq!(
            lines.join(" "),
            "export --server https://example.org/fhir --type Patient --type Encounter \
             --type Observation --out /data/raw --incremental"
        );
    }

    #[test]
    fn a_line_arrives_while_the_program_still_runs() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "echo first; exec sleep 30");
        let started = Instant::now();
        let (run, events) = export(dir.path()).start(&program).unwrap();
        assert_eq!(events.recv_blocking().unwrap(), Event::Line("first".into()));
        run.stop();
        assert_eq!(collect(&events).1, Outcome::Stopped);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_failure_keeps_its_message_and_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "echo 'no such server' >&2; exit 2");
        let (_run, events) = export(dir.path()).start(&program).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(lines, ["no such server"]);
        assert_eq!(outcome, Outcome::Failed("exit status: 2".into()));
    }
}
