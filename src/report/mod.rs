//! Decides the exit code and writes the report.
pub mod accept;
pub mod fixes;
pub mod github;

use crate::capture::baseline::Manifest;
use crate::check::{Finding, Level, Report};
use std::fmt::Write;

pub const OK: i32 = 0;
pub const BREAKS: i32 = 1;
pub const NOT_ENOUGH_EVIDENCE: i32 = 2;
pub const SETUP_PROBLEM: i32 = 3;

/// How many migrations the framework itself has noted, before and after. `None` if its table is not known.
#[derive(Debug, Clone, Copy)]
pub struct Applied {
    pub before: Option<i64>,
    pub after: Option<i64>,
}

/// The exit code, and a sentence that explains it.
pub fn verdict(r: &Report, applied: Applied, strict: bool, old_tests_failed: bool) -> (i32, String) {
    let count = |level| r.findings.iter().filter(|f| f.level == level && f.accepted.is_none()).count();
    let (breaks, unsure) = (count(Level::Breaks), count(Level::Likely) + count(Level::Warning));
    if breaks > 0 {
        return (BREAKS, format!("The old release would fail on the new schema: {}.", many(breaks, "statement")));
    }
    let accepted = r.findings.iter().filter(|f| f.accepted.is_some()).count();
    if r.checked == 0 {
        return (NOT_ENOUGH_EVIDENCE, "Not enough evidence: no captured statement could be checked.".into());
    }
    if old_tests_failed {
        return (NOT_ENOUGH_EVIDENCE, "Not enough evidence: no break was found, but the old tests failed, so they may not have sent everything. If some old tests can no longer pass, leave them out with `test` under [commands] in schemagap.toml.".into());
    }
    if !r.schema_changed {
        return match (applied.before, applied.after) {
            (Some(a), Some(b)) if a == b => (OK, "No new migrations since the old release, so there was nothing to check.".into()),
            (Some(_), Some(_)) => (OK, "The new migrations did not change the schema, so no captured statement can newly fail because of it.".into()),
            _ => (SETUP_PROBLEM, "Setup problem: the schema is the same before and after. Either there are no new migrations, or the migrate command did not run them.".into()),
        };
    }
    if unsure > 0 {
        let code = if strict { BREAKS } else { OK };
        return (code, format!("No captured statement is certain to fail, but look at the {} above. {COVERS}", many(unsure, "other finding")));
    }
    if accepted > 0 {
        return (OK, format!("Apart from {}, no captured statement newly failed. {COVERS}", many(accepted, "accepted statement")));
    }
    (OK, format!("No captured statement newly failed. {COVERS}"))
}

const COVERS: &str = "This covers only what the old tests ran.";

/// Version of the JSON report. Raise it when a field changes its meaning or disappears.
const JSON_FORMAT: u32 = 1;

pub fn json(m: &Manifest, r: &Report, code: i32, verdict: &str) -> serde_json::Result<String> {
    let mut v = serde_json::to_value(r)?;
    v["format"] = JSON_FORMAT.into();
    v["release"] = m.release.as_str().into();
    v["commit"] = m.commit.as_str().into();
    v["exit_code"] = code.into();
    v["verdict"] = verdict.into();
    v["old_tests_failed"] = m.tests_failed.into();
    serde_json::to_string_pretty(&v)
}

/// Statements shown for one problem.
const SHOWN: usize = 3;
const LONGEST: usize = 240;

pub fn text(m: &Manifest, r: &Report, verdict: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Old release: {} ({})", m.release, m.commit.get(..10).unwrap_or(&m.commit));
    let _ = writeln!(out, "Checked {} of {} captured from its tests.", r.checked, many(r.shapes, "different statement"));

    for (f, list) in groups(r) {
        let _ = writeln!(out, "\n{}  {}: {}", label(f), many(list.len(), "statement"), message(f));
        let _ = writeln!(out, "    migration: {}", f.migration.as_deref().unwrap_or("unknown"));
        if let Some(reason) = &f.accepted {
            let _ = writeln!(out, "    accepted: {reason}");
        }
        if let Some(note) = &f.note {
            let _ = writeln!(out, "    note: {note}");
        }
        for f in list.iter().take(SHOWN) {
            let _ = writeln!(out, "    {}", shorten(&f.sql));
        }
        if list.len() > SHOWN {
            let _ = writeln!(out, "    and {} more", list.len() - SHOWN);
        }
    }

    let fixes = fixes_for(r);
    if !fixes.is_empty() {
        out.push('\n');
    }
    for (code, advice) in fixes {
        let _ = writeln!(out, "fix ({}): {advice}", if code.is_empty() { "WARNING" } else { code });
    }

    let gaps = gaps(m, r);
    if !gaps.is_empty() {
        let _ = writeln!(out, "\nNot checked:");
        for g in gaps {
            let _ = writeln!(out, "  - {g}");
        }
    }
    let _ = writeln!(out, "\n{verdict}");
    out
}

