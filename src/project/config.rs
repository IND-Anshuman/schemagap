//! `schemagap.toml`, combined with what the preset knows about the project.
use crate::cleanup::{self, Task};
use crate::project::preset::{self, Plan};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE: &str = "schemagap.toml";

/// The settings file. Everything in it is optional if a preset fits.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Name of a preset, or `none`. Default: found by looking at the project.
    pub preset: Option<String>,
    pub postgres_image: Option<String>,
    #[serde(default)]
    pub commands: Commands,
    /// Environment variables for all commands. Values may use {url}, {host}, {port}, {user}, {password} and {database}.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Breaks that are fine for a stated reason, until a stated day.
    #[serde(default)]
    pub accept: Vec<crate::report::accept::Accept>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commands {
    /// Installs dependencies. Only used for `--old`, in the temporary copy of the old release.
    pub setup: Option<String>,
    pub migrate: Option<String>,
    pub test: Option<String>,
}

/// How to work with one project folder.
#[derive(Debug)]
pub struct Config {
    /// Name of the preset, if one fits.
    pub preset: Option<String>,
    pub postgres_image: String,
    pub setup: Option<String>,
    pub migrate: String,
    pub test: Option<String>,
    pub migration_files: Option<String>,
    env: BTreeMap<String, String>,
    /// Variables with a list of folders, such as PYTHONPATH.
    paths: BTreeMap<String, String>,
    /// Holds the files of the preset. Removed with this value.
    _files: Option<cleanup::Guard>,
}

const DEFAULT_IMAGE: &str = "postgres:18-alpine";

/// Where the project should connect.
pub struct Target<'a> {
    pub port: u16,
    pub user: &'a str,
    pub password: &'a str,
    pub database: &'a str,
}

