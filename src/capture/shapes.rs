//! Turns a long log into a short list of different statements ("shapes"), with a few real values for each.
use crate::capture::{log, sql};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Most value sets kept for one shape.
pub const MAX_SAMPLES: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub sql: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shape {
    pub id: String,
    pub count: u64,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Captured {
    pub shapes: Vec<Shape>,
    pub usable: u64,
    /// Reason -> how many statements were left out because of it.
    pub skipped: BTreeMap<String, u64>,
    pub unreadable_lines: u64,
    /// Forgotten, because they filled a new test database.
    pub sent_by_migrations: u64,
}

/// Tables where migration tools note what they have applied. A write to one means "still migrating".
pub const MIGRATION_TABLES: &[&str] = &["django_migrations", "schema_migrations", "_prisma_migrations", "__drizzle_migrations", "alembic_version", "flyway_schema_history", "migrations", "knex_migrations", "_sqlx_migrations", "__EFMigrationsHistory", "goose_db_version"];

/// One shape while collecting. The samples are keyed by where the statement sends NULL.
struct Draft {
    order: usize,
    count: u64,
    samples: BTreeMap<(usize, String), Sample>,
}

/// Collects the statements of one database user.
pub struct Collector {
    user: String,
    drafts: HashMap<String, HashMap<String, Draft>>, // database -> shape key -> draft
    search_path: HashMap<String, String>,            // session -> search_path
    order: usize,
    skipped: BTreeMap<String, u64>,
    unreadable_lines: u64,
    old_migrations: usize,
    being_filled: HashMap<String, usize>, // new database -> migrations noted so far
    sent_by_migrations: u64,
}

impl Collector {
    /// `old_migrations`: how many migrations the old release has. A test database that notes more than that
    /// is no longer being set up: a test is running migrations.
    pub fn new(user: &str, old_migrations: usize) -> Self {
        Collector { old_migrations, being_filled: HashMap::new(), sent_by_migrations: 0, user: user.into(), drafts: HashMap::new(), search_path: HashMap::new(), order: 0, skipped: BTreeMap::new(), unreadable_lines: 0 }
    }

    pub fn add_line(&mut self, line: &str) {
        let e = match log::read_line(line) {
            Ok(Some(e)) => e,
            Ok(None) => return,
            Err(_) => {
                self.unreadable_lines += 1;
                return;
            }
        };
        if e.user != self.user {
            return;
        }
        let word = sql::first_word(&e.sql);
        if let Some(reason) = why_skip(&word) {
            if word == "set" {
                self.note_search_path(&e.session, &e.sql);
            } else if word == "create" && sql::created_table(&e.sql).is_some_and(|t| is_migration_table(&t)) {
                self.being_filled.insert(e.database.clone(), 0);
            }
            *self.skipped.entry(reason).or_default() += 1;
            return;
        }
        if word == "insert" && sql::target_table(&e.sql).is_some_and(|t| is_migration_table(&t)) {
            // While a new test database is being filled, nothing so far came from the application.
            if let Some(n) = self.being_filled.get_mut(&e.database).filter(|n| **n < self.old_migrations) {
                *n += 1;
                let forgotten = self.drafts.remove(&e.database).unwrap_or_default();
                self.sent_by_migrations += forgotten.values().map(|d| d.count).sum::<u64>();
            }
            return;
        }
        let search_path = self.search_path.get(&e.session).cloned();
        let id = match &search_path {
            Some(p) => format!("{} [search_path {p}]", sql::key(&e.sql, false)),
            None => sql::key(&e.sql, false),
        };
        let nulls: String = e.params.iter().map(|p| if p.is_none() { 'N' } else { 'v' }).collect();
        let pattern = sql::key(&e.sql, true) + &nulls;
        self.order += 1;
        let order = self.order;
        let draft = self.drafts.entry(e.database).or_default().entry(id).or_insert(Draft { order, count: 0, samples: BTreeMap::new() });
        draft.count += 1;
        draft.keep(order, pattern, Sample { sql: e.sql, params: e.params, search_path });
    }

    fn note_search_path(&mut self, session: &str, statement: &str) {
        let plain = statement.trim().trim_end_matches(';');
        let lower = plain.to_lowercase();
        let Some(at) = lower.find("search_path") else { return };
        let value = plain[at + "search_path".len()..].trim_start();
        let value = value.strip_prefix('=').or_else(|| value.get(..2).filter(|v| v.eq_ignore_ascii_case("to")).map(|_| &value[2..]));
        if let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) {
            if v.eq_ignore_ascii_case("default") {
                self.search_path.remove(session);
            } else {
                self.search_path.insert(session.into(), v.into());
            }
        }
    }

    pub fn finish(self) -> Captured {
        let mut merged: HashMap<String, Draft> = HashMap::new();
        for (id, draft) in self.drafts.into_values().flatten() {
            let m = merged.entry(id).or_insert(Draft { order: draft.order, count: 0, samples: BTreeMap::new() });
            m.count += draft.count;
            m.order = m.order.min(draft.order);
            for ((order, pattern), sample) in draft.samples {
                m.keep(order, pattern, sample);
            }
        }
        let mut list: Vec<(String, Draft)> = merged.into_iter().collect();
        list.sort_by_key(|(_, d)| d.order);
        let shapes: Vec<Shape> = list.into_iter().map(|(id, d)| Shape { id, count: d.count, samples: d.samples.into_values().collect() }).collect();
        Captured { usable: shapes.iter().map(|s| s.count).sum(), shapes, skipped: self.skipped, unreadable_lines: self.unreadable_lines, sent_by_migrations: self.sent_by_migrations }
    }
}

