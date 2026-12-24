// ABOUTME: Saved export jobs and the history of what was run, and the settings files they are kept in.
// ABOUTME: Also the exports there are, from both. A job names its server by id; neither file holds a secret or a resource.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::export::Filter;
use crate::process::Outcome;
use crate::sample;
use crate::settings;
use crate::views::file_name;

/// The most runs that are kept; the oldest are dropped.
const RUNS_KEPT: usize = 200;

/// An export with a name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    /// The id of a saved server, which may since have been removed.
    pub server: String,
    pub types: Vec<String>,
    pub out: PathBuf,
    pub incremental: bool,
    /// It can have the ids of patients.
    #[serde(default, skip_serializing_if = "Filter::is_all")]
    pub filter: Filter,
    /// It uses a Bulk Data `$export`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bulk: bool,
}

/// The saved jobs, in the order they were added, and their file.
#[derive(Debug, Clone)]
pub struct Jobs {
    path: PathBuf,
    pub jobs: Vec<Job>,
}

#[derive(Default, Serialize, Deserialize)]
struct JobsFile {
    jobs: Vec<Job>,
}

impl Jobs {
    /// Reads `jobs.json` in `dir`; without one there are no jobs yet.
    pub fn read(dir: &Path) -> Result<Jobs, String> {
        let path = dir.join("jobs.json");
        let JobsFile { jobs } = settings::read(&path)?;
        Ok(Jobs { path, jobs })
    }

    pub fn get(&self, id: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    /// The job with this name. Names differ by more than their case.
    pub fn named(&self, name: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| j.name.eq_ignore_ascii_case(name))
    }

    /// Adds `job`, or puts it in place of the one with its id. When the file
    /// cannot be written nothing changes.
    pub fn save(&mut self, job: Job) -> Result<(), String> {
        self.change(|jobs| {
            let id = job.id.clone();
            settings::put(jobs, job, |saved| saved.id == id);
            Ok(())
        })
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.change(|jobs| {
            jobs.retain(|saved| saved.id != id);
            Ok(())
        })
    }

    /// Changes the list as the file has it now, which others may have changed.
    fn change(
        &mut self,
        change: impl FnOnce(&mut Vec<Job>) -> Result<(), String>,
    ) -> Result<(), String> {
        let file = settings::update(&self.path, |file: &mut JobsFile| change(&mut file.jobs))?;
        self.jobs = file.jobs;
        Ok(())
    }
}

/// An export that was run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The saved job it was, if it was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// The job's name at the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The server's name at the time.
    pub server: String,
    pub types: Vec<String>,
    pub out: PathBuf,
    /// Which resources it was of, if not all; it does not name patients.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub filter: String,
    pub started: Timestamp,
    pub seconds: u64,
    pub outcome: Outcome,
    /// How many resources the files had afterwards, of the types it finished.
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
}

impl Record {
    /// How it ended, such as `Finished in 12 s`.
    pub fn ending(&self) -> String {
        let took = duration(self.seconds);
        match &self.outcome {
            Outcome::Succeeded => format!("Finished in {took}"),
            Outcome::Stopped => format!("Stopped after {took}"),
            Outcome::Failed(why) => format!("Failed after {took}: {why}"),
        }
    }

    /// Such as `Encounter 1,204, Patient 881`; empty when no type finished.
    pub fn counted(&self) -> String {
        let counts: Vec<String> = self
            .counts
            .iter()
            .map(|(name, count)| format!("{name} {}", thousands(*count)))
            .collect();
        counts.join(", ")
    }
}

/// The exports that were run, newest first, and their file.
#[derive(Debug, Clone)]
pub struct History {
    path: PathBuf,
    pub runs: Vec<Record>,
}

#[derive(Default, Serialize, Deserialize)]
struct HistoryFile {
    runs: Vec<Record>,
}

impl History {
    /// Reads `history.json` in `dir`; without one nothing was run yet.
    pub fn read(dir: &Path) -> Result<History, String> {
        let path = dir.join("history.json");
        let HistoryFile { runs } = settings::read(&path)?;
        Ok(History { path, runs })
    }

    pub fn add(&mut self, run: Record) -> Result<(), String> {
        let file = settings::update(&self.path, |file: &mut HistoryFile| {
            file.runs.insert(0, run);
            file.runs.truncate(RUNS_KEPT);
            Ok(())
        })?;
        self.runs = file.runs;
        Ok(())
    }