/// Findings that differ only in the statement, together.
fn groups(r: &Report) -> Vec<(&Finding, Vec<&Finding>)> {
    let mut groups: Vec<(&Finding, Vec<&Finding>)> = vec![];
    for f in &r.findings {
        match groups.iter_mut().find(|(g, _)| (g.level, &g.code, &g.message, &g.note, &g.migration, &g.accepted) == (f.level, &f.code, &f.message, &f.note, &f.migration, &f.accepted)) {
            Some((_, list)) => list.push(f),
            None => groups.push((f, vec![f])),
        }
    }
    groups
}

fn label(f: &Finding) -> &'static str {
    match f.level {
        _ if f.accepted.is_some() => "ACCEPTED",
        Level::Breaks => "BREAKS",
        Level::Likely => "LIKELY",
        Level::Warning => "WARNING",
    }
}

fn message(f: &Finding) -> String {
    if f.code.is_empty() { f.message.clone() } else { format!("{} ({})", f.message, f.code) }
}

/// Advice once per kind of problem, not once per statement.
fn fixes_for(r: &Report) -> Vec<(&str, &'static str)> {
    let mut codes: Vec<&str> = r.findings.iter().filter(|f| f.accepted.is_none()).map(|f| f.code.as_str()).collect();
    codes.sort_unstable();
    codes.dedup();
    codes.into_iter().filter_map(|c| Some((c, fixes::advice(c)?))).collect()
}

/// What this check could not judge.
fn gaps(m: &Manifest, r: &Report) -> Vec<String> {
    let mut gaps: Vec<String> = r.not_checked.iter().map(|x| format!("new rule on {x}")).collect();
    if r.updates_without_rows > 0 {
        gaps.push(format!("{} that reached no row, so new rules were not tried on them", many(r.updates_without_rows, "UPDATE")));
    }
    let failed: usize = r.failed_on_old.values().sum();
    if failed > 0 {
        gaps.push(format!("{} that fail on the old schema too", many(failed, "statement")));
    }
    gaps.extend(m.skipped.iter().filter(|(why, _)| !matches!(why.as_str(), "session control" | "schema change")).map(|(why, n)| format!("{n} {why} statements")));
    if m.tests_failed {
        gaps.push("statements that the old tests did not reach: the old tests failed".into());
    }
    if !m.has_values {
        gaps.push("values: this baseline was recorded with --no-values, so broken rules cannot be seen".into());
    }
    gaps
}

