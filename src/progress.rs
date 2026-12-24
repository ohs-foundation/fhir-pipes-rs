//! Progress of a long command: lines of text for a person, and with
//! `--progress json` events for a program, one JSON object per line on
//! stderr (docs/progress.md).
//!
//! A text line is printed at most every few seconds, so a type that takes
//! minutes does not look stuck and a quick one prints nothing more than its
//! summary. Whether events are written is set once per process, by `run`.

use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::error::PipesError;

/// The time between two text lines, and before the first.
const TEXT_EVERY: Duration = Duration::from_secs(5);

/// The time between two events of one count.
const EVENT_EVERY: Duration = Duration::from_millis(200);

/// The version of the events, in the first one. It goes up when an event or
/// a field changes its meaning or goes away, not when one is added.
const VERSION: u32 = 1;

static EVENTS: AtomicBool = AtomicBool::new(false);

#[derive(clap::ValueEnum, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// Lines of text now and then.
    #[default]
    Text,
    /// Also events for a program, a JSON object per line on stderr.
    Json,
}

#[derive(clap::Args, Clone, Copy, Debug, Default)]
pub struct ProgressArgs {
    /// How to report progress: `json` also writes events for a program to
    /// stderr, one JSON object per line (see docs/progress.md)
    #[arg(long = "progress", value_enum, value_name = "FORMAT", default_value_t)]
    pub format: Format,
}

/// What is being counted.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Task {
    /// Resources downloaded from a server or its database.
    Download,
    /// Boundary files fetched for Locations.
    Boundaries,
    /// Resources the views have run over.
    Views,
}

/// What a finished file holds.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The resources of one type, as NDJSON.
    Resources,
    /// A view's or a Library's table.
    Table,
}