    /// Gives the run that began at `started` to `job`, which was saved from it
    /// afterwards. A run of another job stays that one's.
    pub fn claim(&mut self, started: Timestamp, job: &Job) -> Result<(), String> {
        let file = settings::update(&self.path, |file: &mut HistoryFile| {
            let mut runs = file.runs.iter_mut();
            if let Some(run) = runs.find(|r| r.started == started && r.job.is_none()) {
                (run.job, run.name) = (Some(job.id.clone()), Some(job.name.clone()));
            }
            Ok(())
        })?;
        self.runs = file.runs;
        Ok(())
    }

    /// The newest run of a job.
    pub fn last(&self, job: &str) -> Option<&Record> {
        self.runs.iter().find(|r| r.job.as_deref() == Some(job))
    }
}

/// Such as `24 Dec 2026, 14:05`, in this computer's time zone.
pub fn local_time(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%-d %b %Y, %H:%M")
        .to_string()
}

pub fn duration(seconds: u64) -> String {
    match seconds {
        0 => "less than a second".into(),
        1..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

/// As `duration`, with smaller units for a short time.
pub fn precise_duration(took: Duration) -> String {
    if took < Duration::from_secs(1) {
        format!("{} ms", took.as_millis())
    } else if took < Duration::from_secs(10) {
        format!("{:.1} s", took.as_secs_f64())
    } else {
        duration(took.as_secs())
    }
}

/// `1234567` as `1,234,567`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Such as `1 row` or `2,000 rows`.
pub fn counted(n: u64, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {what}{s}", thousands(n))
}

/// The folders of the exports that were run and of the saved jobs, newest
/// first, and of the sample data, with a name for each.
pub fn exports(settings: &Path) -> Vec<(String, PathBuf)> {
    let runs = History::read(settings).map(|h| h.runs).unwrap_or_default();
    let jobs = Jobs::read(settings).map(|j| j.jobs).unwrap_or_default();
    let all = runs
        .into_iter()
        .map(|run| (run.name.unwrap_or(run.server), run.out))
        .chain(jobs.into_iter().map(|job| (job.name, job.out)));
    let mut exports: Vec<(String, PathBuf)> = Vec::new();
    for (name, folder) in all {
        if exports.iter().all(|(_, other)| *other != folder) && folder.is_dir() {
            exports.push((format!("{name}, {}", file_name(&folder)), folder));
        }
    }
    if sample::is_there(settings) {
        exports.push((sample::NAME.to_string(), sample::folder(settings)));
    }
    exports
}

/// The export to begin with: the newest that finished and has resources of
/// this type, else one that did not finish, else the newest.
pub fn export_to_try(settings: &Path, resource: Option<&str>) -> Option<PathBuf> {
    let runs = History::read(settings).map(|h| h.runs).unwrap_or_default();
    let finished = |folder: &PathBuf| {
        let last = runs.iter().find(|run| run.out == *folder);
        last.is_none_or(|run| run.outcome == Outcome::Succeeded)
    };
    let has_type =
        |folder: &PathBuf| resource.is_none_or(|r| folder.join(format!("{r}.ndjson")).is_file());
    let folders: Vec<PathBuf> = exports(settings).into_iter().map(|(_, f)| f).collect();
    let rank = |folder: &&PathBuf| (!has_type(folder), !finished(folder));
    // The first of the best, as `min_by_key` gives.
    folders.iter().min_by_key(rank).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str, name: &str) -> Job {
        Job {
            id: id.into(),
            name: name.into(),
            server: "s1".into(),
            types: vec!["Patient".into()],
            out: "/data/raw".into(),
            incremental: true,
            filter: Filter::default(),
            bulk: false,
        }
    }

    fn run(job: &str, seconds: u64) -> Record {
        Record {
            job: Some(job.into()),
            name: Some("Nightly".into()),
            server: "Clinic".into(),
            types: vec!["Patient".into()],
            out: "/data/raw".into(),
            filter: String::new(),
            started: "2026-12-24T10:00:00Z".parse().unwrap(),
            seconds,
            outcome: Outcome::Succeeded,
            counts: BTreeMap::from([("Patient".into(), 1881)]),
        }
    }

    #[test]
    fn jobs_are_added_replaced_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mut jobs = Jobs::read(dir.path()).unwrap();
        jobs.save(job("1", "Nightly")).unwrap();
        jobs.save(job("2", "Weekly")).unwrap();
        jobs.save(Job {
            incremental: false,
            ..job("1", "Nightly")
        })
        .unwrap();
        let mut jobs = Jobs::read(dir.path()).unwrap();
        assert_eq!(jobs.jobs.len(), 2);
        assert!(!jobs.named("NIGHTLY").unwrap().incremental);
        jobs.remove("1").unwrap();
        let jobs = Jobs::read(dir.path()).unwrap();
        assert!(jobs.get("1").is_none() && jobs.get("2").is_some());
    }

    #[test]
    fn a_filter_is_kept_and_a_job_from_before_filters_is_read() {
        let old = r#"{"id": "1", "name": "Nightly", "server": "s1", "types": ["Patient"],
            "out": "/data/raw", "incremental": true}"#;
        let old: Job = serde_json::from_str(old).unwrap();
        assert_eq!(old, job("1", "Nightly"));
        assert!(!serde_json::to_string(&old).unwrap().contains("filter"));
        let filtered = Job {
            incremental: false,
            filter: Filter::from_fields("2026-01-01", "", "p1", "").unwrap(),
            ..old
        };
        let text = serde_json::to_string(&filtered).unwrap();
        assert_eq!(serde_json::from_str::<Job>(&text).unwrap(), filtered);
    }

    #[test]
    fn a_job_that_could_not_be_written_is_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        let mut jobs = Jobs::read(dir.path()).unwrap();
        // A folder where the file would go.
        std::fs::create_dir(dir.path().join("jobs.json")).unwrap();
        assert!(jobs.save(job("1", "Nightly")).is_err());
        assert!(jobs.jobs.is_empty());
    }

    #[test]
    fn the_history_is_newest_first_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut history = History::read(dir.path()).unwrap();
        history.add(run("a", 1)).unwrap();
        history.add(run("b", 2)).unwrap();
        history.add(run("a", 75)).unwrap();
        let mut history = History::read(dir.path()).unwrap();
        assert_eq!(history.runs.len(), 3);
        let last = history.last("a").unwrap();
        assert_eq!(last.ending(), "Finished in 1 min 15 s");
        assert_eq!(last.counted(), "Patient 1,881");
        for i in 0..RUNS_KEPT as u64 {
            history.add(run("c", i)).unwrap();
        }
        assert_eq!(history.runs.len(), RUNS_KEPT);
        assert!(history.last("a").is_none());
    }

    #[test]
    fn numbers_are_written_for_people() {
        assert_eq!(precise_duration(Duration::from_millis(42)), "42 ms");
        assert_eq!(precise_duration(Duration::from_millis(1420)), "1.4 s");
        assert_eq!(precise_duration(Duration::from_secs(75)), "1 min 15 s");
        assert_eq!(
            [0, 999, 1000, 1234567].map(thousands),
            ["0", "999", "1,000", "1,234,567"]
        );
        assert_eq!(
            [59, 60, 3725].map(duration),
            ["59 s", "1 min 0 s", "1 h 2 min"]
        );
    }

    #[test]
    fn an_export_that_finished_and_has_the_type_is_tried_first() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path();
        assert_eq!(export_to_try(settings, None), None);
        // Oldest first.
        let runs = [
            ("old", "Patient", Outcome::Succeeded),
            ("good", "Encounter", Outcome::Succeeded),
            ("failed", "Observation", Outcome::Failed("HTTP 500".into())),
        ];
        let mut history = History::read(settings).unwrap();
        for (name, resource, outcome) in runs {
            let out = settings.join(name);
            std::fs::create_dir(&out).unwrap();
            std::fs::write(out.join(format!("{resource}.ndjson")), "").unwrap();
            history
                .add(Record {
                    job: None,
                    name: None,
                    server: "Clinic".into(),
                    types: vec![resource.into()],
                    filter: String::new(),
                    out,
                    started: jiff::Timestamp::now(),
                    seconds: 1,
                    outcome,
                    counts: Default::default(),
                })
                .unwrap();
        }
        let tried = |resource| {
            let folder = export_to_try(settings, resource).unwrap();
            file_name(&folder)
        };
        assert_eq!(tried(None), "good");
        assert_eq!(tried(Some("Patient")), "old");
        assert_eq!(tried(Some("Observation")), "failed");
        assert_eq!(tried(Some("Procedure")), "good");
    }
}
