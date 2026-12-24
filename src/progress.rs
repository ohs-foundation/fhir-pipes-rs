//! Progress lines for a long download, at most one every few seconds, so a
//! type that takes minutes does not look stuck and a quick one prints nothing
//! more than its summary.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The time between two lines, and before the first.
const EVERY: Duration = Duration::from_secs(5);

/// How many resources of one type have arrived, counted from any thread.
pub struct Progress {
    resource_type: String,
    total: Option<u64>,
    done: AtomicU64,
    /// When the last line was printed, or the download started.
    last: Mutex<Instant>,
}

impl Progress {
    /// `total` is the server's count of the type, when it is known.
    pub fn new(resource_type: &str, total: Option<u64>) -> Self {
        Self {
            resource_type: resource_type.to_string(),
            total,
            done: AtomicU64::new(0),
            last: Mutex::new(Instant::now()),
        }
    }

    /// `n` more resources arrived; prints a line when one is due.
    pub fn add(&self, n: usize) {
        if let Some(line) = self.add_at(n, Instant::now()) {
            println!("{line}");
        }
    }

    /// `n` of the resources counted are being downloaded again.
    pub fn take_back(&self, n: usize) {
        self.done.fetch_sub(n as u64, Ordering::Relaxed);
    }

    fn add_at(&self, n: usize, now: Instant) -> Option<String> {
        let done = self.done.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if now.saturating_duration_since(*last) < EVERY {
            return None;
        }
        *last = now;
        let t = &self.resource_type;
        Some(match self.total {
            Some(total) => format!("{t}: {done} of {total} resources so far"),
            None => format!("{t}: {done} resources so far"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_due_only_every_few_seconds_and_counts_everything() {
        let p = Progress::new("Observation", Some(9000));
        let start = *p.last.lock().unwrap();
        assert_eq!(p.add_at(1000, start + Duration::from_secs(1)), None);
        assert_eq!(p.add_at(1000, start + Duration::from_secs(4)), None);
        assert_eq!(
            p.add_at(1000, start + Duration::from_secs(5)).as_deref(),
            Some("Observation: 3000 of 9000 resources so far")
        );
        assert_eq!(p.add_at(1000, start + Duration::from_secs(9)), None);
        p.take_back(500);
        assert_eq!(
            p.add_at(0, start + Duration::from_secs(10)).as_deref(),
            Some("Observation: 3500 of 9000 resources so far")
        );
    }

    #[test]
    fn without_a_total_the_line_has_the_count_alone() {
        let p = Progress::new("Patient", None);
        let start = *p.last.lock().unwrap();
        assert_eq!(
            p.add_at(7, start + EVERY).as_deref(),
            Some("Patient: 7 resources so far")
        );
    }
}
