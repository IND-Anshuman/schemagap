//! Tests of the finished program. Most need Docker: cargo test -- --ignored
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_schemagap");
const FIRST: &str = "create table users(id serial primary key, name text not null, nick text); insert into users(name) values ('first')";
const QUERIES: &str = "insert into users(name, nick) values ('secret-name', 'n')\nselect nick from users where name = 'secret-name'\nselect name from users";

/// A project with release v1.0.0 and, on top of it, one more commit.
struct Project {
    dir: tempfile::TempDir,
}

fn app(command: &str) -> String {
    let name = if cfg!(windows) { "tiny_app.exe" } else { "tiny_app" };
    let path = Path::new(PROGRAM).parent().unwrap().join("examples").join(name);
    assert!(path.exists(), "run the whole test suite once, so that examples are built");
    format!("\"{}\" {command}", path.display())
}

impl Project {
    fn new(old_tests: &str, new_migration: &str) -> Project {
        let config = format!("postgres_image = 'postgres:17-alpine'\n[commands]\nmigrate = '{}'\ntest = '{}'\n", app("migrate"), app("test"));
        Project::with_config(&config, old_tests, new_migration)
    }

    fn with_config(config: &str, old_tests: &str, new_migration: &str) -> Project {
        let p = Project { dir: tempfile::Builder::new().prefix("my project ").tempdir().unwrap() };
        p.git(&["init", "-q"]);
        std::fs::create_dir(p.path().join("migrations")).unwrap();
        p.write("migrations/1.sql", FIRST);
        p.write("tests.txt", old_tests);
        p.write(".gitignore", "*.schemagap\n*.json\n");
        p.commit("one");
        p.git(&["tag", "v1.0.0"]);
        p.write("schemagap.toml", config);
        if !new_migration.is_empty() {
            p.write("migrations/2.sql", new_migration);
        }
        p.commit("two");
        p
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.path().join(name), text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(self.path()).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "core.autocrlf=false"]).args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", message]);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(PROGRAM);
        c.current_dir(self.path()).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    /// Runs the program, checks that nothing is left behind, and returns the exit code, report and progress messages.
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let Output { status, stdout, stderr } = self.command(args).output().unwrap();
        let (out, err) = (String::from_utf8_lossy(&stdout).to_string(), String::from_utf8_lossy(&stderr).to_string());
        self.nothing_left(&err);
        (status.code().unwrap_or(-1), out, err)
    }

    fn nothing_left(&self, progress: &str) {
        for name in progress.split_whitespace().filter(|w| w.starts_with("schemagap-") && w.len() == 18) {
            assert!(!container_exists(name), "container {name} is still there\n{progress}");
        }
        assert_eq!(self.git(&["worktree", "list"]).lines().count(), 1, "worktree is still registered");
        for path in progress.lines().filter_map(|l| l.strip_prefix("Old release copied to ")) {
            assert!(!PathBuf::from(path).exists(), "{path} is still there");
        }
        assert_eq!(self.git(&["status", "--porcelain"]), "", "the working folder changed");
    }
}

fn container_exists(name: &str) -> bool {
    let out = Command::new("docker").args(["ps", "-aq", "--filter", &format!("name=^{name}$")]).output().unwrap();
    !out.stdout.is_empty()
}

#[test]
#[ignore = "needs Docker"]
fn finds_a_dropped_column_against_the_previous_release() {
    let p = Project::new(QUERIES, "alter table users add age int");
    p.write("migrations/3.sql", "begin; alter table users drop nick; commit");
    p.write("migrations/4.sql", "alter table users add height int");
    p.commit("three migrations");
    let (code, out, err) = p.run(&["check", "--old", "--json", "out.json"]);
    assert_eq!(code, 1, "{out}\n{err}");
    assert!(out.contains("v1.0.0") && out.contains("column \"nick\"") && out.contains("does not exist") && out.contains("migration: 3.sql"), "{out}");
    assert!(!out.contains("secret-name"), "values must not be shown: {out}");
    assert!(err.contains("tiny_app"), "commands are printed before they run: {err}");
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(p.path().join("out.json")).unwrap()).unwrap();
    assert_eq!((json["format"].as_i64(), json["exit_code"].as_i64(), json["findings"][0]["level"].as_str(), json["release"].as_str()), (Some(1), Some(1), Some("breaks"), Some("v1.0.0")));
    assert_eq!(json["findings"][0]["migration"].as_str(), Some("3.sql"));
    assert!(!json.to_string().contains("secret-name"));
}

