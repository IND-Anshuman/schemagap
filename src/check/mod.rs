//! Tries each captured statement on schema A (old) and schema B (new), and reports what newly fails.
pub mod blame;

use crate::capture::shapes::{Sample, Shape};
use crate::capture::sql;
use anyhow::{Context, Result};
use postgres::{Client, SimpleQueryMessage};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// The captured statement itself fails.
    Breaks,
    /// Fails under an assumption that the note explains.
    Likely,
    /// Still runs, but the result changed.
    Warning,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub level: Level,
    /// Postgres error code, empty for warnings.
    pub code: String,
    pub message: String,
    pub note: Option<String>,
    /// Statement with values removed.
    pub sql: String,
    pub count: u64,
    /// The migration that causes it. `None` if that is unknown.
    pub migration: Option<String>,
    /// Why the team accepts it, if it does.
    pub accepted: Option<String>,
    #[serde(skip)]
    pub probe: Probe,
}

/// Enough to try a finding again later.
#[derive(Debug, Clone, Default)]
pub struct Probe {
    sample: Sample,
    types: Option<Vec<String>>,
    seed: Option<Sample>,
    /// Result columns on the old schema, for findings about a changed result.
    columns: Option<Vec<(String, String)>>,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    /// False when A and B have the same tables, rules and types. Then the new migrations may not have run.
    pub schema_changed: bool,
    pub findings: Vec<Finding>,
    pub shapes: usize,
    pub checked: usize,
    /// Error code on the OLD schema -> number of shapes. These prove nothing and are ignored.
    pub failed_on_old: BTreeMap<String, usize>,
    pub updates_without_rows: usize,
    pub not_checked: Vec<String>,
    /// Fingerprint of the new schema.
    #[serde(skip)]
    pub new_schema: String,
}

const USER_SCHEMAS: &str = "nspname !~ '^pg_' and nspname <> 'information_schema'";

/// Prepares both databases, then tries every statement on both. Both must be throwaway copies.
pub fn check(shapes: &[Shape], a: &mut Client, b: &mut Client) -> Result<Report> {
    let (mut a, mut b) = (Side::new(a)?, Side::new(b)?);
    let new_schema = b.fingerprint()?;
    let mut report = Report { schema_changed: a.fingerprint()? != new_schema, new_schema, shapes: shapes.len(), not_checked: new_rules(&mut a, &mut b)?, ..Report::default() };
    let mut rows: HashMap<String, Vec<&Sample>> = HashMap::new(); // table -> inserts that work on both sides
    let mut updates = vec![];

    for shape in shapes {
        let word = sql::first_word(&shape.samples[0].sql);
        let (mut found, mut works_on_a, mut last_code): (Vec<Finding>, bool, String) = (vec![], false, String::new());
        for sample in &shape.samples {
            let old = match a.run(sample, None, &[])? {
                Ok(ran) => ran,
                Err(e) => {
                    last_code = e.code;
                    continue;
                }
            };
            works_on_a = true;
            let probe = |types: Option<&Vec<String>>, columns| Probe { sample: sample.clone(), types: types.cloned(), seed: None, columns };
            let mut new = b.run(sample, Some(&old.types), &[])?;
            if let (Err(typed), false) = (&new, old.types.is_empty()) {
                // Some drivers name the type of each value, and some let Postgres decide. The log does not say which.
                let untyped = b.run(sample, None, &[])?;
                if untyped.is_ok() {
                    add(&mut found, shape, Level::Likely, typed.clone(), Some("only if your database driver declares parameter types".into()), probe(Some(&old.types), None));
                    new = untyped;
                }
            }
            match new {
                Ok(new) => {
                    if let Some(message) = compare_columns(&old.columns, &new.columns) {
                        add(&mut found, shape, Level::Warning, Failure { code: String::new(), message }, None, probe(None, Some(old.columns.clone())));
                    }
                    if word == "insert" && let Some(t) = sql::target_table(&sample.sql) {
                        rows.entry(plain_name(&t)).or_default().push(sample);
                    }
                }
                Err(e) => {
                    let note = if e.code == "23502" { other_required_columns(&mut a, &mut b, &sample.sql, &e.message)? } else { None };
                    add(&mut found, shape, Level::Breaks, e, note, probe(None, None));
                }
            }
        }
        if works_on_a {
            report.checked += 1;
        } else {
            *report.failed_on_old.entry(last_code).or_default() += 1;
        }
        if works_on_a && word == "update" && found.iter().all(|f| f.level != Level::Breaks) {
            updates.push(shape);
        }
        report.findings.extend(found);
    }

    // The tables are empty, so an UPDATE touched nothing above. Add a row first, and let the UPDATE reach it.
    for shape in updates {
        let table = sql::target_table(&shape.samples[0].sql).map(|t| plain_name(&t)).unwrap_or_default();
        let seeds = rows.get(&table).map(Vec::as_slice).unwrap_or_default();
        let mut reached = false;
        for sample in &shape.samples {
            let (Some(wide), Some(seed)) = (sql::reach_all_rows(&sample.sql), seeds.first()) else { break };
            let wide = Sample { sql: wide, ..sample.clone() };
            let Ok(old) = a.run(&wide, None, &[seed])? else { continue };
            if old.rows == 0 {
                continue;
            }
            reached = true;
            if let Err(e) = b.run(&wide, Some(&old.types), &[seed])? {
                if !report.findings.iter().any(|f| f.sql == sql::without_values(&shape.samples[0].sql) && f.level == Level::Likely) {
                    add(&mut report.findings, shape, Level::Likely, e, Some("seen with a generated row, which the real WHERE might exclude".into()), Probe { sample: wide.clone(), types: Some(old.types.clone()), seed: Some((*seed).clone()), columns: None });
                }
                break;
            }
        }
        if !reached {
            report.updates_without_rows += 1;
        }
    }
    report.findings.sort_by(|x, y| (x.level, &x.message).cmp(&(y.level, &y.message)));
    Ok(report)
}

