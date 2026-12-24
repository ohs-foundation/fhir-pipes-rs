// ABOUTME: How far a running fhir-pipes is: it reads the events of `--progress json` and draws them as bars.
// ABOUTME: Every page that shows a run uses this; docs/progress.md describes the events.

use std::collections::BTreeMap;
use std::ffi::OsString;

use gpui_kit::component::progress::Progress as Bar;
use gpui_kit::component::{Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, SharedString, div, px};
use serde::Deserialize;

use crate::jobs::thousands;
use crate::ui::muted;

/// The options that make a command write events.
pub fn args() -> [OsString; 2] {
    ["--progress".into(), "json".into()]
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Line {
    Steps {
        steps: Vec<String>,
    },
    Step {
        step: String,
        state: StepState,
    },
    Progress {
        task: String,
        item: Option<String>,
        done: u64,
        total: Option<u64>,
        fraction: Option<f32>,
    },
    Message {
        text: String,
    },
    Output {
        kind: String,
        name: String,
        count: u64,
    },
    /// The first and the last, and any that are newer than this app.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StepState {
    #[serde(skip)]
    Waiting,
    Started,
    Finished,
    Skipped,
}

/// A count that is going up, such as the Patients downloaded.
#[derive(Debug)]
struct Count {
    task: String,
    item: Option<String>,
    done: u64,
    total: Option<u64>,
    fraction: Option<f32>,
}

impl Count {
    fn title(&self) -> String {
        match (self.task.as_str(), &self.item) {
            ("download", Some(item)) => item.clone(),
            ("views", Some(item)) => format!("Tables from {item}"),
            ("views", None) => "Tables".into(),
            ("boundaries", _) => "Boundary files".into(),
            (task, Some(item)) => format!("{task}: {item}"),
            (task, None) => task.to_string(),
        }
    }

    /// Such as `1,000 of 2,500`. A server's total can be too low; it is then
    /// left out.
    fn so_far(&self) -> String {
        let done = thousands(self.done);
        match self.total {
            Some(total) if total >= self.done => format!("{done} of {}", thousands(total)),
            None if self.done == 0 => "Starting…".into(),
            _ => done,
        }
    }
}

/// How far a run is, from the events it has written.
#[derive(Default)]
pub struct Progress {
    steps: Vec<(String, StepState)>,
    /// The counts that are not complete, in the order they started.
    counts: Vec<Count>,
    /// The resource types that are downloaded, with how many of each.
    downloaded: Vec<(String, u64)>,
    /// How many tables were written.
    tables: usize,
    message: Option<SharedString>,
    stopping: bool,
}

impl Progress {
    /// The run was asked to stop. Its counts go back to 0 as it gives up its
    /// downloads, so nothing more is shown.
    pub fn stop(&mut self) {
        self.stopping = true;
    }

    /// Takes in a line of standard error if it is an event. Any other line
    /// is text to show, and gives `false`.
    pub fn take(&mut self, line: &str) -> bool {
        if !line.starts_with(r#"{"event":"#) {
            return false;
        }
        let Ok(line) = serde_json::from_str(line) else {
            return false;
        };
        match line {
            Line::Steps { steps } => {
                self.steps = steps.into_iter().map(|s| (s, StepState::Waiting)).collect();
            }
            Line::Step { step, state } => {
                match self.steps.iter_mut().find(|(name, _)| *name == step) {
                    Some((_, known)) => *known = state,
                    None => self.steps.push((step, state)),
                }
            }
            Line::Progress {
                task,
                item,
                done,
                total,
                fraction,
            } => {
                self.message = None;
                let count = Count {
                    task,
                    item,
                    done,
                    total,
                    fraction,
                };
                let same = |c: &&mut Count| c.task == count.task && c.item == count.item;
                // The tables of a type have no event of their own that says
                // they are made.
                let complete = count.task != "download" && fraction == Some(1.0);
                match self.counts.iter_mut().find(same) {
                    Some(known) => *known = count,
                    None => self.counts.push(count),
                }
                if complete {
                    self.counts
                        .retain(|c| c.task == "download" || c.fraction != Some(1.0));
                }
            }
            Line::Message { text } => self.message = Some(text.into()),
            Line::Output { kind, name, count } if kind == "resources" => {
                self.counts
                    .retain(|c| c.task != "download" || c.item.as_ref() != Some(&name));
                self.downloaded.retain(|(known, _)| *known != name);
                self.downloaded.push((name, count));
            }
            Line::Output { kind, .. } if kind == "table" => self.tables += 1,
            Line::Output { .. } | Line::Other => {}
        }
        true
    }

    /// Such as `Step 2 of 4: catalog`.
    fn step(&self) -> Option<String> {
        let started = |(_, state): &&(String, StepState)| *state == StepState::Started;
        let first = self.steps.iter().position(|s| started(&s))?;
        let names: Vec<&str> = self
            .steps
            .iter()
            .filter(started)
            .map(|(name, _)| name.as_str())
            .collect();
        Some(format!(
            "Step {} of {}: {}",
            first + 1,
            self.steps.len(),
            names.join(", ")
        ))
    }

    /// How many resources of each type were written.
    pub fn counts(&self) -> BTreeMap<String, u64> {
        self.downloaded.iter().cloned().collect()
    }

    fn downloaded(&self) -> Option<String> {
        let each: Vec<String> = self
            .downloaded
            .iter()
            .map(|(name, count)| format!("{name} {}", thousands(*count)))
            .collect();
        (!each.is_empty()).then(|| format!("Downloaded: {}", each.join(", ")))
    }

    /// A bar for each count, under the step it is at, or nothing before the
    /// first event. `id` tells one page's bars from another's.
    pub fn bars(&self, id: &'static str, cx: &App) -> Option<Div> {
        let step = self.step();
        let downloaded = self.downloaded();
        let empty = step.is_none()
            && downloaded.is_none()
            && self.counts.is_empty()
            && self.message.is_none();
        if empty || self.stopping {
            return None;
        }
        let bars = self.counts.iter().map(|count| {
            let title = count.title();
            let bar = Bar::new(SharedString::from(format!("{id}-{title}")))
                .small()
                .accessibility_label(title.clone())
                .loading(count.fraction.is_none())
                .value(count.fraction.unwrap_or_default() * 100.);
            div()
                .h_flex()
                .gap(px(12.))
                .child(div().flex_none().w(px(180.)).truncate().child(title))
                .child(div().flex_1().min_w_0().child(bar))
                .child(
                    muted(count.so_far(), cx)
                        .flex_none()
                        .w(px(150.))
                        .text_right(),
                )
        });
        // A step that counts nothing still shows that it is going on.
        let going_on = (step.is_some() && self.counts.is_empty()).then(|| {
            let made = match self.tables {
                0 => String::new(),
                1 => "1 table".into(),
                n => format!("{n} tables"),
            };
            div()
                .h_flex()
                .gap(px(12.))
                .child(
                    div().flex_1().min_w_0().child(
                        Bar::new(SharedString::from(format!("{id}-step")))
                            .small()
                            .accessibility_label("Working")
                            .loading(true),
                    ),
                )
                .child(muted(made, cx).flex_none().w(px(150.)).text_right())
        });
        Some(
            div()
                .v_flex()
                .flex_none()
                .gap(px(8.))
                .children(step.map(|step| muted(step, cx)))
                .children(going_on)
                .children(self.message.clone().map(|text| muted(text, cx)))
                .children(bars)
                .children(downloaded.map(|text| muted(text, cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(lines: &[&str]) -> Progress {
        let mut progress = Progress::default();
        for line in lines {
            assert!(progress.take(line), "{line}");
        }
        progress
    }

    #[test]
    fn a_download_counts_up_and_is_then_listed_as_done() {
        let mut p = after(&[
            r#"{"event":"run","version":1,"command":"export"}"#,
            r#"{"event":"progress","task":"download","item":"Patient","done":0}"#,
            r#"{"event":"progress","task":"download","item":"Task","done":5}"#,
            r#"{"event":"progress","task":"download","item":"Patient","done":1000,"total":2500,"fraction":0.4}"#,
        ]);
        let shown: Vec<_> = p.counts.iter().map(|c| (c.title(), c.so_far())).collect();
        assert_eq!(
            shown,
            [
                ("Patient".to_string(), "1,000 of 2,500".to_string()),
                ("Task".to_string(), "5".to_string())
            ]
        );
        assert!(p.take(
            r#"{"event":"output","kind":"resources","name":"Patient","path":"raw/Patient.ndjson","count":2500}"#
        ));
        assert_eq!(p.counts.len(), 1);
        assert_eq!(p.downloaded().unwrap(), "Downloaded: Patient 2,500");
    }

    #[test]
    fn a_total_that_was_passed_is_left_out() {
        let p = after(&[
            r#"{"event":"progress","task":"download","item":"Patient","done":12,"total":10,"fraction":1.0}"#,
        ]);
        assert_eq!(p.counts[0].so_far(), "12");
    }

    #[test]
    fn the_steps_of_a_refresh_are_counted() {
        let p = after(&[
            r#"{"event":"steps","steps":["views","manifest","catalog"]}"#,
            r#"{"event":"step","step":"views","state":"finished","seconds":1.5}"#,
            r#"{"event":"step","step":"manifest","state":"started"}"#,
            r#"{"event":"progress","task":"views","item":"Patient","done":10,"fraction":1.0}"#,
            r#"{"event":"output","kind":"table","name":"patients","path":"parquet/patients","count":10}"#,
        ]);
        assert_eq!(p.step().unwrap(), "Step 2 of 3: manifest");
        assert!(p.counts.is_empty() && p.downloaded.is_empty());
        assert_eq!(p.tables, 1);
    }

    #[test]
    fn other_lines_are_text_and_newer_events_are_ignored() {
        let mut p = Progress::default();
        assert!(!p.take("Patient: 2 resources, 1 pages -> out/Patient.ndjson"));
        assert!(!p.take(r#"{"resourceType":"OperationOutcome"}"#));
        assert!(p.take(r#"{"event":"later","of":"a newer version"}"#));
    }
}