/// One line of `--progress json`. The tag comes first, so a reader can tell
/// an event from the text around it by how the line starts.
#[derive(Serialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Event<'a> {
    Run {
        version: u32,
        command: &'a str,
    },
    Steps {
        steps: &'a [&'a str],
    },
    Step {
        step: &'a str,
        state: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        seconds: Option<f64>,
    },
    Progress {
        task: Task,
        #[serde(skip_serializing_if = "Option::is_none")]
        item: Option<&'a str>,
        done: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        total: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fraction: Option<f64>,
    },
    Message {
        task: Task,
        text: &'a str,
    },
    Output {
        kind: Kind,
        name: &'a str,
        path: String,
        count: u64,
    },
    End {
        outcome: &'a str,
        exit_code: i32,
        seconds: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

/// Whether events are written.
pub fn events() -> bool {
    EVENTS.load(Ordering::Relaxed)
}

fn emit(event: &Event) {
    if !events() {
        return;
    }
    let Ok(mut line) = serde_json::to_string(event) else {
        return;
    };
    line.push('\n');
    // One write, so a line is not mixed with another program's. A reader
    // that has gone away does not stop the run.
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// Milliseconds are enough for a time.
fn seconds(t: Duration) -> f64 {
    (t.as_secs_f64() * 1000.0).round() / 1000.0
}

/// Run `f` as `command`, with a first and a last event around it when
/// `args` asks for events.
pub fn run(
    command: &str,
    args: ProgressArgs,
    f: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    EVENTS.store(args.format == Format::Json, Ordering::Relaxed);
    let started = Instant::now();
    emit(&Event::Run {
        version: VERSION,
        command,
    });
    let result = f();
    let stopped = |e: &anyhow::Error| {
        e.chain()
            .any(|e| matches!(e.downcast_ref(), Some(PipesError::Stopped)))
    };
    emit(&Event::End {
        outcome: match &result {
            Ok(()) => "succeeded",
            Err(e) if stopped(e) => "stopped",
            Err(_) => "failed",
        },
        exit_code: result.as_ref().map_or_else(crate::error::exit_code, |_| 0),
        seconds: seconds(started.elapsed()),
        error: result.as_ref().err().map(crate::error::message),
    });
    result
}

/// The steps the run is going to take, in order.
pub fn steps(steps: &[&str]) {
    emit(&Event::Steps { steps });
}

pub fn step_started(step: &str) {
    emit(&Event::Step {
        step,
        state: "started",
        seconds: None,
    });
}

pub fn step_finished(step: &str, secs: f64) {
    emit(&Event::Step {
        step,
        state: "finished",
        seconds: Some(seconds(Duration::from_secs_f64(secs))),
    });
}

/// A planned step turned out to have nothing to do.
pub fn step_skipped(step: &str) {
    emit(&Event::Step {
        step,
        state: "skipped",
        seconds: None,
    });
}

/// Something the server said about a task that cannot be counted.
pub fn message(task: Task, text: &str) {
    emit(&Event::Message { task, text });
}

/// A file or table is written, with `count` resources or rows.
pub fn output(kind: Kind, name: &str, path: &Path, count: usize) {
    if events() {
        emit(&Event::Output {
            kind,
            name,
            path: path.display().to_string(),
            count: count as u64,
        });
    }
}

/// How much of one item, such as the resources of one type, is done,
/// counted from any thread. The last count is written when it is dropped.
pub struct Progress {
    task: Task,
    item: Option<String>,
    /// Whether text lines are printed too.
    text: bool,
    /// Whether a total can be known.
    countable: bool,
    count: Mutex<Count>,
}

struct Count {
    done: u64,
    total: Option<u64>,
    /// How far into the input's bytes, when its count is not known.
    bytes: Option<(u64, u64)>,
    /// When the last text line was printed, or the work started.
    last_text: Instant,
    last_event: Instant,
    /// Whether the last event had the count as it is now.
    told: bool,
}

impl Progress {
    /// A download of `resource_type`. `total` is the server's count of it,
    /// when it is known.
    pub fn new(resource_type: &str, total: Option<u64>) -> Self {
        let mut p = Self::events_only(Task::Download, Some(resource_type), total);
        p.text = true;
        p
    }

    /// A download in several parts, whose own counts say nothing of the
    /// whole: `expect` changes nothing.
    pub fn without_total(resource_type: &str) -> Self {
        let mut p = Self::new(resource_type, None);
        p.countable = false;
        p
    }

    /// Progress that prints no text lines.
    pub fn events_only(task: Task, item: Option<&str>, total: Option<u64>) -> Self {
        let now = Instant::now();
        let p = Self {
            task,
            item: item.map(str::to_string),
            text: false,
            countable: true,
            count: Mutex::new(Count {
                done: 0,
                total,
                bytes: None,
                last_text: now,
                last_event: now,
                told: true,
            }),
        };
        p.tell(&mut p.lock(), now);
        p
    }

    fn lock(&self) -> MutexGuard<'_, Count> {
        self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The count to expect, once it is known. The first one given is kept.
    pub fn expect(&self, total: Option<u64>) {
        let mut count = self.lock();
        if self.countable && count.total.is_none() && total.is_some() {
            count.total = total;
            count.told = false;
        }
    }

    /// `n` more arrived; prints a line when one is due.
    pub fn add(&self, n: usize) {
        if let Some(line) = self.add_at(n, None, Instant::now()) {
            println!("{line}");
        }
    }

    /// `n` more were read, the input now read up to byte `at` of `size`.
    pub fn read_to(&self, n: usize, at: u64, size: u64) {
        if let Some(line) = self.add_at(n, Some((at, size)), Instant::now()) {
            println!("{line}");
        }
    }

    /// `n` of the resources counted are being downloaded again.
    pub fn take_back(&self, n: usize) {
        let mut count = self.lock();
        count.done = count.done.saturating_sub(n as u64);
        count.told = false;
    }

    fn add_at(&self, n: usize, bytes: Option<(u64, u64)>, now: Instant) -> Option<String> {
        let mut count = self.lock();
        count.done += n as u64;
        count.told = false;
        if bytes.is_some() {
            count.bytes = bytes;
        }
        if now.saturating_duration_since(count.last_event) >= EVENT_EVERY {
            self.tell(&mut count, now);
        }
        if !self.text || now.saturating_duration_since(count.last_text) < TEXT_EVERY {
            return None;
        }
        count.last_text = now;
        let t = self.item.as_deref().unwrap_or_default();
        let done = count.done;
        Some(match count.total {
            Some(total) => format!("{t}: {done} of {total} resources so far"),
            None => format!("{t}: {done} resources so far"),
        })
    }

    /// Write the event for `count`. The lock is held, so the events of one
    /// item come in order.
    fn tell(&self, count: &mut Count, now: Instant) {
        count.last_event = now;
        count.told = true;
        emit(&Event::Progress {
            task: self.task,
            item: self.item.as_deref(),
            done: count.done,
            total: count.total,
            fraction: count.fraction(),
        });
    }
}

impl Count {
    /// The share done, from 0 to 1. A server's count can be too low, so it
    /// is never above 1.
    fn fraction(&self) -> Option<f64> {
        let (done, of) = match (self.total, self.bytes) {
            (Some(total), _) => (self.done, total),
            (None, Some(bytes)) => bytes,
            (None, None) => return None,
        };
        let f = if of == 0 {
            1.0
        } else {
            done as f64 / of as f64
        };
        Some((f.min(1.0) * 10_000.0).round() / 10_000.0)
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        let mut count = self.lock();
        if !count.told {
            self.tell(&mut count, Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_due_only_every_few_seconds_and_counts_everything() {
        let p = Progress::new("Observation", Some(9000));
        let start = p.lock().last_text;
        let after = |secs| start + Duration::from_secs(secs);
        assert_eq!(p.add_at(1000, None, after(1)), None);
        assert_eq!(p.add_at(1000, None, after(4)), None);
        assert_eq!(
            p.add_at(1000, None, after(5)).as_deref(),
            Some("Observation: 3000 of 9000 resources so far")
        );
        assert_eq!(p.add_at(1000, None, after(9)), None);
        p.take_back(500);
        assert_eq!(
            p.add_at(0, None, after(10)).as_deref(),
            Some("Observation: 3500 of 9000 resources so far")
        );
    }

    #[test]
    fn without_a_total_the_line_has_the_count_alone() {
        let p = Progress::new("Patient", None);
        let start = p.lock().last_text;
        assert_eq!(
            p.add_at(7, None, start + TEXT_EVERY).as_deref(),
            Some("Patient: 7 resources so far")
        );
        p.expect(Some(10));
        p.expect(Some(99));
        assert_eq!(
            p.add_at(1, None, start + 2 * TEXT_EVERY).as_deref(),
            Some("Patient: 8 of 10 resources so far")
        );
    }

    #[test]
    fn the_fraction_is_of_the_count_or_else_of_the_bytes() {
        let p = Progress::events_only(Task::Views, None, None);
        assert_eq!(p.lock().fraction(), None);
        assert_eq!(p.add_at(5, Some((1, 3)), Instant::now()), None);
        assert_eq!(p.lock().fraction(), Some(0.3333));
        p.expect(Some(4));
        // The server counted 4 and gave 5.
        assert_eq!(p.lock().fraction(), Some(1.0));
        let none = Progress::events_only(Task::Download, None, Some(0));
        assert_eq!(none.lock().fraction(), Some(1.0));
    }

    #[test]
    fn an_event_starts_with_its_name() {
        let line = serde_json::to_string(&Event::Progress {
            task: Task::Download,
            item: Some("Patient"),
            done: 5,
            total: Some(10),
            fraction: Some(0.5),
        })
        .unwrap();
        assert_eq!(
            line,
            r#"{"event":"progress","task":"download","item":"Patient","done":5,"total":10,"fraction":0.5}"#
        );
    }
}
