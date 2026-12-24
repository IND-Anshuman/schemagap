//! A throwaway Postgres in Docker. Uses the `docker` program, so errors look the way users know them.
use crate::cleanup::{self, Task};
use anyhow::{Context, Result, bail};
use postgres::{Client, Config, NoTls};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Every container made by this program carries this label, so leftovers can be found and removed.
pub const LABEL: &str = "schemagap";
/// The checker's own user. The project's code never uses it.
pub const ADMIN: &str = "postgres";
/// The project's migrations and tests connect as this user, so the log tells them apart from the checker.
pub const APP: &str = "schemagap_app";

const LOG: &str = "/tmp/schemagap-log/pg.json";

pub struct Postgres {
    pub id: String,
    pub port: u16,
    pub password: String,
    _cleanup: cleanup::Guard,
}

impl Postgres {
    pub fn start(image: &str) -> Result<Postgres> {
        check_docker()?;
        if output(Command::new("docker").args(["image", "inspect", "-f", "{{.Id}}", image])).is_err() {
            eprintln!("Downloading {image}");
            let mut pull = Command::new("docker");
            pull.args(["pull", "--quiet", image]).stdin(Stdio::null()).stdout(Stdio::null());
            if !cleanup::run_command(&mut pull, |mut c| c.wait())?.success() {
                bail!("cannot download {image}");
            }
        }
        let password = random_text(24)?;
        let name = format!("schemagap-{}", random_text(8)?);
        // Registered before Docker starts, so Ctrl+C during a slow start cleans up too.
        let guard = cleanup::later(Task::Container(name.clone()));
        eprintln!("Starting Postgres ({image}) as {name}");
        let settings = [
            "logging_collector=on",
            "log_destination=jsonlog",
            "log_directory=/tmp/schemagap-log",
            "log_filename=pg.log",
            "log_rotation_size=0",
            "log_rotation_age=0",
            "log_min_duration_statement=0", // log each statement once it has completed
            "log_parameter_max_length=-1",
            "fsync=off", // the data is thrown away, so speed matters more than safety
            "max_connections=300",
        ];
        let mut run = Command::new("docker");
        run.args(["run", "-d", "--name", &name, "--label", LABEL, "--pull", "never", "--shm-size", "256m", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD", image]);
        run.env("POSTGRES_PASSWORD", &password); // passed by name, so it does not show up in process lists
        settings.iter().for_each(|s| {
            run.args(["-c", s]);
        });
        let id = String::from_utf8(output(&mut run)?)?.trim().to_string();
        let ports = String::from_utf8(output(Command::new("docker").args(["port", &id, "5432/tcp"]))?)?;
        let port = ports.lines().next().and_then(|l| l.rsplit(':').next()).and_then(|p| p.parse().ok()).with_context(|| format!("docker gave no port: {ports:?}"))?;
        let pg = Postgres { id, port, password, _cleanup: guard };
        let mut admin = pg.wait_until_ready()?;
        admin.batch_execute(&format!("create role {APP} login superuser password '{}'", pg.password))?;
        Ok(pg)
    }

    fn wait_until_ready(&self) -> Result<Client> {
        let start = Instant::now();
        loop {
            let error = match self.connect(ADMIN, "postgres") {
                Ok(mut c) => {
                    let version: i32 = c.query_one("select current_setting('server_version_num')::int", &[])?.get(0);
                    if version < 150_000 {
                        bail!("Postgres 15 or later is needed, because older versions cannot write their log as JSON");
                    }
                    return Ok(c);
                }
                Err(e) => e,
            };
            let running = output(Command::new("docker").args(["inspect", "-f", "{{.State.Running}}", &self.id]))?;
            if !running.starts_with(b"true") {
                let logs = Command::new("docker").args(["logs", "--tail", "15", &self.id]).output()?;
                bail!("Postgres stopped while starting:\n{}{}", String::from_utf8_lossy(&logs.stdout), String::from_utf8_lossy(&logs.stderr));
            }
            if start.elapsed() > Duration::from_secs(90) {
                return Err(error.context("Postgres did not answer within 90 seconds"));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    pub fn connect(&self, user: &str, database: &str) -> Result<Client> {
        let mut c = Config::new();
        c.host("127.0.0.1").port(self.port).user(user).password(&self.password).dbname(database).connect_timeout(Duration::from_secs(5));
        Ok(c.connect(NoTls)?)
    }

    /// Runs a program inside the container and returns its output.
    pub fn exec(&self, args: &[&str]) -> Result<Vec<u8>> {
        output(Command::new("docker").args(["exec", &self.id]).args(args))
    }

    /// Runs a program inside the container and gives it `input` to read.
    pub fn exec_with_input(&self, args: &[&str], input: &[u8]) -> Result<()> {
        let mut c = Command::new("docker");
        c.args(["exec", "-i", &self.id]).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let out = cleanup::run_command(&mut c, |mut child| {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            // From another thread: the program may write messages before it has read everything.
            std::thread::scope(|s| {
                s.spawn(move || stdin.write_all(input));
                child.wait_with_output()
            })
        })?;
        if !out.status.success() {
            bail!("{} failed: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// Size of the statement log. Pass it to `read_log` later to skip everything before this moment.
    pub fn log_position(&self) -> Result<u64> {
        Ok(String::from_utf8(self.exec(&["stat", "-c", "%s", LOG])?)?.trim().parse()?)
    }

    /// Reads the log as a stream, one line at a time. It can be larger than memory.
    pub fn read_log(&self, from: u64, mut each: impl FnMut(&str)) -> Result<()> {
        let mut child = Command::new("docker").args(["exec", &self.id, "tail", "-c", &format!("+{}", from + 1), LOG]).stdout(Stdio::piped()).spawn()?;
        let mut reader = BufReader::with_capacity(1 << 20, child.stdout.take().context("no output from docker")?);
        let mut line = vec![];
        while reader.read_until(b'\n', &mut line)? > 0 {
            each(String::from_utf8_lossy(&line).trim_end());
            line.clear();
        }
        if !child.wait()?.success() {
            bail!("could not read the Postgres log from the container");
        }
        Ok(())
    }
}

pub fn check_docker() -> Result<()> {
    output(Command::new("docker").args(["version", "--format", "{{.Server.Version}}"])).map(|_| ()).context("cannot reach Docker. Is Docker running?")
}

/// Runs a command and returns its output. On failure the error contains what the command said.
pub fn output(command: &mut Command) -> Result<Vec<u8>> {
    let program = command.get_program().to_string_lossy().to_string();
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = cleanup::run_command(command, |c| c.wait_with_output()).with_context(|| format!("could not run `{program}`. Is it installed?"))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        bail!("`{program}` failed: {}", said.trim());
    }
    Ok(out.stdout)
}

/// Removes containers left by earlier runs. Returns how many.
pub fn remove_leftovers() -> Result<usize> {
    let ids = String::from_utf8(output(Command::new("docker").args(["ps", "-aq", "--filter", &format!("label={LABEL}")]))?)?;
    let ids: Vec<&str> = ids.split_whitespace().collect();
    if !ids.is_empty() {
        output(Command::new("docker").args(["rm", "-f", "-v"]).args(&ids))?;
    }
    Ok(ids.len())
}

fn random_text(len: usize) -> Result<String> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers from the system: {e}"))?;
    Ok(bytes.iter().map(|b| char::from(b"abcdefghijklmnopqrstuvwxyz012345"[usize::from(b % 32)])).collect())
}