impl Draft {
    /// Keeps the longest values for each NULL pattern, and at most `MAX_SAMPLES` patterns.
    fn keep(&mut self, order: usize, pattern: String, sample: Sample) {
        let size = |s: &Sample| s.sql.len() + s.params.iter().flatten().map(String::len).sum::<usize>();
        if let Some((_, old)) = self.samples.iter_mut().find(|(k, _)| k.1 == pattern) {
            if size(&sample) > size(old) {
                *old = sample;
            }
        } else if self.samples.len() < MAX_SAMPLES {
            self.samples.insert((order, pattern), sample);
        }
    }
}

pub fn is_migration_table(written: &str) -> bool {
    let name = written.rsplit('.').next().unwrap_or(written).trim_matches('"');
    MIGRATION_TABLES.iter().any(|t| t.eq_ignore_ascii_case(name))
}

/// `None` for statements that can be checked.
fn why_skip(first_word: &str) -> Option<String> {
    Some(match first_word {
        "select" | "insert" | "update" | "delete" | "with" | "merge" | "values" | "table" => return None,
        "begin" | "start" | "commit" | "end" | "abort" | "rollback" | "savepoint" | "release" | "set" | "reset" | "show" | "discard" | "deallocate" | "prepare" | "listen"
        | "unlisten" | "notify" | "lock" | "analyze" | "vacuum" | "checkpoint" => "session control".into(),
        "create" | "alter" | "drop" | "truncate" | "comment" | "grant" | "revoke" | "reindex" | "refresh" | "do" | "cluster" | "security" => "schema change".into(),
        "declare" | "fetch" | "close" | "move" => "cursor".into(),
        "" => "empty".into(),
        other => other.to_uppercase(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(lines: &[(&str, &str, Option<&str>)]) -> Captured {
        let mut c = Collector::new("app", 2);
        for (db, sql, detail) in lines {
            let kind = if detail.is_some() { "execute <unnamed>" } else { "statement" };
            let mut v = serde_json::json!({"user": "app", "dbname": db, "session_id": "s1", "message": format!("duration: 0.1 ms  {kind}: {sql}")});
            if let Some(d) = detail {
                v["detail"] = format!("Parameters: {d}").into();
            }
            c.add_line(&v.to_string());
        }
        c.finish()
    }

    #[test]
    fn inlined_values_and_list_lengths_are_one_shape() {
        let c = collect(&[
            ("t", "SELECT a FROM t WHERE id IN (1, 2) AND n = 'it''s'", None),
            ("t", "SELECT a FROM t WHERE id IN (3) AND n = 'x'", None),
            ("t", "SELECT a FROM t WHERE id IN (4,5,6)  AND n = E'\\'q'", None),
        ]);
        assert_eq!(c.shapes.len(), 1);
        assert_eq!((c.shapes[0].count, c.usable), (3, 3));
    }

    #[test]
    fn different_columns_are_different_shapes() {
        assert_eq!(collect(&[("t", "SELECT a FROM t", None), ("t", "SELECT b FROM t", None)]).shapes.len(), 2);
    }

    #[test]
    fn keeps_one_value_set_per_null_pattern_and_the_longest_of_each() {
        let q = "update t set a=$1 where id=$2";
        let c = collect(&[("t", q, Some("$1 = 'x', $2 = '1'")), ("t", q, Some("$1 = NULL, $2 = '1'")), ("t", q, Some("$1 = 'longer', $2 = '1'")), ("t", q, Some("$1 = 'y', $2 = '1'"))]);
        let firsts: Vec<_> = c.shapes[0].samples.iter().map(|s| s.params[0].as_deref()).collect();
        assert_eq!(firsts, vec![Some("longer"), None]);
    }

    #[test]
    fn an_inlined_null_is_kept_as_its_own_value_set() {
        let c = collect(&[("t", "UPDATE t SET a = 'x' WHERE id = 1", None), ("t", "UPDATE t SET a = NULL WHERE id = 1", None)]);
        assert_eq!((c.shapes.len(), c.shapes[0].samples.len()), (1, 2));
    }

    #[test]
    fn never_keeps_more_than_five_value_sets() {
        let q = "insert into t values ($1,$2,$3)";
        let lines: Vec<String> = (0..8).map(|i| (0..3).map(|b| if i >> b & 1 == 1 { format!("${} = NULL", b + 1) } else { format!("${} = 'v'", b + 1) }).collect::<Vec<_>>().join(", ")).collect();
        let c = collect(&lines.iter().map(|d| ("t", q, Some(d.as_str()))).collect::<Vec<_>>());
        assert_eq!((c.shapes[0].count, c.shapes[0].samples.len()), (8, MAX_SAMPLES));
    }

    #[test]
    fn counts_what_it_leaves_out() {
        let c = collect(&[("t", "BEGIN", None), ("t", "SAVEPOINT \"s1\"", None), ("t", "CREATE TABLE x (a int)", None), ("t", "COPY t FROM STDIN", None), ("t", "DECLARE c CURSOR FOR SELECT 1", None)]);
        assert_eq!(c.shapes.len(), 0);
        assert_eq!(c.skipped, BTreeMap::from([("session control".into(), 2), ("schema change".into(), 1), ("COPY".into(), 1), ("cursor".into(), 1)]));
    }

    #[test]
    fn forgets_what_a_new_test_database_was_filled_with() {
        for (table, book) in [("\"django_migrations\"", "INSERT INTO \"django_migrations\" (\"app\") VALUES ('x')"), ("if not exists public._prisma_migrations", "insert into public._prisma_migrations (id) values ('1')")] {
            let create = format!("CREATE TABLE {table} (id int)");
            let c = collect(&[("t", &create, None), ("t", "INSERT INTO cities VALUES (1)", None), ("other", "SELECT 1", None), ("t", book, None), ("t", "INSERT INTO cities VALUES (2)", None), ("t", book, None), ("t", "SELECT a FROM t", None)]);
            assert_eq!(c.shapes.len(), 2, "{book}");
            assert!(c.shapes.iter().all(|s| !s.samples[0].sql.contains("cities")));
            assert_eq!(c.sent_by_migrations, 2);
        }
    }

    /// Found on a real project, where tests that run a migration removed half of the evidence.
    #[test]
    fn a_test_that_runs_a_migration_does_not_erase_the_tests_before_it() {
        let book = "INSERT INTO \"django_migrations\" (\"app\") VALUES ('x')";
        // A new database: two old migrations (see `collect`), then tests, then a test that migrates again.
        let c = collect(&[("t", "CREATE TABLE django_migrations (id int)", None), ("t", book, None), ("t", book, None), ("t", "SELECT a FROM t", None), ("t", book, None), ("t", "SELECT b FROM t", None)]);
        assert_eq!((c.shapes.len(), c.sent_by_migrations), (2, 0));
        // A database that was migrated or copied before the tests started.
        let c = collect(&[("t", "SELECT a FROM t", None), ("t", book, None), ("t", "SELECT b FROM t", None)]);
        assert_eq!((c.shapes.len(), c.sent_by_migrations), (2, 0));
    }

    #[test]
    fn ignores_other_users() {
        let mut c = Collector::new("app", 0);
        c.add_line(r#"{"user":"postgres","dbname":"t","session_id":"s","message":"duration: 0.1 ms  statement: SELECT 1"}"#);
        assert_eq!(c.finish().shapes.len(), 0);
    }

    #[test]
    fn remembers_search_path_per_session() {
        let c = collect(&[("t", "SET search_path TO tenant_a, public", None), ("t", "SELECT a FROM t", None), ("t", "SET search_path = tenant_b", None), ("t", "SELECT a FROM t", None)]);
        let paths: Vec<_> = c.shapes.iter().map(|s| s.samples[0].search_path.clone().unwrap()).collect();
        assert_eq!(paths, vec!["tenant_a, public", "tenant_b"]);
    }

    #[test]
    fn comments_do_not_hide_or_split_statements() {
        let c = collect(&[("t", "/* trace=1 */ SELECT a FROM t -- one", None), ("t", "SELECT a FROM t /*trace=2*/", None)]);
        assert_eq!(c.shapes.len(), 1);
    }

    #[test]
    fn counts_unreadable_lines() {
        let mut c = Collector::new("app", 0);
        c.add_line("{\"broken");
        assert_eq!(c.finish().unreadable_lines, 1);
    }
}
