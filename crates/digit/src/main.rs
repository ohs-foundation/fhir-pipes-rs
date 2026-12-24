//! fhir-pipes-digit: read the campaigns, projects, products, boundaries and
//! facilities of a DIGIT server into records for `fhir-pipes import run`,
//! with the package examples/import/icr-digit. fhir-pipes runs it as
//! `fhir-pipes digit` (see docs/digit.md). Nothing is written to DIGIT.

mod api;
mod extract;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use api::{Conn, Digit};
use extract::What;

// The same allocator as fhir-pipes (see its src/main.rs).
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser, Debug)]
#[command(
    name = "fhir-pipes-digit",
    version,
    about = "Read a DIGIT server: `extract` writes its campaigns, projects, products, boundaries and facilities as records for `fhir-pipes import run`. Also runs as `fhir-pipes digit`"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Sign in, and read nothing: whether the address, the tenant and the account are right
    Check(Conn),
    /// Write one NDJSON file of records for each type to a folder
    Extract(ExtractArgs),
}

#[derive(clap::Args, Debug)]
struct ExtractArgs {
    #[command(flatten)]
    conn: Conn,
    /// Read only this; repeatable. An account may be allowed to read only a part: run once for each account, with the same --out. Without it, everything is read
    #[arg(long = "only", value_enum)]
    only: Vec<What>,
    /// The folder for the files. A file of the same name is replaced once the new one is complete
    #[arg(long)]
    out: PathBuf,
}

/// Exits 0 on success, and as fhir-pipes does on an error: 2 for one the
/// user can fix before running again, 1 for a failure while running.
fn main() {
    if let Err(err) = run(&Cli::parse().command) {
        eprintln!("fhir-pipes-digit: {}", fhir_pipes::error::message(&err));
        std::process::exit(fhir_pipes::error::exit_code(&err));
    }
}

fn run(command: &Command) -> anyhow::Result<()> {
    match command {
        Command::Check(conn) => {
            Digit::connect(conn)?;
            println!("Signed in to {} as {}", conn.url, conn.user);
        }
        Command::Extract(args) => {
            let digit = Digit::connect(&args.conn)?;
            extract::run(&digit, &args.only, &args.out)?;
        }
    }
    Ok(())
}
