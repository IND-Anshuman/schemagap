use anyhow::{Context, Result, bail};
use std::io::Write;
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use schemagap::capture::baseline::Baseline;
use schemagap::project::config::Settings;
use schemagap::report::github;
use schemagap::run::{self, Line};
use schemagap::project::git;
use schemagap::{cleanup, container, report};

/// Will the last release still work after the new migrations run?
#[derive(Parser)]
#[command(version, after_help = "Exit codes of `check`:\n  0  no captured statement newly failed\n  1  the old release would fail\n  2  not enough evidence\n  3  setup problem")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the tests of this release, and save the schema and the statements they send
    Record {
        /// Where to save the baseline
        #[arg(long, default_value = BASELINE)]
        out: PathBuf,
        /// Leave out all values. Finds missing tables and columns, but not broken rules
        #[arg(long)]
        no_values: bool,
        /// Keep the database container for debugging
        #[arg(long)]
        keep: bool,
        /// The test command. Default: `test` in schemagap.toml
        #[arg(last = true)]
        test: Vec<String>,
    },
    /// Run the new migrations, and check that the old statements still work
    Check {
        /// The baseline made by `record`
        #[arg(long, default_value = BASELINE, conflicts_with = "old")]
        baseline: PathBuf,
        /// Record the old release now, in a temporary copy. Default: the newest version tag before this commit
        #[arg(long, value_name = "COMMIT_OR_TAG", num_args = 0..=1)]
        old: Option<Option<String>>,
        /// Also write the report as JSON
        #[arg(long, value_name = "FILE")]
        json: Option<PathBuf>,
        /// In GitHub Actions: write the job summary, and mark the migration files in the pull request
        #[arg(long)]
        github: bool,
        /// Exit with 1 for LIKELY and WARNING too
        #[arg(long)]
        strict: bool,
        /// Keep containers and the copy of the old release for debugging
        #[arg(long)]
        keep: bool,
    },
    /// Find setup problems and say what to do about them
    Doctor,
    /// Remove containers and copies left by runs that were killed. Do not use it while another run is active
    Clean,
}

const BASELINE: &str = "baseline.schemagap";

fn main() {
    let cli = Cli::try_parse().unwrap_or_else(|e| {
        let _ = e.print();
        std::process::exit(if e.use_stderr() { report::SETUP_PROBLEM } else { 0 });
    });
    let code = cleanup::on_ctrl_c().and_then(|()| start(cli.command)).unwrap_or_else(|e| {
        eprintln!("\nError: {e:#}");
        report::SETUP_PROBLEM
    });
    std::process::exit(code);
}

fn start(command: Commands) -> Result<i32> {
    let here = Path::new(".");
    match command {
        Commands::Record { out, no_values, keep, test } => {
            if keep {
                cleanup::keep_everything();
            }
            let config = Settings::load(here)?.resolve(here)?;
            eprintln!("Project: {}", config.preset.as_deref().unwrap_or("from schemagap.toml"));
            let line = match (&test[..], &config.test) {
                ([], Some(t)) => Line::Shell(t),
                ([], None) => bail!("no test command. Use `schemagap record -- YOUR_TEST_COMMAND`, or set `test` in schemagap.toml"),
                (words, _) => Line::Words(words),
            };
            let (release, commit) = git::describe(here);
            let mut recorded = run::record(&config, here, &line, &release, &commit)?;
            if no_values {
                recorded.baseline.remove_values();
            }
            recorded.baseline.save(&out)?;
            eprintln!("Saved {}", out.display());
            if recorded.tests == 0 && recorded.baseline.shapes.is_empty() {
                return Ok(report::NOT_ENOUGH_EVIDENCE);
            }
            Ok(recorded.tests)
        }
        Commands::Check { baseline, old, json, github, strict, keep } => {
            if keep {
                cleanup::keep_everything();
            }
            let summary = match std::env::var_os("GITHUB_STEP_SUMMARY") {
                _ if !github => None,
                Some(path) => Some(PathBuf::from(path)),
                None => bail!("--github works only in GitHub Actions, which sets GITHUB_STEP_SUMMARY"),
            };
            // Read the file first: its error is the more helpful one for a new user.
            let saved = if old.is_none() { Some(Baseline::load(&baseline)?) } else { None };
            let settings = Settings::load(here)?;
            settings.resolve(here)?; // mistakes should show before the long part
            let base = match saved {
                Some(b) => b,
                None => run::record_old(&settings, here, old.flatten().as_deref())?,
            };
            let done = run::check(&settings, here, &base, strict)?;
            if let Some(path) = json {
                std::fs::write(&path, report::json(&base.manifest, &done.report, done.code, &done.verdict)?)?;
            }
            println!("\n{}", report::text(&base.manifest, &done.report, &done.verdict));
            if let Some(path) = summary {
                // Other steps and commands write to the same file.
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).with_context(|| format!("cannot write {}", path.display()))?;
                writeln!(file, "{}", github::summary(&base.manifest, &done.report, &done.verdict))?;
                print!("{}", github::annotations(&done.report, &git::files(here)?));
            }
            Ok(done.code)
        }
        Commands::Doctor => Ok(if schemagap::doctor::run(here)? { 0 } else { report::SETUP_PROBLEM }),
        Commands::Clean => {
            println!("Removed {} containers and {} copies of old releases", container::remove_leftovers()?, git::remove_leftovers(here).unwrap_or(0));
            Ok(0)
        }
    }
}