impl Settings {
    /// A missing file is fine: the preset may be enough.
    pub fn load(folder: &Path) -> Result<Settings> {
        let path = folder.join(FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => Settings::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(anyhow!("cannot read {}: {e}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Settings> {
        toml::from_str(text).map_err(|e| anyhow!("mistake in {FILE}: {e}"))
    }

    pub fn resolve(&self, folder: &Path) -> Result<Config> {
        let complete = self.commands.migrate.is_some() && self.commands.test.is_some();
        let plan = match self.preset.as_deref() {
            Some("none") => None,
            Some(name) => preset::plan(folder, Some(name))?,
            // With both commands given, a preset only helps. It must not get in the way.
            None if complete => preset::plan(folder, None).unwrap_or(None),
            None => preset::plan(folder, None)?,
        };
        let own = self.commands.clone();
        let Some(Plan { name, setup, mut migrate, mut test, mut env, mut paths, files, migration_files }) = plan else {
            let Some(migrate) = own.migrate else {
                bail!("this project is not one that schemagap knows. Create {FILE} with at least these lines:\n\n[commands]\nmigrate = \"your migrate command\"\ntest = \"your test command\"\n\n[env]\nDATABASE_URL = \"{{url}}\"");
            };
            let env = if self.env.is_empty() { BTreeMap::from([("DATABASE_URL".into(), "{url}".into())]) } else { self.env.clone() };
            return Ok(Config { preset: None, postgres_image: self.image(), setup: own.setup, migrate, test: own.test, migration_files: None, env, paths: BTreeMap::new(), _files: None });
        };
        let mut guard = None;
        if !files.is_empty() {
            let place = tempfile::Builder::new().prefix("schemagap-files-").tempdir()?.keep();
            guard = Some(cleanup::later(Task::Folder(place.clone())));
            for (name, text) in &files {
                std::fs::write(place.join(name), text)?;
            }
            for value in env.values_mut().chain(paths.values_mut()).chain([&mut migrate, &mut test]) {
                *value = value.replace("{files}", &place.to_string_lossy());
            }
        }
        env.extend(self.env.clone());
        Ok(Config { preset: Some(name), postgres_image: self.image(), setup: own.setup.or(setup), migrate: own.migrate.unwrap_or(migrate), test: own.test.or(Some(test)), migration_files, env, paths, _files: guard })
    }

    pub fn image(&self) -> String {
        self.postgres_image.clone().unwrap_or_else(|| DEFAULT_IMAGE.into())
    }
}

impl Config {
    /// The environment with all placeholders filled in.
    pub fn env_for(&self, t: &Target) -> Result<Vec<(String, String)>> {
        self.env.iter().map(|(name, value)| Ok((name.clone(), fill(value, t).with_context(|| format!("{name} in {FILE}"))?))).chain(self.paths.iter().map(|(name, first)| Ok((name.clone(), in_front(first, std::env::var_os(name))?)))).collect::<Result<_>>().map_err(|e| anyhow!("{e:#}"))
    }
}

/// Puts a folder in front of a list of folders.
fn in_front(first: &str, rest: Option<std::ffi::OsString>) -> Result<String> {
    let rest: Vec<_> = rest.iter().flat_map(std::env::split_paths).filter(|p| !p.as_os_str().is_empty()).collect();
    Ok(std::env::join_paths(std::iter::once(first.into()).chain(rest))?.to_string_lossy().to_string())
}

/// Replaces `{name}`. Brackets around anything else, such as JSON, stay as they are.
fn fill(value: &str, t: &Target) -> Result<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let name = after.split('}').next().filter(|n| n.len() < after.len() && !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        let Some(name) = name else {
            out.push('{');
            rest = after;
            continue;
        };
        match name {
            "url" => out.push_str(&format!("postgres://{}:{}@127.0.0.1:{}/{}", t.user, t.password, t.port, t.database)),
            "host" => out.push_str("127.0.0.1"),
            "port" => out.push_str(&t.port.to_string()),
            "user" => out.push_str(t.user),
            "password" => out.push_str(t.password),
            "database" => out.push_str(t.database),
            _ => bail!("unknown placeholder {{{name}}}. Known: {{url}} {{host}} {{port}} {{user}} {{password}} {{database}}"),
        }
        rest = &after[name.len() + 1..];
    }
    Ok(out + rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: Target = Target { port: 5433, user: "u", password: "p", database: "d" };

    /// Settings for a folder without any known framework.
    fn config(text: &str) -> Result<Config> {
        Settings::parse(text)?.resolve(tempfile::tempdir().unwrap().path())
    }

    fn django() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("manage.py"), "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'shop.settings')").unwrap();
        d
    }

    #[test]
    fn a_short_file_is_enough() {
        let c = config("[commands]\nmigrate = 'm'").unwrap();
        assert_eq!(c.env_for(&T).unwrap(), vec![("DATABASE_URL".into(), "postgres://u:p@127.0.0.1:5433/d".into())]);
        assert_eq!((c.test, c.setup, c.preset), (None, None, None));
    }

    #[test]
    fn fills_in_every_placeholder() {
        let c = config("[commands]\nmigrate='m'\n[env]\nA='{host}:{port}'\nB='{user}/{password}/{database}'\nC='{\"json\": 1}'").unwrap();
        let env = c.env_for(&T).unwrap();
        assert_eq!(env[0].1, "127.0.0.1:5433");
        assert_eq!(env[1].1, "u/p/d");
        assert_eq!(env[2].1, "{\"json\": 1}");
    }

    #[test]
    fn a_typing_mistake_is_an_error() {
        assert!(config("[commands]\nmigrate='m'\ntset='x'").unwrap_err().to_string().contains("tset"));
        let c = config("[commands]\nmigrate='m'\n[env]\nA='{databse}'").unwrap();
        assert!(c.env_for(&T).unwrap_err().to_string().contains("{databse}"));
    }

    #[test]
    fn an_unknown_project_without_settings_says_what_to_write() {
        let d = tempfile::tempdir().unwrap();
        let e = Settings::load(d.path()).unwrap().resolve(d.path()).unwrap_err().to_string();
        assert!(e.contains("schemagap.toml") && e.contains("migrate ="), "{e}");
    }

    #[test]
    fn a_known_project_needs_no_settings() {
        let d = django();
        let c = Settings::load(d.path()).unwrap().resolve(d.path()).unwrap();
        assert_eq!((c.preset.as_deref(), c.migrate.as_str()), (Some("Django"), "python manage.py migrate --noinput"));
        let env: BTreeMap<_, _> = c.env_for(&T).unwrap().into_iter().collect();
        assert_eq!(env["SCHEMAGAP_DB"], "127.0.0.1|5433|u|p|d");
        let files = std::env::split_paths(&env["PYTHONPATH"]).next().unwrap();
        assert!(files.join("schemagap_settings.py").exists());
        drop(c);
        assert!(!files.exists(), "temporary files are removed");
    }

    #[test]
    fn commands_can_use_the_files_of_a_preset() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("config")).unwrap();
        std::fs::write(d.path().join("config/application.rb"), "class Application < Rails::Application").unwrap();
        let c = Settings::default().resolve(d.path()).unwrap();
        let script = c.migrate.split('"').nth(1).unwrap();
        assert!(Path::new(script).exists(), "{}", c.migrate);
    }

    #[test]
    fn own_settings_win_over_the_preset() {
        let d = django();
        let c = Settings::parse("[commands]\ntest = 'tox'\n[env]\nSCHEMAGAP_DJANGO_SETTINGS = 'other'\nX = 'y'").unwrap().resolve(d.path()).unwrap();
        assert_eq!((c.test.as_deref(), c.migrate.as_str()), (Some("tox"), "python manage.py migrate --noinput"));
        assert!(c.env["SCHEMAGAP_DJANGO_SETTINGS"] == "other" && c.env["X"] == "y" && c.env.contains_key("DJANGO_SETTINGS_MODULE"));
        let c = Settings::parse("preset = 'none'\n[commands]\nmigrate = 'm'").unwrap().resolve(d.path()).unwrap();
        assert_eq!(c.preset, None);
    }
}