/// Keeps one finding per level for each shape.
fn add(found: &mut Vec<Finding>, shape: &Shape, level: Level, e: Failure, note: Option<String>, probe: Probe) {
    let sql = sql::without_values(&shape.samples[0].sql);
    if !found.iter().any(|f| f.level == level && f.sql == sql) {
        found.push(Finding { level, code: e.code, message: e.message, note, sql, count: shape.count, migration: None, accepted: None, probe });
    }
}

#[derive(Debug, Clone)]
struct Failure {
    code: String,
    message: String,
}

impl Failure {
    /// The answer from Postgres. Fails if the error is not one, such as a lost connection.
    fn from(e: &postgres::Error) -> Result<Self> {
        let d = e.as_db_error().with_context(|| format!("Postgres did not answer: {e}"))?;
        Ok(Failure { code: d.code().code().to_string(), message: hide_value(d.code().code(), d.message()) })
    }
}

struct Ran {
    types: Vec<String>,
    columns: Vec<(String, String)>,
    rows: u64,
}

/// One of the two databases.
pub struct Side<'a> {
    c: &'a mut Client,
}

impl<'a> Side<'a> {
    pub fn new(c: &'a mut Client) -> Result<Self> {
        // Turning off all triggers also turns off foreign keys, which would fail on empty tables.
        // The project's own triggers are turned on again, because a migration may rely on them.
        c.batch_execute(&format!(
            "set statement_timeout = '2s'; set lock_timeout = '2s'; set client_min_messages = error;
             do $$ declare t regclass; begin
               for t in select c.oid from pg_class c join pg_namespace n on n.oid = relnamespace
                 where relkind in ('r', 'p') and {USER_SCHEMAS} and not exists (select 1 from pg_depend d where d.objid = c.oid and d.deptype = 'e')
               loop
                 execute format('alter table %s disable trigger all', t);
                 execute format('alter table %s enable trigger user', t);
               end loop; end $$"
        ))?;
        Ok(Side { c })
    }

    /// Runs a statement inside a transaction that is always rolled back.
    /// The outer error is a problem of ours, the inner one is the answer from Postgres.
    fn run(&mut self, sample: &Sample, types: Option<&[String]>, seeds: &[&Sample]) -> Result<Result<Ran, Failure>> {
        self.c.batch_execute("begin")?;
        let result = seeds.iter().try_for_each(|s| self.run_open(s, None).map(|_| ())).and_then(|()| self.run_open(sample, types));
        // A rollback does not remove prepared statements, so a failed one would block the next.
        self.c.batch_execute("rollback; deallocate all")?;
        match result {
            Ok(ran) => Ok(Ok(ran)),
            Err(e) => Ok(Err(Failure::from(&e)?)),
        }
    }

    /// How this statement fails now, or how its result differs. `None` if all is well.
    fn failure(&mut self, p: &Probe) -> Result<Option<String>> {
        let seeds: Vec<&Sample> = p.seed.iter().collect();
        Ok(match self.run(&p.sample, p.types.as_deref(), &seeds)? {
            Ok(ran) => p.columns.as_ref().and_then(|old| compare_columns(old, &ran.columns)),
            Err(e) => Some(e.message),
        })
    }

