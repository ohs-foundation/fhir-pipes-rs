// ABOUTME: Runs fhir-pipes as a subprocess and reports its output lines and how it ended.
// ABOUTME: Holds no window code, so it is tested without one.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

/// Names the fhir-pipes binary to run, in place of the one next to this
/// program or on the PATH.
pub const PROGRAM_ENV: &str = "FHIR_PIPES_BIN";

/// How many started programs, and tasks of this app, have not ended.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Whether something this app started is still running.
pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed) > 0
}

/// Waits until the programs that were told to stop have ended and their
/// temporary folders are removed, but no longer than `most`.
pub fn wait_for_all(most: Duration) {
    let since = Instant::now();
    while running() && since.elapsed() < most {
        thread::sleep(Duration::from_millis(10));
    }
}

/// Work of this app's own that quitting would stop, until it is dropped.
pub struct Busy(());

impl Busy {
    pub fn new() -> Busy {
        RUNNING.fetch_add(1, Ordering::Relaxed);
        Busy(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// A line of standard output.
    Out(String),
    /// A line of standard error.
    Err(String),
    Ended(Outcome),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Succeeded,
    Stopped,
    Failed(String),
}

/// A fhir-pipes command line and the variables that carry its credentials.
/// Not `Debug`, so that a secret is not printed by accident.
pub struct Call {
    args: Vec<OsString>,
    env: Vec<(&'static str, String)>,
    /// The folder to run in, if not this program's.
    dir: Option<PathBuf>,
    /// What it reads from standard input.
    input: Option<String>,
    folders: Vec<Arc<TempDir>>,
}

impl From<Vec<OsString>> for Call {
    fn from(args: Vec<OsString>) -> Call {
        Call::new(args, Vec::new())
    }
}

impl Call {
    pub fn new(args: Vec<OsString>, env: Vec<(&'static str, String)>) -> Call {
        Call {
            args,
            env,
            dir: None,
            input: None,
            folders: Vec::new(),
        }
    }

    /// Gives the command `text` to read. Unlike an argument, other programs
    /// cannot list it.
    pub fn with_input(mut self, text: &str) -> Call {
        self.input = Some(text.to_string());
        self
    }

    /// Keeps a temporary folder that the program writes to until it has ended.
    /// Were it removed earlier, what the program still writes, which can be
    /// patients' data, could stay behind.
    pub fn keeping(mut self, folder: &Arc<TempDir>) -> Call {
        self.folders.push(folder.clone());
        self
    }

    pub fn in_dir(mut self, dir: &Path) -> Call {
        self.dir = Some(dir.to_path_buf());
        self
    }

    /// Start `program`. Credentials are in its environment, not its
    /// arguments, which other programs can list. The FHIR_PIPES_ variables
    /// this process was given are left out: they would take the place of
    /// saved settings.
    pub fn start(&self, program: &Path) -> std::io::Result<(Run, Receiver<Event>)> {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("FHIR_PIPES_") {
                command.env_remove(name);
            }
        }
        if let Some(dir) = &self.dir {
            command.current_dir(dir);
        }
        let mut child = command
            .args(&self.args)
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .stdin(match self.input {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        RUNNING.fetch_add(1, Ordering::Relaxed);
        if let (Some(mut stdin), Some(input)) = (child.stdin.take(), self.input.clone()) {
            // It may write before it has read everything, or never read it.
            thread::spawn(move || {
                let _ = stdin.write_all(input.as_bytes());
            });
        }
        let (events, receiver) = async_channel::unbounded();
        let readers = [
            forward_lines(
                child.stdout.take().expect("stdout is piped"),
                Event::Out,
                &events,
            ),
            forward_lines(
                child.stderr.take().expect("stderr is piped"),
                Event::Err,
                &events,
            ),
        ];
        let state = Arc::new(Mutex::new(State {
            child,
            stopped: false,
        }));
        let run = Run(state.clone());
        let folders = self.folders.clone();
        thread::spawn(move || {
            for reader in readers {
                let _ = reader.join();
            }
            // Both pipes are closed, so the program has exited or is about to.
            let mut state = state.lock().unwrap();
            let status = state.child.wait();
            drop(folders);
            RUNNING.fetch_sub(1, Ordering::Relaxed);
            let _ = events.send_blocking(Event::Ended(outcome(status, state.stopped)));
        });
        Ok((run, receiver))
    }
}

struct State {
    child: Child,
    stopped: bool,
}

/// A started command.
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
    event: fn(String) -> Event,
    events: &Sender<Event>,
) -> thread::JoinHandle<()> {
    let events = events.clone();
    thread::spawn(move || {
        for line in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            if events.send_blocking(event(line)).is_err() {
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

/// Starts `call` with the fhir-pipes binary, or says why it could not.
pub fn start(call: &Call) -> Result<(Run, Receiver<Event>), String> {
    let program = program();
    call.start(&program)
        .map_err(|e| format!("Could not run {}: {e}", program.display()))
}

/// The fhir-pipes binary to run: `$FHIR_PIPES_BIN`, else the one in this
/// program's folder, else whichever the PATH has.
pub fn program() -> PathBuf {
    // Tests of pages run nothing, whatever this computer has installed: the
    // test executor fails when another thread wakes it.
    if cfg!(test) {
        return "/nonexistent/fhir-pipes".into();
    }
    if let Some(path) = std::env::var_os(PROGRAM_ENV).filter(|p| !p.is_empty()) {
        return path.into();
    }
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("fhir-pipes"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| "fhir-pipes".into())
}

/// How fhir-pipes and its connectors begin the message they end with.
const ENDED_BY: [&str; 3] = ["fhir-pipes: ", "fhir-pipes-dhis2: ", "fhir-pipes-digit: "];

/// Keeps the line of standard error that best says why a run failed: the
/// first line of the program's own message, else the last line.
pub fn note_problem(problem: &mut Option<String>, line: &str) {
    let ends = |line: &str| ENDED_BY.iter().any(|name| line.starts_with(name));
    if !line.trim().is_empty() && (!problem.as_deref().is_some_and(ends) || ends(line)) {
        // A server's answer can follow on the lines below, as JSON.
        *problem = Some(line.trim_end_matches([' ', ':', '{']).to_string());
    }
}

/// Why a run failed: the program's own message, or how it ended without one.
pub fn why_failed(problem: Option<String>, ended: String) -> String {
    let Some(problem) = problem else {
        return ended;
    };
    let told = ENDED_BY.iter().find_map(|name| problem.strip_prefix(name));
    told.map_or(problem.clone(), str::to_string)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// A program that stands in for fhir-pipes.
    pub fn script(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("program");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Every line, from either pipe, and the outcome.
    pub fn collect(events: &Receiver<Event>) -> (Vec<String>, Outcome) {
        let mut lines = Vec::new();
        loop {
            match events.recv_blocking().unwrap() {
                Event::Out(l) | Event::Err(l) => lines.push(l),
                Event::Ended(o) => return (lines, o),
            }
        }
    }

    fn call() -> Call {
        Call::new(
            vec!["export".into()],
            vec![("FHIR_PIPES_TOKEN", "s3cret".into())],
        )
    }

    #[test]
    fn the_secret_is_in_the_environment_and_inherited_credentials_are_not() {
        let dir = tempfile::tempdir().unwrap();
        // HOME stands in for a variable this process was given and passes on.
        let program = script(
            dir.path(),
            r#"echo "$*"; echo "token=$FHIR_PIPES_TOKEN home=${HOME:+set}""#,
        );
        let (_run, events) = call().start(&program).unwrap();
        assert_eq!(collect(&events).0, ["export", "token=s3cret home=set"]);
        // SAFETY: no other test reads or sets this variable.
        unsafe { std::env::set_var("FHIR_PIPES_PASSWORD", "inherited") };
        let program = script(dir.path(), r#"echo "password=$FHIR_PIPES_PASSWORD""#);
        let (_run, events) = call().start(&program).unwrap();
        assert_eq!(collect(&events).0, ["password="]);
    }

    #[test]
    fn a_long_input_is_read_and_is_not_an_argument() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), r#"echo "args=$*"; echo early; wc -c"#);
        let call = call().with_input(&"x".repeat(300_000));
        let (lines, outcome) = collect(&call.start(&program).unwrap().1);
        assert_eq!(outcome, Outcome::Succeeded);
        let lines: Vec<&str> = lines.iter().map(|l| l.trim()).collect();
        assert_eq!(lines, ["args=export", "early", "300000"]);
    }

    #[test]
    fn a_line_arrives_while_the_program_still_runs() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "echo first; exec sleep 30");
        let started = Instant::now();
        let (run, events) = call().start(&program).unwrap();
        assert_eq!(events.recv_blocking().unwrap(), Event::Out("first".into()));
        assert!(running());
        run.stop();
        assert_eq!(collect(&events).1, Outcome::Stopped);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_folder_is_removed_once_the_program_that_writes_to_it_has_ended() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"trap 'sleep 0.3; mkdir -p "$1/late"; echo row > "$1/late/rows.csv"; exit 1' TERM
echo ready; while :; do sleep 0.05; done"#,
        );
        let folder = Arc::new(tempfile::tempdir().unwrap());
        let path = folder.path().to_path_buf();
        let call = Call::new(vec![path.clone().into()], Vec::new()).keeping(&folder);
        let (run, events) = call.start(&program).unwrap();
        drop(call);
        assert_eq!(events.recv_blocking().unwrap(), Event::Out("ready".into()));
        // As when a page is closed.
        drop((run, folder));
        assert!(path.exists());
        assert!(matches!(collect(&events).1, Outcome::Stopped));
        assert!(!path.exists());
    }

    #[test]
    fn a_failure_keeps_its_message_and_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "echo 'no such server' >&2; exit 2");
        let (_run, events) = call().start(&program).unwrap();
        assert_eq!(
            events.recv_blocking().unwrap(),
            Event::Err("no such server".into())
        );
        assert_eq!(collect(&events).1, Outcome::Failed("exit status: 2".into()));
    }

    #[test]
    fn a_failed_run_is_explained_by_the_programs_own_message() {
        let why = |lines: &[&str]| {
            let mut problem = None;
            lines
                .iter()
                .for_each(|line| note_problem(&mut problem, line));
            why_failed(problem, "exit code 1".into())
        };
        assert_eq!(why(&[]), "exit code 1");
        assert_eq!(why(&["reading", "last", ""]), "last");
        let said = ["reading", "fhir-pipes: HTTP 401: {", "  \"issue\": []", "}"];
        assert_eq!(why(&said), "HTTP 401");
    }
}