fn many(n: usize, thing: &str) -> String {
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

fn shorten(sql: &str) -> String {
    match sql.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}...", &sql[..end]),
        None => sql.into(),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::check::{Finding, Level};
    use std::collections::BTreeMap;

    const NEW: Applied = Applied { before: Some(3), after: Some(5) };

    pub fn finding(level: Level, message: &str, sql: &str) -> Finding {
        Finding { level, code: if level == Level::Warning { "" } else { "42703" }.into(), message: message.into(), note: None, sql: sql.into(), count: 1, migration: None, accepted: None, probe: Default::default() }
    }

    pub fn report(findings: Vec<Finding>) -> Report {
        Report { schema_changed: true, shapes: 10, checked: 9, findings, ..Report::default() }
    }

    pub fn manifest() -> Manifest {
        Manifest { format: 1, release: "v2.3.0".into(), commit: "abc".into(), postgres_image: "p".into(), postgres_version: 17, roles: vec![], tests_failed: false, usable_statements: 99, skipped: BTreeMap::from([("COPY".into(), 6), ("session control".into(), 50), ("schema change".into(), 5000)]), has_values: true }
    }

    #[test]
    fn exit_codes() {
        let code = |r: &Report, a, strict| verdict(r, a, strict, false).0;
        assert_eq!(code(&report(vec![]), NEW, false), OK);
        assert_eq!(code(&report(vec![finding(Level::Breaks, "m", "s")]), NEW, false), BREAKS);
        for level in [Level::Likely, Level::Warning] {
            assert_eq!(code(&report(vec![finding(level, "m", "s")]), NEW, false), OK);
            assert_eq!(code(&report(vec![finding(level, "m", "s")]), NEW, true), BREAKS);
        }
        assert_eq!(code(&Report { checked: 0, ..report(vec![]) }, NEW, false), NOT_ENOUGH_EVIDENCE);
    }

    #[test]
    fn an_unchanged_schema_is_only_fine_when_the_framework_confirms_it() {
        let same = Report { schema_changed: false, ..report(vec![]) };
        let (code, why) = verdict(&same, Applied { before: Some(3), after: Some(3) }, false, false);
        assert!(code == OK && why.contains("No new migrations"), "{why}");
        let (code, why) = verdict(&same, NEW, false, false);
        assert!(code == OK && why.contains("did not change the schema"), "{why}");
        let (code, why) = verdict(&same, Applied { before: None, after: None }, false, false);
        assert!(code == SETUP_PROBLEM && why.contains("migrate command"), "{why}");
    }

    #[test]
    fn never_promises_that_a_deploy_is_safe() {
        let r = report(vec![]);
        let all = text(&manifest(), &r, &verdict(&r, NEW, false, false).1).to_lowercase();
        assert!(all.contains("no captured statement newly failed. this covers only what the old tests ran."), "{all}");
        assert!(!all.contains("safe"));
    }

    #[test]
    fn groups_statements_with_the_same_problem() {
        let f: Vec<_> = (0..5).map(|i| finding(Level::Breaks, "column \"nick\" does not exist", &format!("SELECT {i}"))).collect();
        let t = text(&manifest(), &report(f), "x");
        assert_eq!(t.matches("does not exist").count(), 1, "{t}");
        assert!(t.contains("BREAKS  5") && t.contains("(42703)") && t.contains("and 2 more"), "{t}");
        assert!(t.contains("v2.3.0"));
    }

    #[test]
    fn accepted_breaks_stay_visible_but_do_not_fail() {
        let mut f = finding(Level::Breaks, "m1", "s");
        f.accepted = Some("Maintenance window (until 2027-01-13)".into());
        let r = report(vec![f.clone()]);
        let (code, why) = verdict(&r, NEW, true, false);
        assert_eq!(code, OK);
        let t = text(&manifest(), &r, &why);
        assert!(t.contains("ACCEPTED") && t.contains("Maintenance window (until 2027-01-13)") && t.contains("m1") && why.contains("1 accepted statement"), "{t}");
        let mut other = finding(Level::Breaks, "m2", "s2");
        other.accepted = None;
        assert_eq!(verdict(&report(vec![f, other]), NEW, false, false).0, BREAKS);
    }

    #[test]
    fn says_how_to_fix_it_once() {
        let t = text(&manifest(), &report(vec![finding(Level::Breaks, "column a does not exist", "s1"), finding(Level::Breaks, "column b does not exist", "s2")]), "x");
        assert_eq!(t.matches(crate::report::fixes::advice("42703").unwrap()).count(), 1, "{t}");
        assert!(t.contains("fix (42703):"), "{t}");
    }

    /// Found with Rails 7.1, whose test runner crashed: eight start-up queries are not evidence.
    #[test]
    fn failed_old_tests_are_not_a_pass() {
        let (code, why) = verdict(&report(vec![]), NEW, false, true);
        assert!(code == NOT_ENOUGH_EVIDENCE && why.contains("old tests failed") && why.contains("`test`"), "{why}");
        assert_eq!(verdict(&report(vec![finding(Level::Breaks, "m", "s")]), NEW, false, true).0, BREAKS);
    }

    #[test]
    fn long_statements_are_cut() {
        let t = text(&manifest(), &report(vec![finding(Level::Breaks, "m", &"日".repeat(5000))]), "x");
        assert!(t.chars().count() < 1500);
    }

    #[test]
    fn says_what_was_not_checked() {
        let r = Report { not_checked: vec!["users: UNIQUE (email)".into()], updates_without_rows: 4, failed_on_old: BTreeMap::from([("42P01".into(), 1)]), ..report(vec![]) };
        let t = text(&manifest(), &r, "x");
        for part in ["users: UNIQUE (email)", "6 COPY statements", "4 UPDATE", "1 statement"] {
            assert!(t.contains(part), "{part} missing in {t}");
        }
        assert!(!t.contains("50"), "what tests do to set themselves up is not worth mentioning");
    }
}