    fn run_open(&mut self, sample: &Sample, types: Option<&[String]>) -> Result<Ran, postgres::Error> {
        if let Some(path) = &sample.search_path {
            self.c.batch_execute(&format!("set local search_path to {path}"))?;
        }
        let (mut used, mut statement) = (vec![], sample.sql.clone());
        let parameters = sql::has_params(&sample.sql);
        if parameters {
            let declared = types.filter(|t| !t.is_empty()).map(|t| format!("({})", t.join(", "))).unwrap_or_default();
            self.c.batch_execute(&format!("prepare schemagap_check{declared} as {}", sample.sql))?;
            used = self.c.query_one("select parameter_types::text[] from pg_prepared_statements where name = 'schemagap_check'", &[])?.get(0);
            if sample.params.is_empty() {
                // A baseline without values: Postgres can still look up every table and column.
                let columns = columns_of(&self.c.prepare(&sample.sql)?);
                return Ok(Ran { types: used, columns, rows: 0 });
            }
            let values: Vec<String> = sample.params.iter().map(|p| p.as_deref().map_or("NULL".into(), sql::literal)).collect();
            statement = format!("execute schemagap_check({})", values.join(", "));
        }
        let result = self.run_text(&statement);
        if parameters && result.is_ok() {
            self.c.batch_execute("deallocate schemagap_check")?;
        }
        result.map(|(columns, rows)| Ran { types: used, columns, rows })
    }

    fn run_text(&mut self, statement: &str) -> Result<(Vec<(String, String)>, u64), postgres::Error> {
        let columns = columns_of(&self.c.prepare(statement)?);
        let rows = self.c.simple_query(statement)?.iter().map(|m| if let SimpleQueryMessage::CommandComplete(n) = m { *n } else { 0 }).sum();
        Ok((columns, rows))
    }

    /// Changes when any column, rule, index, trigger, view, enum or function changes.
    fn fingerprint(&mut self) -> Result<String> {
        let q = format!(
            "with s as (select oid from pg_namespace where {USER_SCHEMAS})
             select coalesce(md5(string_agg(x, '|' order by x)), '') from (
               select attrelid::regclass::text || attname || format_type(atttypid, atttypmod) || attnotnull || attgenerated::text || coalesce(pg_get_expr(adbin, adrelid), '') x
                 from pg_attribute join pg_class c on c.oid = attrelid left join pg_attrdef on adrelid = attrelid and adnum = attnum
                 where relkind in ('r', 'p', 'v', 'm', 'f') and attnum > 0 and not attisdropped and relnamespace in (select oid from s)
               union all select conrelid::regclass::text || conname || pg_get_constraintdef(oid) from pg_constraint where connamespace in (select oid from s)
               union all select pg_get_indexdef(indexrelid) from pg_index join pg_class c on c.oid = indexrelid where relnamespace in (select oid from s)
               union all select pg_get_triggerdef(oid) from pg_trigger where not tgisinternal
               union all select c.oid::regclass::text || pg_get_viewdef(c.oid) from pg_class c where relkind in ('v', 'm') and relnamespace in (select oid from s)
               union all select enumtypid::regtype::text || enumlabel || enumsortorder from pg_enum
               union all select proname || md5(prosrc) || proargtypes::text from pg_proc where pronamespace in (select oid from s)
               union all select polrelid::regclass::text || polname from pg_policy) q"
        );
        Ok(self.c.query_one(&q, &[])?.get(0))
    }

    fn strings(&mut self, q: &str) -> Result<Vec<String>> {
        Ok(self.c.query(q, &[])?.iter().map(|r| r.get(0)).collect())
    }
}

fn columns_of(s: &postgres::Statement) -> Vec<(String, String)> {
    s.columns().iter().map(|c| (c.name().to_string(), c.type_().name().to_string())).collect()
}

/// Errors about data (class 22) end with the value itself: `invalid input value for enum mood: "sad"`.
fn hide_value(code: &str, message: &str) -> String {
    match message.split_once(": \"") {
        Some((start, _)) if code.starts_with("22") => format!("{start}: \"?\""),
        _ => message.to_string(),
    }
}

