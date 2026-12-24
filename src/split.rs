//! `split`: FHIR files as one NDJSON file per resource type, as `export`
//! writes them, so that whatever reads an export can read them.
//!
//! `OUT/.split-state.json` names the files an earlier split wrote. A split
//! replaces and removes only those: a folder with NDJSON from elsewhere, which
//! could be the only copy, is refused.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::cli::SplitArgs;
use crate::error::usage;
use crate::snapshot::instant::format_utc;
use crate::warehouse::files;

const STATE_FILE: &str = ".split-state.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct SplitState {
    /// A split began and has not ended: every NDJSON file is a split's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    in_progress: bool,
    #[serde(default)]
    types: BTreeMap<String, TypeState>,
}

/// The same members as in `.export-state.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TypeState {
    count: usize,
    completed_at: String,
    fhir_pipes_version: String,
}

pub fn run_split(args: &SplitArgs) -> Result<()> {
    let out = &args.out;
    let earlier = read_owned(out)?;
    let inputs = inputs(&args.input, out)?;
    std::fs::create_dir_all(out)
        .with_context(|| format!("--out {}", out.display()))
        .map_err(usage)?;
    // Stopped by a signal, the temporary files, which can be patient data,
    // are removed.
    crate::stop::install();
    write(
        out,
        &SplitState {
            in_progress: true,
            ..SplitState::default()
        },
    )?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let counts =
        files::split_into(&inputs, out, threads, false).inspect_err(|_| restore(out, &earlier))?;
    let completed_at = format_utc(std::time::SystemTime::now());
    let types = counts.into_iter().map(|(rtype, count)| {
        let state = TypeState {
            count,
            completed_at: completed_at.clone(),
            fhir_pipes_version: env!("CARGO_PKG_VERSION").to_string(),
        };
        (rtype, state)
    });
    let state = SplitState {
        in_progress: false,
        types: types.collect(),
    };
    write(out, &state)
}

/// After a split that failed: back to the `earlier` state, so that a file put
/// here later is not taken for a split's. If the split got as far as putting
/// a file of another type in place, the state stays in progress.
fn restore(out: &Path, earlier: &SplitState) {
    let known = |t: &String| earlier.in_progress || earlier.types.contains_key(t);
    if !files::raw_types(out).is_ok_and(|types| types.iter().all(known)) {
        return;
    }
    // The split's own error is the one to report.
    let _ = if earlier.in_progress || !earlier.types.is_empty() {
        write(out, earlier)
    } else {
        std::fs::remove_file(out.join(STATE_FILE)).map_err(Into::into)
    };
}

fn write(out: &Path, state: &SplitState) -> Result<()> {
    let text = serde_json::to_string_pretty(state)? + "\n";
    Ok(crate::fs::atomic_write(&out.join(STATE_FILE), text)?)
}

/// The state in `out`, or an error if a split there would replace or remove
/// a file that no split wrote.
fn read_owned(out: &Path) -> Result<SplitState> {
    if !out.exists() {
        return Ok(SplitState::default());
    }
    if out.join(crate::export::STATE_FILE).exists() {
        return Err(usage(anyhow!(
            "--out {}: this folder has an export in it; choose another",
            out.display()
        )));
    }
    let path = out.join(STATE_FILE);
    let state: SplitState = match crate::fs::read_state(&path) {
        Ok(state) => state.unwrap_or_default(),
        Err(crate::fs::StateError::Invalid(e)) => bail!("{}: {e}", path.display()),
        Err(crate::fs::StateError::Unreadable(e) | crate::fs::StateError::Io(e)) => {
            bail!("{}: {e}", path.display())
        }
    };
    let foreign = files::raw_types(out)?
        .into_iter()
        .find(|t| !state.in_progress && !state.types.contains_key(t));
    match foreign {
        Some(t) => Err(usage(anyhow!(
            "--out {}: {t}.ndjson there was not written by split; choose another folder",
            out.display()
        ))),
        None => Ok(state),
    }
}

/// The files `paths` name, without those in `out`: an output folder inside
/// the input folder is not read again by the next split.
fn inputs(paths: &[PathBuf], out: &Path) -> Result<Vec<PathBuf>> {
    let mut found = files::expand(paths)?;
    if let Ok(out) = out.canonicalize() {
        found.retain(|f| f.canonicalize().map_or(true, |f| !f.starts_with(&out)));
    }
    Ok(found)
}
