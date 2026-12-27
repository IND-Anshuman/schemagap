//! Finds the migration that causes a break.
//!
//! The Postgres log contains every statement the new migrations sent. Migration tools also note each finished
//! migration in a table, which shows where one ends. So the migrations can be repeated one at a time on another
//! copy of the old schema, without starting the framework again.
use crate::check::{Failure, Probe, Side};
use crate::capture::log::Entry;
use crate::capture::{shapes, sql};
use anyhow::Result;
use postgres::Client;

/// The statements of one migration, in order.
#[derive(Debug, PartialEq)]
pub struct Step {
    pub name: String,
    pub statements: Vec<Entry>,
}

/// Cuts the log of a migrate command into migrations. Statements after the last one are left out.
pub fn steps(entries: Vec<Entry>) -> Vec<Step> {
    let (mut out, mut statements): (Vec<Step>, Vec<Entry>) = (vec![], vec![]);
    let (mut open, mut noted, mut running): (bool, Option<String>, Option<String>) = (false, None, None);
    for entry in entries {
        open = sql::in_transaction(&entry.sql, open);
        if let Some(table) = sql::target_table(&entry.sql).filter(|t| shapes::is_migration_table(t)) {
            let insert = sql::first_word(&entry.sql) == "insert";
            match (insert, table.contains("_prisma_migrations")) {
                (true, true) => running = Some(name(&entry)), // Prisma writes the row first, then runs the migration
                (true, false) => noted = Some(name(&entry)),
                (false, true) if entry.sql.contains("finished_at") => noted = running.take(),
                _ => {}
            }
        }
        statements.push(entry);
        // A migration noted inside a transaction only counts once that transaction ends.
        if !open && let Some(name) = noted.take() {
            out.push(Step { name, statements: std::mem::take(&mut statements) });
        }
    }
    out
}

/// `shop.0002_nick` for Django, a version for Rails, the folder name for Prisma.
fn name(insert: &Entry) -> String {
    let row = sql::inserted_row(&insert.sql, &insert.params);
    let get = |column: &str| row.iter().find(|c| c.0 == column).and_then(|c| c.1.clone());
    match (get("app"), get("name")) {
        (Some(app), Some(name)) => format!("{app}.{name}"),
        (_, Some(name)) => name,
        _ => ["migration_name", "migration", "version", "version_num"].iter().find_map(|c| get(c)).or_else(|| row.iter().find_map(|c| c.1.clone())).unwrap_or_else(|| "unknown".into()),
    }
}

#[derive(Debug, Default)]
pub struct Blame {
    /// For each probe, the migration that made it fail the way it fails now. `None` if that cannot be said.
    pub causes: Vec<Option<String>>,
    /// Why nothing can be said, if so.
    pub problem: Option<String>,
}

/// Repeats the migrations one at a time, and tries the probes after each.
/// `replay` and `look` are connections to one more copy of the old schema. `new_schema` is how it should end.
pub fn blame(steps: &[Step], probes: &[Probe], new_schema: &str, replay: &mut Client, look: &mut Client) -> Result<Blame> {
    let mut causes: Vec<Option<String>> = vec![None; probes.len()];
    let mut failures: Vec<Option<String>> = vec![None; probes.len()];
    let mut first_error = None;
    for step in steps {
        let mut open = false;
        for s in &step.statements {
            // The rows of a COPY are not in the log. Later migrations rarely depend on them.
            if sql::first_word(&s.sql) != "copy"
                && let Err(e) = repeat(replay, s, open)
                && first_error.is_none()
            {
                first_error = Some(format!("{} could not be repeated ({})", step.name, Failure::from(&e)?.message));
            }
            open = sql::in_transaction(&s.sql, open);
        }
        let mut side = Side::new(look)?;
        for ((probe, cause), failure) in probes.iter().zip(&mut causes).zip(&mut failures) {
            let now = side.failure(probe)?;
            // A later migration may break the statement in another way. The report shows the last message.
            if now != *failure {
                *cause = now.as_ref().map(|_| step.name.clone());
                *failure = now;
            }
        }
    }
    // Some migrations try things that fail, and some data cannot be repeated. That is fine if the schema is right.
    if Side::new(look)?.fingerprint()? != new_schema {
        let problem = first_error.unwrap_or_else(|| "repeating the migrations one by one gave another schema".into());
        return Ok(Blame { causes: vec![None; probes.len()], problem: Some(problem) });
    }
    Ok(Blame { causes, problem: None })
}

/// Inside a transaction, a statement that fails must not take the others with it.
fn repeat(c: &mut Client, s: &Entry, open: bool) -> Result<(), postgres::Error> {
    if !open || !sql::in_transaction(&s.sql, open) || ["savepoint", "release", "rollback"].contains(&sql::first_word(&s.sql).as_str()) {
        return send(c, s);
    }
    c.batch_execute("savepoint schemagap_step")?;
    let result = send(c, s);
    c.batch_execute(if result.is_ok() { "release schemagap_step" } else { "rollback to savepoint schemagap_step; release schemagap_step" })?;
    result
}

