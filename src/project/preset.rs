//! Presets: how to recognise, migrate and test a project of one framework. Each one is a data file in `presets/`.
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// All presets, in the order they are tried.
const ALL: &[(&str, &str)] = &[("django", include_str!("../../presets/django.toml")), ("rails", include_str!("../../presets/rails.toml"))];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub name: String,
    detect: Place,
    #[serde(default)]
    tool: Vec<Tool>,
    /// Values to read out of the project. The first match counts.
    #[serde(default)]
    find: BTreeMap<String, Vec<Find>>,
    commands: Commands,
    test: Vec<Test>,
    /// Folder with files called `VERSION_name`, for frameworks that note only the version.
    migration_files: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    paths: BTreeMap<String, String>,
    /// Files to write into a temporary folder, `{files}`.
    #[serde(default)]
    files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    file: String,
    contains: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    file: String,
    python: Option<String>,
    setup: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Find {
    file: String,
    pattern: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Commands {
    migrate: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Test {
    file: String,
    /// Another file that must exist too.
    also: Option<String>,
    contains: Option<String>,
    command: String,
}

/// What a preset says about one project folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub name: String,
    pub setup: Option<String>,
    pub migrate: String,
    pub test: String,
    pub migration_files: Option<String>,
    /// Still contains the placeholders for the database, and `{files}`.
    pub env: BTreeMap<String, String>,
    pub paths: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
}

/// `None` if no preset fits. `wanted` is the name of a preset, to skip the detection.
pub fn plan(folder: &Path, wanted: Option<&str>) -> Result<Option<Plan>> {
    if let Some(w) = wanted
        && !ALL.iter().any(|(id, _)| *id == w)
    {
        bail!("there is no preset {w:?}. Known: {}, none", ALL.iter().map(|p| p.0).collect::<Vec<_>>().join(", "));
    }
    for (_, text) in ALL.iter().filter(|(id, _)| wanted.is_none_or(|w| w == *id)) {
        let preset: Preset = toml::from_str(text).context("mistake in a built-in preset")?;
        if let Some(app) = find_app(folder, &preset.detect) {
            return preset.plan(folder, &app).map(Some);
        }
    }
    if let Some(w) = wanted {
        bail!("this does not look like a {w} project");
    }
    Ok(None)
}

/// The project itself, or a folder directly inside it. Written with `/`, and `.` for the project itself.
fn find_app(folder: &Path, detect: &Place) -> Option<String> {
    let mut candidates = vec![".".to_string()];
    let mut inside: Vec<String> = std::fs::read_dir(folder).ok()?.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
    inside.retain(|n| !n.starts_with('.') && n != "node_modules");
    inside.sort();
    candidates.append(&mut inside);
    candidates.into_iter().find(|c| fits(&folder.join(c), &detect.file, detect.contains.as_deref()))
}

fn fits(folder: &Path, file: &str, contains: Option<&str>) -> bool {
    let path = folder.join(file);
    match contains {
        None => path.exists(),
        Some(text) => std::fs::read_to_string(path).is_ok_and(|t| t.contains(text)),
    }
}

impl Preset {
    fn plan(self, folder: &Path, app: &str) -> Result<Plan> {
        let root = std::path::absolute(folder)?.to_string_lossy().trim_end_matches(['/', '\\', '.']).to_string();
        let mut values: Vec<(String, String)> = vec![
            ("root".into(), root),
            ("app".into(), app.into()),
            ("cd".into(), if app == "." { String::new() } else { format!("cd \"{app}\" && ") }),
            ("venv_python".into(), if cfg!(windows) { ".venv\\Scripts\\python" } else { ".venv/bin/python" }.into()),
        ];
        let fill = |text: &str, values: &[(String, String)]| values.iter().fold(text.to_string(), |t, (name, value)| t.replace(&format!("{{{name}}}"), value));
        let tool = self.tool.iter().find(|t| fits(folder, &fill(&t.file, &values), None));
        if let Some(python) = tool.and_then(|t| t.python.as_ref()) {
            values.push(("python".into(), fill(python, &values)));
        }
        for (name, places) in &self.find {
            let found = places.iter().find_map(|p| {
                let text = std::fs::read_to_string(folder.join(fill(&p.file, &values))).ok()?;
                Some(Regex::new(&p.pattern).ok()?.captures(&text)?.get(1)?.as_str().to_string())
            });
            let places: Vec<String> = places.iter().map(|p| fill(&p.file, &values)).collect();
            values.push((name.clone(), found.with_context(|| format!("this is a {} project, but its {name} were not found in {}", self.name, places.join(", ")))?));
        }
        let fill_all = |map: BTreeMap<String, String>| map.into_iter().map(|(k, v)| (k, fill(&v, &values))).collect();
        let test = self.test.iter().find(|t| fits(folder, &fill(&t.file, &values), t.contains.as_deref()) && t.also.as_ref().is_none_or(|f| fits(folder, &fill(f, &values), None))).context("the preset has no test command for this project")?;
        Ok(Plan {
            setup: tool.and_then(|t| t.setup.as_ref()).map(|s| fill(s, &values)),
            migrate: fill(&self.commands.migrate, &values),
            test: fill(&test.command, &values),
            migration_files: self.migration_files.as_ref().map(|s| fill(s, &values)),
            env: fill_all(self.env),
            paths: fill_all(self.paths),
            files: self.files,
            name: self.name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::Builder::new().prefix("a project ").tempdir().unwrap();
        for (name, text) in files {
            let p = d.path().join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        d
    }

    const MANAGE: &str = "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'shop.settings')";

    #[test]
    fn a_plain_django_project() {
        let d = project(&[("manage.py", MANAGE), ("requirements.txt", "")]);
        let p = plan(d.path(), None).unwrap().unwrap();
        assert_eq!((p.name.as_str(), p.migrate.as_str(), p.test.as_str()), ("Django", "python manage.py migrate --noinput", "python manage.py test --noinput"));
        assert_eq!(p.env["SCHEMAGAP_DJANGO_SETTINGS"], "shop.settings");
        assert_eq!(p.env["DATABASE_URL"], "{url}", "filled in later");
        assert!(p.setup.unwrap().contains("-r requirements.txt"));
        assert!(p.files["schemagap_settings.py"].contains("DATABASES"));
    }

    #[test]
    fn a_django_project_in_a_folder_with_uv_and_pytest() {
        let d = project(&[("src/manage.py", "os.environ[\"DJANGO_SETTINGS_MODULE\"] = \"a.b\""), ("uv.lock", ""), ("pyproject.toml", "[tool.pytest.ini_options]\nDJANGO_SETTINGS_MODULE = \"a.test_settings\"")]);
        let p = plan(d.path(), None).unwrap().unwrap();
        assert_eq!((p.migrate.as_str(), p.test.as_str(), p.setup.as_deref()), ("cd \"src\" && uv run python manage.py migrate --noinput", "uv run python -m pytest", Some("uv sync")));
        assert_eq!(p.env["SCHEMAGAP_DJANGO_SETTINGS"], "a.test_settings");
        let d = project(&[("src/manage.py", "os.environ[\"DJANGO_SETTINGS_MODULE\"] = \"a.b\"")]);
        assert_eq!(plan(d.path(), None).unwrap().unwrap().env["SCHEMAGAP_DJANGO_SETTINGS"], "a.b");
    }

    #[test]
    fn an_existing_virtual_environment_is_used() {
        let python = if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" };
        let d = project(&[("manage.py", MANAGE), ("requirements.txt", ""), (python, "")]);
        let p = plan(d.path(), None).unwrap().unwrap();
        assert!(p.migrate.starts_with('"') && p.migrate.contains(".venv") && p.migrate.contains("a project"), "{}", p.migrate);
    }

    #[test]
    fn settings_that_cannot_be_found_are_explained() {
        let d = project(&[("manage.py", "x = 'DJANGO_SETTINGS_MODULE'")]);
        let e = plan(d.path(), None).unwrap_err().to_string();
        assert!(e.contains("settings") && e.contains("manage.py"), "{e}");
    }

    #[test]
    fn a_rails_project() {
        const APP: &str = "class Application < Rails::Application";
        let p = plan(project(&[("config/application.rb", APP), ("Gemfile", "")]).path(), None).unwrap().unwrap();
        assert_eq!((p.name.as_str(), p.test.as_str(), p.setup.as_deref()), ("Rails", "bundle exec rails test", Some("bundle install --quiet")));
        assert_eq!(p.migration_files.as_deref(), Some("./db/migrate"));
        assert_eq!((p.migrate.as_str(), p.env["RAILS_ENV"].as_str()), ("bundle exec rails runner \"{files}/schemagap_migrate.rb\"", "test"));
        let d = project(&[("backend/config/application.rb", APP), ("backend/spec/rails_helper.rb", "")]);
        assert_eq!(plan(d.path(), None).unwrap().unwrap().test, "cd \"backend\" && bundle exec rspec");
    }

    /// Found with Sure, which has RSpec only for its API documents, and Open Food Network, which has no rails_helper.rb.
    #[test]
    fn rails_tests_of_both_kinds_are_run() {
        const APP: (&str, &str) = ("config/application.rb", "class Application < Rails::Application");
        let test = |files: &[(&str, &str)]| plan(project(files).path(), None).unwrap().unwrap().test;
        assert_eq!(test(&[APP, ("spec/spec_helper.rb", ""), ("test/test_helper.rb", "")]), "bundle exec rails test && bundle exec rspec");
        assert_eq!(test(&[APP, ("spec/spec_helper.rb", "")]), "bundle exec rspec");
        assert_eq!(test(&[APP, ("test/test_helper.rb", "")]), "bundle exec rails test");
    }

    /// Found with Saleor. `--ds` in the pytest options beats the DJANGO_SETTINGS_MODULE that the preset sets.
    #[test]
    fn django_settings_named_in_pytest_options() {
        for file in ["pytest.ini", "setup.cfg", "pyproject.toml", "tox.ini"] {
            let d = project(&[("manage.py", MANAGE), (file, "[tool:pytest]\naddopts = -n auto --ds=shop.tests.settings --reuse-db")]);
            let p = plan(d.path(), None).unwrap().unwrap();
            assert_eq!((p.env["SCHEMAGAP_DJANGO_SETTINGS"].as_str(), p.test.as_str()), ("shop.tests.settings", "python -m pytest --ds=schemagap_settings"), "{file}");
        }
    }

    #[test]
    fn other_projects_have_no_preset() {
        assert_eq!(plan(project(&[("package.json", "{}")]).path(), None).unwrap(), None);
        assert!(plan(project(&[]).path(), Some("dajngo")).unwrap_err().to_string().contains("django"));
    }
}
