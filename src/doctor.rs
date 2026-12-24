//! Finds setup problems before they cost time, and says what to do about each.
use crate::project::config::Settings;
use crate::project::git;
use crate::{container, run};
use anyhow::Result;
use std::path::Path;

#[derive(Debug, PartialEq)]
pub enum State {
    Good,
    /// Works, but the user should know.
    Note,
    Problem,
}

#[derive(Debug)]
pub struct Check {
    pub state: State,
    pub text: String,
}

/// Everything that can be seen without starting anything.
pub fn look(folder: &Path) -> Vec<Check> {
    let mut out = vec![];
    let mut add = |state, text: String| out.push(Check { state, text });
    match Settings::load(folder).and_then(|s| s.resolve(folder)) {
        Ok(c) => {
            let kind = c.preset.as_deref().map_or("Settings from schemagap.toml".to_string(), |p| format!("{p} project"));
            add(State::Good, format!("{kind}\n  migrate: {}\n  test: {}", c.migrate, c.test.as_deref().unwrap_or("not set. Use `schemagap record -- YOUR_TEST_COMMAND`")));
        }
        Err(e) => add(State::Problem, format!("{e:#}")),
    }
    if let Some(file) = uses_testcontainers(folder) {
        add(State::Note, format!("{file} mentions Testcontainers. Tests that start their own database cannot be seen by schemagap. Let them use the address in DATABASE_URL when that variable is set"));
    }
    if git::commit(folder, "HEAD").is_err() {
        add(State::Problem, "This is not a Git repository with at least one commit. schemagap uses Git to find the old release".into());
    } else {
        match git::previous_release(folder) {
            Ok(tag) => add(State::Good, format!("Previous release for `check --old`: {tag}")),
            Err(e) => add(State::Note, format!("{e:#}")),
        }
    }
    out
}

/// Files that list what a project depends on.
const DEPENDENCIES: &[&str] = &["requirements.txt", "requirements-dev.txt", "pyproject.toml", "Pipfile", "package.json", "Gemfile", "go.mod", "composer.json", "pom.xml", "build.gradle", "build.gradle.kts"];

fn uses_testcontainers(folder: &Path) -> Option<&'static str> {
    DEPENDENCIES.iter().copied().find(|f| std::fs::read_to_string(folder.join(f)).is_ok_and(|t| t.to_lowercase().contains("testcontainers")))
}

/// Prints the results, then tries the migrations on a new database. True if there is no problem.
pub fn run(folder: &Path) -> Result<bool> {
    let mut good = true;
    let mut show = |c: &Check| {
        good &= c.state != State::Problem;
        let word = match c.state {
            State::Good => "ok     ",
            State::Note => "note   ",
            State::Problem => "PROBLEM",
        };
        println!("{word}  {}", c.text.replace('\n', "\n         "));
    };
    let checks = look(folder);
    checks.iter().for_each(&mut show);
    let docker = container::check_docker();
    match &docker {
        Ok(()) => show(&Check { state: State::Good, text: "Docker is running".into() }),
        Err(e) => show(&Check { state: State::Problem, text: format!("{e:#}") }),
    }
    // The best test of all settings is to use them.
    if docker.is_ok() && let Ok(config) = Settings::load(folder).and_then(|s| s.resolve(folder)) {
        show(&match run::try_migrations(&config, folder) {
            Ok(()) => Check { state: State::Good, text: "The migrations ran on a new Postgres".into() },
            Err(e) => Check { state: State::Problem, text: format!("{e:#}") },
        });
    }
    println!("\n{}", if good { "No problem found. Next: schemagap check --old" } else { "Solve the problems above first." });
    Ok(good)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(d.path().join(name), text).unwrap();
        }
        d
    }

    fn git(dir: &Path, args: &[&str]) {
        assert!(Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(args).output().unwrap().status.success());
    }

    fn found<'a>(checks: &'a [Check], part: &str) -> &'a Check {
        checks.iter().find(|c| c.text.contains(part)).unwrap_or_else(|| panic!("{part:?} is missing in {checks:#?}"))
    }

    const MANAGE: (&str, &str) = ("manage.py", "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'shop.settings')");

    #[test]
    fn a_good_project_has_no_problems() {
        let d = project(&[MANAGE]);
        git(d.path(), &["init", "-q"]);
        git(d.path(), &["add", "."]);
        git(d.path(), &["commit", "-qm", "a"]);
        git(d.path(), &["tag", "v1.0.0"]);
        git(d.path(), &["commit", "-qm", "b", "--allow-empty"]);
        let c = look(d.path());
        assert!(c.iter().all(|c| c.state == State::Good), "{c:#?}");
        assert!(found(&c, "Django").text.contains("manage.py migrate"));
        assert!(found(&c, "v1.0.0").text.contains("--old"));
    }

    #[test]
    fn testcontainers_is_explained() {
        for (file, text) in [("requirements-dev.txt", "testcontainers[postgres]==4"), ("package.json", "{\"devDependencies\": {\"@testcontainers/postgresql\": \"1\"}}")] {
            let d = project(&[MANAGE, (file, text)]);
            let c = look(d.path());
            let t = found(&c, "Testcontainers");
            assert!(t.state == State::Note && t.text.contains(file) && t.text.contains("DATABASE_URL"), "{t:?}");
        }
    }

    #[test]
    fn no_git_and_no_tags_only_matter_for_old() {
        let d = project(&[MANAGE]);
        let c = look(d.path());
        assert_eq!(found(&c, "Git").state, State::Problem);
        git(d.path(), &["init", "-q"]);
        git(d.path(), &["add", "."]);
        git(d.path(), &["commit", "-qm", "a"]);
        let c = look(d.path());
        let t = found(&c, "version tag");
        assert!(t.state == State::Note && t.text.contains("--old COMMIT_OR_TAG"), "{t:?}");
    }

    #[test]
    fn an_unknown_project_and_a_mistake_in_the_settings() {
        let c = look(project(&[]).path());
        assert_eq!(found(&c, "schemagap.toml").state, State::Problem);
        let c = look(project(&[MANAGE, ("schemagap.toml", "[commands]\ntset = 'x'")]).path());
        assert_eq!(found(&c, "tset").state, State::Problem);
    }
}