fn send(c: &mut Client, s: &Entry) -> Result<(), postgres::Error> {
    if s.params.is_empty() {
        return c.batch_execute(&s.sql);
    }
    let values: Vec<String> = s.params.iter().map(|p| p.as_deref().map_or("NULL".into(), sql::literal)).collect();
    c.batch_execute(&format!("prepare schemagap_step as {}", s.sql))?;
    let result = c.batch_execute(&format!("execute schemagap_step({})", values.join(", ")));
    // A rollback does not remove prepared statements. In a failed transaction this fails too, and `repeat` cleans up.
    let cleaned = c.batch_execute("deallocate schemagap_step");
    result.and(cleaned)
}

/// Rails notes only a version, such as `20260201000000`. The file name says more: `20260201000000_drop_nick`.
pub fn full_name(version: &str, folders: &[std::path::PathBuf]) -> String {
    let files = folders.iter().filter_map(|f| std::fs::read_dir(f).ok()).flatten().flatten();
    let mut names = files.filter_map(|f| f.path().file_stem().map(|s| s.to_string_lossy().to_string()));
    names.find(|n| n.strip_prefix(version).is_some_and(|rest| rest.starts_with('_'))).unwrap_or_else(|| version.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_completed_from_the_file_name() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("20260201000000_drop_nick.rb"), "").unwrap();
        let folders = [d.path().join("missing"), d.path().to_path_buf()];
        assert_eq!(full_name("20260201000000", &folders), "20260201000000_drop_nick");
        assert_eq!(full_name("2026", &folders), "2026", "only a whole version counts");
        assert_eq!(full_name("shop.0002_a", &folders), "shop.0002_a");
    }

    fn e(sql: &str, params: &[&str]) -> Entry {
        Entry { database: "d".into(), user: "u".into(), session: "s".into(), sql: sql.into(), params: params.iter().map(|p| Some(p.to_string())).collect() }
    }

    fn cut(list: Vec<Entry>) -> Vec<(String, Vec<String>)> {
        steps(list).into_iter().map(|s| (s.name, s.statements.into_iter().map(|e| e.sql).collect())).collect()
    }

    #[test]
    fn django_notes_a_migration_inside_or_after_its_transaction() {
        let note = |app: &str, name: &str| e(&format!("INSERT INTO \"django_migrations\" (\"app\", \"name\", \"applied\") VALUES ('{app}', '{name}', '2026-12-23'::timestamptz) RETURNING \"django_migrations\".\"id\""), &[]);
        let got = cut(vec![e("SELECT 1", &[]), e("BEGIN", &[]), e("ALTER 1", &[]), note("shop", "0002_a"), e("COMMIT", &[]), e("BEGIN", &[]), e("ALTER 2", &[]), e("COMMIT", &[]), note("shop", "0003_b"), e("SELECT 2", &[])]);
        assert_eq!(got.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["shop.0002_a", "shop.0003_b"]);
        assert_eq!(got[0].1.last().unwrap(), "COMMIT");
        assert!(got[1].1.contains(&"ALTER 2".to_string()) && !got[1].1.contains(&"ALTER 1".to_string()));
    }

    #[test]
    fn rails_notes_a_version_as_a_parameter() {
        let got = cut(vec![e("BEGIN", &[]), e("ALTER 1", &[]), e("INSERT INTO \"schema_migrations\" (\"version\") VALUES ($1) RETURNING \"version\"", &["20261223101500"]), e("COMMIT", &[])]);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].0.as_str(), got[0].1.len()), ("20261223101500", 4));
    }

    #[test]
    fn prisma_notes_a_migration_before_it_runs() {
        let start = |name: &str| e("INSERT INTO \"public\".\"_prisma_migrations\" (\"id\",\"checksum\",\"started_at\",\"migration_name\") VALUES ($1,$2,$3,$4)", &["1", "c", "now", name]);
        let done = || e("UPDATE \"public\".\"_prisma_migrations\" SET \"finished_at\" = $1 WHERE \"id\" = $2", &["now", "1"]);
        let steps_done = || e("UPDATE \"public\".\"_prisma_migrations\" SET \"applied_steps_count\" = $1 WHERE \"id\" = $2", &["1", "1"]);
        let got = cut(vec![start("0002_a"), e("ALTER 1; ALTER 2", &[]), steps_done(), done(), start("0003_b"), e("ALTER 3", &[]), steps_done(), done()]);
        assert_eq!(got.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["0002_a", "0003_b"]);
        assert!(got[0].1.contains(&"ALTER 1; ALTER 2".to_string()) && !got[0].1.contains(&"ALTER 3".to_string()));
    }

    #[test]
    fn no_known_table_means_no_steps() {
        assert_eq!(cut(vec![e("ALTER 1", &[]), e("insert into my_own_versions values (1)", &[])]).len(), 0);
    }
}
