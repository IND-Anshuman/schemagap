//! What each command does, from start to end.
use crate::capture::baseline::{Baseline, FORMAT, Manifest};
use crate::report::accept;
use crate::check::blame;
use crate::check;
use crate::cleanup;
use crate::project::config::{Config, FILE, Settings, Target};
use crate::container::{ADMIN, APP, Postgres};
use crate::project::git;
use crate::capture::log;
use crate::report::{self, Applied};
use crate::capture::shapes::{self, Collector};
use anyhow::{Context, Result, bail};
use postgres::Client;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

/// A command as the user wrote it.
pub enum Line<'a> {
    /// One text from the settings file, for the shell.
    Shell(&'a str),
    /// Separate words, from `record -- pytest -n 4`.
    Words(&'a [String]),
}

pub struct Recorded {
    pub baseline: Baseline,
    /// Exit code of the tests.
    pub tests: i32,
}

pub fn record(config: &Config, folder: &Path, test: &Line, release: &str, commit: &str) -> Result<Recorded> {
    let pg = Postgres::start(&config.postgres_image)?;
    let mut admin = pg.connect(ADMIN, "postgres")?;
    admin.batch_execute(&format!("create database {OLD}"))?;
    let env = env_for(config, &pg, OLD)?;

    eprintln!("Running the old migrations");
    migrate(config, folder, &env, &pg, 0)?;
    let roles = roles(&mut admin)?;
    let old_migrations = migration_tables(&mut pg.connect(ADMIN, OLD)?)?.iter().map(|t| t.1).sum();
    // Taken before the tests, which may leave rows or tables behind.
    let schema = pg.exec(&["pg_dump", "-U", ADMIN, "-Fc", OLD]).context("cannot save the old schema")?;

    eprintln!("Running the old tests");
    let start = pg.log_position()?;
    let status = run_line(test, folder, &env)?;
    if !status.success() {
        eprintln!("Warning: the old tests failed ({status}). Going on with the statements they sent.");
    }

    let mut log = Collector::new(APP, old_migrations);
    pg.read_log(start, |l| log.add_line(l))?;
    let captured = log.finish();
    if captured.unreadable_lines > 0 {
        eprintln!("Warning: {} log lines could not be read.", captured.unreadable_lines);
    }
    eprintln!("Captured {} statements, {} of them different. Left out {} that filled new test databases", captured.usable, captured.shapes.len(), captured.sent_by_migrations);
    if captured.shapes.is_empty() {
        eprintln!(
            "\nThe tests sent nothing to our database. Usual reasons:\n  - the tests use SQLite\n  - the tests start their own database, for example with Testcontainers\n  - the address is fixed in the code or in a settings file. Set it in [env] in {FILE}"
        );
    }
    let manifest = Manifest {
        format: FORMAT,
        release: release.into(),
        commit: commit.into(),
        postgres_image: config.postgres_image.clone(),
        postgres_version: major_version(&mut admin)?,
        roles,
        usable_statements: captured.usable,
        skipped: captured.skipped,
        has_values: true,
        tests_failed: !status.success(),
    };
    Ok(Recorded { baseline: Baseline { manifest, schema, shapes: captured.shapes }, tests: status.code().unwrap_or(1) })
}

const OLD: &str = "schemagap_old";
const NEW: &str = "schemagap_new";
const REPLAY: &str = "schemagap_replay";

pub struct Checked {
    pub report: check::Report,
    pub code: i32,
    pub verdict: String,
}

pub fn check(settings: &Settings, folder: &Path, base: &Baseline, strict: bool) -> Result<Checked> {
    accept::apply(&settings.accept, &mut [], "")?; // mistakes should show before the long part
    let config = &settings.resolve(folder)?;
    let m = &base.manifest;
    if base.shapes.is_empty() {
        let report = check::Report::default();
        return Ok(Checked { report, code: report::NOT_ENOUGH_EVIDENCE, verdict: "Not enough evidence: the old tests sent no statement that can be checked.".into() });
    }
    if config.postgres_image != m.postgres_image {
        eprintln!("Note: using {} from the baseline, not {} from {FILE}", m.postgres_image, config.postgres_image);
    }
    let pg = Postgres::start(&m.postgres_image)?;
    let mut admin = pg.connect(ADMIN, "postgres")?;
    let version = major_version(&mut admin)?;
    if version != m.postgres_version {
        bail!("the baseline was made with Postgres {}, but {} is now Postgres {version}. Record again", m.postgres_version, m.postgres_image);
    }
    for role in &m.roles {
        admin.batch_execute(&format!("create role {role}"))?; // already quoted by Postgres
    }
    admin.batch_execute(&format!("create database {OLD}"))?;
    pg.exec_with_input(&["pg_restore", "-U", ADMIN, "--no-owner", "--exit-on-error", "-d", OLD], &base.schema).context("cannot restore the old schema")?;
    admin.batch_execute(&format!("create database {NEW} template {OLD}"))?;

    eprintln!("Running the new migrations");
    let start = pg.log_position()?;
    migrate(config, folder, &env_for(config, &pg, NEW)?, &pg, start)?;

    eprintln!("Checking {} statements on both schemas", base.shapes.len());
    let (mut a, mut b) = (pg.connect(ADMIN, OLD)?, pg.connect(ADMIN, NEW)?);
    let applied = Applied { before: migration_notes(&mut a)?, after: migration_notes(&mut b)? };
    let mut report = check::check(&base.shapes, &mut a, &mut b)?;
    if !report.findings.is_empty() {
        eprintln!("Looking for the migrations that cause it");
        drop((a, b)); // Postgres copies a database only while nobody uses it
        find_causes(&pg, &mut admin, start, &mut report)?;
        let folders: Vec<PathBuf> = config.migration_files.iter().map(|f| folder.join(f)).collect();
        for name in report.findings.iter_mut().filter_map(|f| f.migration.as_mut()) {
            *name = blame::full_name(name, &folders);
        }
    }
    for warning in accept::apply(&settings.accept, &mut report.findings, &accept::today())? {
        eprintln!("Warning: {warning}");
    }
    let (code, verdict) = report::verdict(&report, applied, strict, m.tests_failed);
    Ok(Checked { report, code, verdict })
}

fn find_causes(pg: &Postgres, admin: &mut Client, log_start: u64, report: &mut check::Report) -> Result<()> {
    let mut entries = vec![];
    pg.read_log(log_start, |l| {
        if let Ok(Some(e)) = log::read_line(l)
            && e.user == APP
            && e.database == NEW
        {
            entries.push(e);
        }
    })?;
    admin.batch_execute(&format!("create database {REPLAY} template {OLD}"))?;
    let probes: Vec<check::Probe> = report.findings.iter().map(|f| f.probe.clone()).collect();
    let found = blame::blame(&blame::steps(entries), &probes, &report.new_schema, &mut pg.connect(APP, REPLAY)?, &mut pg.connect(ADMIN, REPLAY)?)?;
    for (finding, cause) in report.findings.iter_mut().zip(found.causes) {
        finding.migration = cause;
    }
    if let Some(problem) = found.problem {
        eprintln!("Note: cannot name the migrations: {problem}");
    }
    Ok(())
}

/// Makes a copy of the old release, and records there.
pub fn record_old(settings: &Settings, folder: &Path, reference: Option<&str>) -> Result<Baseline> {
    let release = match reference {
        Some(r) => r.to_string(),
        None => git::previous_release(folder)?,
    };
    let commit = git::commit(folder, &release)?;
    eprintln!("Old release: {release} ({})", &commit[..10]);
    let copy = git::worktree(folder, &commit)?;
    eprintln!("Old release copied to {}", copy.path.display());
    // The project may be a folder inside a larger repository.
    let inside: PathBuf = copy.path.join(git::folder_in_repository(folder)?);
    if !inside.is_dir() {
        bail!("{release} has no folder {}", git::folder_in_repository(folder)?);
    }
    // Looked at again for the old release: it may have another layout.
    let mut config = settings.resolve(&inside)?;
    if let Some(setup) = &config.setup {
        eprintln!("Preparing the old release");
        let status = run_line(&Line::Shell(setup), &inside, &[])?;
        if !status.success() {
            bail!("the setup command failed in the old release ({status}). Files that Git ignores, such as .env, are not copied");
        }
        config = settings.resolve(&inside)?; // now with the installed tools
    }
    let test = config.test.as_deref().with_context(|| format!("--old needs `test` under [commands] in {FILE}"))?;
    Ok(record(&config, &inside, &Line::Shell(test), &release, &commit)?.baseline)
}

fn env_for(config: &Config, pg: &Postgres, database: &str) -> Result<Vec<(String, String)>> {
    config.env_for(&Target { port: pg.port, user: APP, password: &pg.password, database })
}

fn migrate(config: &Config, folder: &Path, env: &[(String, String)], pg: &Postgres, log_start: u64) -> Result<()> {
    let status = run_line(&Line::Shell(&config.migrate), folder, env)?;
    let mut log = Collector::new(APP, 0);
    pg.read_log(log_start, |l| log.add_line(l))?;
    let seen = log.finish();
    let connected = seen.usable > 0 || !seen.skipped.is_empty();
    match (status.success(), connected) {
        (true, true) => Ok(()),
        (false, true) => bail!("the migrate command failed ({status}). Its own messages are above"),
        (ok, false) => bail!(
            "the migrate command {}never connected to our database. Usual reasons:\n  - the address is fixed in the code or in a settings file. The project must take it from a variable, which you set in [env] in {FILE}\n  - the project uses SQLite or another database with these settings",
            if ok { String::new() } else { format!("failed ({status}) and ") }
        ),
    }
}

/// For `doctor`: runs the migrations of this folder on a new database.
pub fn try_migrations(config: &Config, folder: &Path) -> Result<()> {
    let pg = Postgres::start(&config.postgres_image)?;
    pg.connect(ADMIN, "postgres")?.batch_execute(&format!("create database {OLD}"))?;
    migrate(config, folder, &env_for(config, &pg, OLD)?, &pg, 0)
}

fn run_line(line: &Line, folder: &Path, env: &[(String, String)]) -> Result<ExitStatus> {
    let shown = match line {
        Line::Shell(s) => s.to_string(),
        Line::Words(w) => w.join(" "),
    };
    eprintln!("$ {shown}");
    let mut c = system_command(line);
    c.current_dir(folder).envs(env.iter().cloned()).stdin(Stdio::null());
    // The report is the only thing on standard output, so it can be piped.
    c.stdout(std::io::stderr());
    cleanup::run_command(&mut c, |mut child| child.wait()).with_context(|| format!("cannot run: {shown}"))
}

#[cfg(unix)]
fn system_command(line: &Line) -> Command {
    match line {
        Line::Shell(s) => {
            let mut c = Command::new("sh");
            c.args(["-c", s]);
            c
        }
        Line::Words(w) => {
            let mut c = Command::new(&w[0]);
            c.args(&w[1..]);
            c
        }
    }
}

/// On Windows, tools such as `npx` are `.cmd` files, which only `cmd` can find and start.
#[cfg(windows)]
fn system_command(line: &Line) -> Command {
    use std::os::windows::process::CommandExt;
    let text = match line {
        Line::Shell(s) => s.to_string(),
        Line::Words(w) => w.iter().map(|w| if w.contains([' ', '&', '|', '<', '>', '^', '(', ')']) { format!("\"{w}\"") } else { w.clone() }).collect::<Vec<_>>().join(" "),
    };
    let mut c = Command::new("cmd");
    c.raw_arg(format!("/D /S /C \"{text}\"")); // /S removes exactly the outer quotes
    c
}

fn major_version(c: &mut Client) -> Result<i32> {
    Ok(c.query_one("select current_setting('server_version_num')::int / 10000", &[])?.get(0))
}

/// Roles that the old migrations made. A dump does not contain them.
fn roles(c: &mut Client) -> Result<Vec<String>> {
    let rows = c.query("select quote_ident(rolname) from pg_roles where rolname !~ '^pg_' and rolname <> all($1) order by 1", &[&vec![ADMIN, APP]])?;
    Ok(rows.iter().map(|r| r.get(0)).collect())
}

/// The tables where a framework notes its migrations, with the number of rows.
fn migration_tables(c: &mut Client) -> Result<Vec<(String, usize)>> {
    let names: Vec<String> = shapes::MIGRATION_TABLES.iter().map(|t| t.to_lowercase()).collect();
    let tables = c.query("select oid::regclass::text from pg_class where relkind = 'r' and lower(relname) = any($1) order by 1", &[&names])?;
    tables
        .iter()
        .map(|t| {
            let t: String = t.get(0);
            let n: i64 = c.query_one(&format!("select count(*) from {t}"), &[])?.get(0);
            Ok((t, n as usize))
        })
        .collect()
}

/// A number that changes when the framework notes another migration. `None` if there is no table we know.
fn migration_notes(c: &mut Client) -> Result<Option<i64>> {
    let mut all = None;
    for (t, _) in migration_tables(c)? {
        let n: i64 = c.query_one(&format!("select hashtextextended(coalesce(string_agg(x::text, '|' order by x::text), ''), 0) from {t} x"), &[])?.get(0);
        all = Some(all.unwrap_or(0i64).wrapping_mul(31).wrapping_add(n));
    }
    Ok(all)
}