#[test]
#[ignore = "needs Docker"]
fn github_gets_a_summary_and_an_annotation() {
    let p = Project::new(QUERIES, "alter table users drop nick");
    let place = tempfile::tempdir().unwrap();
    let summary = place.path().join("summary.md");
    std::fs::write(&summary, "from an earlier command\n").unwrap();
    let out = p.command(&["check", "--old", "--github"]).env("GITHUB_STEP_SUMMARY", &summary).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("\n::error file=migrations/2.sql,line=1,"), "{text}");
    let written = std::fs::read_to_string(&summary).unwrap();
    assert!(written.starts_with("from an earlier command\n") && written.contains("column \"nick\"") && written.contains("2.sql"), "{written}");
    assert!(!written.contains("secret-name") && !text.contains("secret-name"));
}

#[test]
fn github_output_needs_github() {
    let p = Project::new(QUERIES, "");
    let out = p.command(&["check", "--old", "--github"]).env_remove("GITHUB_STEP_SUMMARY").output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.code() == Some(3) && err.contains("GITHUB_STEP_SUMMARY") && !err.contains("Old release"), "{err}");
}

#[test]
#[ignore = "needs Docker"]
fn records_once_and_checks_later() {
    let p = Project::new(QUERIES, "");
    let test = app("test");
    let program = test.trim_end_matches(" test").trim_matches('"').to_string();
    let (code, out, err) = p.run(&["record", "--", &program, "test"]);
    assert_eq!(code, 0, "{out}\n{err}");

    let (code, out, _) = p.run(&["check"]);
    assert!(code == 0 && out.contains("No new migrations"), "{out}");

    p.write("migrations/2.sql", "alter table users add age int");
    p.commit("optional column");
    let (code, out, _) = p.run(&["check"]);
    assert!(code == 0 && out.contains("No captured statement newly failed"), "{out}");

    p.write("migrations/3.sql", "alter table users add email text not null default 'x'; alter table users alter email drop default");
    p.commit("required column");
    let (code, out, _) = p.run(&["check"]);
    assert!(code == 1 && out.contains("null value in column \"email\""), "{out}");
}

#[test]
#[ignore = "needs Docker"]
fn an_accepted_break_does_not_fail_the_check() {
    let p = Project::new(QUERIES, "alter table users drop nick");
    let settings = std::fs::read_to_string(p.path().join("schemagap.toml")).unwrap();
    p.write("schemagap.toml", &format!("{settings}[[accept]]\nmigration = '2.sql'\nreason = 'nick was never shown'\nexpires = 2099-01-01\n"));
    p.commit("accept");
    let (code, out, err) = p.run(&["check", "--old"]);
    assert!(code == 0 && out.contains("ACCEPTED") && out.contains("nick was never shown"), "{out}{err}");
}

#[test]
#[ignore = "needs Docker"]
fn a_baseline_without_values_still_finds_missing_columns() {
    let p = Project::new(QUERIES, "");
    assert_eq!(p.run(&["record", "--no-values", "--out", "b.schemagap"]).0, 0);
    p.write("migrations/2.sql", "alter table users drop nick");
    p.commit("drop");
    let (code, out, _) = p.run(&["check", "--baseline", "b.schemagap"]);
    assert!(code == 1 && out.contains("--no-values"), "{out}");
}

#[test]
#[ignore = "needs Docker"]
fn setup_problems_say_what_is_wrong() {
    // The new migration fails
    let (code, _, err) = Project::new(QUERIES, "alter table nothing drop x").run(&["check", "--old"]);
    assert!(code == 3 && err.contains("migrate command failed"), "{err}");

    // The tests never reach our database
    let p = Project::new("", "alter table users drop nick");
    let (code, out, err) = p.run(&["check", "--old"]);
    assert!(code == 2 && err.contains("SQLite") && err.contains("Testcontainers"), "{code} {out} {err}");

    // The migrate command never reaches it
    let config = "postgres_image = 'postgres:17-alpine'\n[commands]\nmigrate = 'git --version'\ntest = 'git --version'";
    let (code, _, err) = Project::with_config(config, QUERIES, "").run(&["check", "--old"]);
    assert!(code == 3 && err.contains("never connected"), "{err}");
}

#[test]
#[ignore = "needs Docker"]
fn doctor_tries_the_migrations() {
    let p = Project::new(QUERIES, "");
    let (code, out, err) = p.run(&["doctor"]);
    assert!(code == 0 && out.contains("The migrations ran on a new Postgres"), "{out}{err}");

    // A fixed address: the command fails, because it never gets to our database.
    let config = "postgres_image = 'postgres:17-alpine'\n[commands]\nmigrate = 'git no-such-command'\ntest = 'x'";
    let (code, out, err) = Project::with_config(config, "", "").run(&["doctor"]);
    assert!(code == 3 && out.contains("never connected") && out.contains("SQLite") && out.contains("[env]"), "{out}{err}");
}