/// Rules that this check cannot judge.
fn new_rules(a: &mut Side, b: &mut Side) -> Result<Vec<String>> {
    let q = format!(
        "with s as (select oid from pg_namespace where {USER_SCHEMAS})
         select conrelid::regclass::text || ': ' || pg_get_constraintdef(oid) from pg_constraint where contype in ('u', 'x', 'f') and connamespace in (select oid from s) and conparentid = 0
         union select indrelid::regclass::text || ': ' || pg_get_indexdef(indexrelid) from pg_index join pg_class c on c.oid = indexrelid
           where indisunique and not indisprimary and relnamespace in (select oid from s) and not exists (select 1 from pg_constraint where conindid = indexrelid)
         union select polrelid::regclass::text || ': row-level security policy ' || polname from pg_policy order by 1"
    );
    let before = a.strings(&q)?;
    let old_tables = a.strings("select oid::regclass::text from pg_class where relkind in ('r', 'p')")?;
    let known = |t: &str| old_tables.iter().any(|o| o == t);
    let mut out = vec![];
    for rule in b.strings(&q)?.into_iter().filter(|r| !before.contains(r)) {
        let table = rule.split(": ").next().unwrap_or_default();
        let target = rule.split_once(" REFERENCES ").and_then(|(_, t)| t.split('(').next()).unwrap_or_default();
        if known(target) {
            // Also for a new table: once new code has filled it, old code may be unable to delete the row it points at.
            out.push(format!("{rule} (old code may fail to delete from {target})"));
        } else if known(table) {
            out.push(rule);
        }
    }
    Ok(out)
}

/// Postgres names only the first missing column of an INSERT. This names the others.
fn other_required_columns(a: &mut Side, b: &mut Side, insert: &str, message: &str) -> Result<Option<String>> {
    let Some(table) = sql::target_table(insert) else { return Ok(None) };
    let q = "select attname::text from pg_attribute where attrelid = to_regclass($1) and attnum > 0 and not attisdropped and ($2 or (attnotnull and not atthasdef and attidentity = ''))";
    let names = |side: &mut Side, all: bool| -> Result<Vec<String>> { Ok(side.c.query(q, &[&table, &all])?.iter().map(|r| r.get(0)).collect()) };
    let old = names(a, true)?;
    let others: Vec<String> = names(b, false)?.into_iter().filter(|c| !old.contains(c) && !message.contains(&format!("\"{c}\""))).collect();
    Ok(if others.is_empty() || old.is_empty() { None } else { Some(format!("also new and required: {}", others.join(", "))) })
}

fn compare_columns(old: &[(String, String)], new: &[(String, String)]) -> Option<String> {
    let (mut gone, mut changed, mut left) = (vec![], vec![], new.iter().collect::<Vec<_>>());
    for (name, old_type) in old {
        // A join may return several columns with one name. Match the first with the first, the second with the second.
        match left.iter().position(|n| n.0 == *name).map(|i| left.remove(i)) {
            None => gone.push(name.as_str()),
            Some((_, new_type)) if new_type != old_type => changed.push(format!("{name} ({old_type} to {new_type})")),
            Some(_) => {}
        }
    }
    let mut parts = vec![];
    if !gone.is_empty() {
        parts.push(format!("result no longer has: {}", gone.join(", ")));
    }
    if !changed.is_empty() {
        parts.push(format!("result type changed: {}", changed.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// `"public"."User"` and `User` written with quotes are the same table here.
fn plain_name(written: &str) -> String {
    let last = written.rsplit('.').next().unwrap_or(written);
    if last.starts_with('"') { last.trim_matches('"').to_string() } else { last.to_lowercase() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|c| (c.0.into(), c.1.into())).collect()
    }

    /// Found on a real project: joins return several columns called `id`.
    #[test]
    fn columns_with_the_same_name_are_not_mixed_up() {
        let old = columns(&[("id", "uuid"), ("name", "text"), ("id", "int8")]);
        assert_eq!(compare_columns(&old, &old), None);
        let new = columns(&[("id", "uuid"), ("name", "text"), ("id", "text")]);
        assert_eq!(compare_columns(&old, &new).unwrap(), "result type changed: id (int8 to text)");
        assert_eq!(compare_columns(&old, &columns(&[("id", "uuid"), ("name", "text")])).unwrap(), "result no longer has: id");
    }

    #[test]
    fn new_columns_and_another_order_are_fine() {
        let new = columns(&[("extra", "text"), ("b", "text"), ("a", "int4")]);
        assert_eq!(compare_columns(&columns(&[("a", "int4"), ("b", "text")]), &new), None);
    }
}