#[test]
#[ignore = "needs Docker"]
fn failing_old_tests_are_reported_but_still_used() {
    let p = Project::new(&format!("{QUERIES}\nfail"), "alter table users drop nick");
    let (code, out, _) = p.run(&["check", "--old"]);
    assert!(code == 1 && out.contains("old tests failed"), "{out}");
    let (code, out, _) = Project::new(&format!("{QUERIES}\nfail"), "alter table users add age int").run(&["check", "--old"]);
    assert!(code == 2 && out.contains("old tests failed"), "{out}");
    let p = Project::new(&format!("{QUERIES}\nfail"), "");
    let (code, _, err) = p.run(&["record"]);
    assert_eq!(code, 1, "CI must still see that the tests failed: {err}");
}

#[test]
fn problems_found_before_docker_is_needed() {
    let p = Project::new("", "");
    p.git(&["tag", "-d", "v1.0.0"]);
    let (code, _, err) = p.run(&["check", "--old"]);
    assert!(code == 3 && err.contains("version tag"), "{err}");
    let (code, _, err) = p.run(&["check"]);
    assert!(code == 3 && err.contains("schemagap record"), "{err}");
    let (code, _, _) = p.run(&["chekc"]);
    assert_eq!(code, 3, "a typing mistake is not `not enough evidence`");
}

#[test]
fn a_stopped_docker_is_explained() {
    let p = Project::new("", "");
    let out = p.command(&["record"]).env("DOCKER_HOST", "tcp://127.0.0.1:1").output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.code() == Some(3) && err.contains("Is Docker running?"), "{err}");
    let out = p.command(&["doctor"]).env("DOCKER_HOST", "tcp://127.0.0.1:1").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.code() == Some(3) && text.contains("Is Docker running?"), "{text}");
}

/// Starts the program, waits for a progress message, interrupts it, and checks that nothing is left.
fn interrupt_at(p: &Project, message: &str, wait_ms: u64) {
    let mut c = p.command(&["check", "--old"]);
    own_group(&mut c);
    let mut child = c.spawn().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut seen = String::new();
    loop {
        let line = lines.next().unwrap_or_else(|| panic!("{message:?} never came:\n{seen}")).unwrap();
        seen += &format!("{line}\n");
        if line.contains(message) {
            break;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(wait_ms));
    interrupt(&child);
    for line in lines.map_while(Result::ok) {
        seen += &format!("{line}\n");
    }
    let code = child.wait().unwrap().code();
    let _ = child.stdout.take().unwrap().read_to_end(&mut vec![]);
    assert_eq!(code, Some(130), "{message}: {seen}");
    p.nothing_left(&seen);
}

#[test]
#[ignore = "needs Docker"]
fn ctrl_c_during_setup_and_tests() {
    let config = format!("postgres_image = 'postgres:17-alpine'\n[commands]\nsetup = '{}'\nmigrate = 'x'\ntest = 'x'", app("sleep"));
    interrupt_at(&Project::with_config(&config, "", ""), "tiny_app", 300);
    interrupt_at(&Project::new("sleep", "alter table users drop nick"), "Running the old tests", 700);
}

#[test]
#[ignore = "needs Docker"]
fn ctrl_c_while_postgres_starts() {
    let p = Project::new(QUERIES, "alter table users drop nick");
    for wait in [0, 150, 400, 900] {
        interrupt_at(&p, "Starting Postgres", wait);
    }
}

#[test]
#[ignore = "needs Docker"]
fn ctrl_c_while_checking() {
    interrupt_at(&Project::new(QUERIES, "select pg_sleep(60)"), "Running the new migrations", 700);
}

#[cfg(unix)]
fn own_group(c: &mut Command) {
    std::os::unix::process::CommandExt::process_group(c, 0);
}

/// Like Ctrl+C in a terminal: the signal goes to the whole group.
#[cfg(unix)]
fn interrupt(child: &Child) {
    assert!(Command::new("sh").args(["-c", &format!("kill -s INT -- -{}", child.id())]).status().unwrap().success());
}

#[cfg(windows)]
fn own_group(c: &mut Command) {
    std::os::windows::process::CommandExt::creation_flags(c, 0x200); // CREATE_NEW_PROCESS_GROUP
}

/// Windows cannot send Ctrl+C to one group, but Ctrl+Break takes the same path through the program.
#[cfg(windows)]
fn interrupt(child: &Child) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }
    assert_ne!(unsafe { GenerateConsoleCtrlEvent(1, child.id()) }, 0);
}
