//! The report for GitHub Actions: a job summary in Markdown, and annotations on the migration files.
use super::{SHOWN, fixes_for, gaps, groups, label, many, message, shorten};
use crate::capture::baseline::Manifest;
use crate::check::{Level, Report};
use std::fmt::Write;

/// GitHub drops a summary above 1 MiB completely.
const MOST_PROBLEMS: usize = 100;

pub fn summary(m: &Manifest, r: &Report, verdict: &str) -> String {
    let mut out = String::from("## schemagap\n\n");
    let _ = writeln!(out, "**{verdict}**\n");
    let _ = writeln!(out, "Old release: {} ({}). Checked {} of {} captured from its tests.", code(&m.release), code(m.commit.get(..10).unwrap_or(&m.commit)), r.checked, many(r.shapes, "different statement"));
    let groups = groups(r);
    for (f, list) in groups.iter().take(MOST_PROBLEMS) {
        let _ = writeln!(out, "\n### {}: {}\n\n{}\n", label(f), many(list.len(), "statement"), code(&message(f)));
        let _ = writeln!(out, "- Migration: {}", f.migration.as_deref().map_or("unknown".into(), code));
        if let Some(reason) = &f.accepted {
            let _ = writeln!(out, "- Accepted: {}", code(reason));
        }
        if let Some(note) = &f.note {
            let _ = writeln!(out, "- Note: {}", code(note));
        }
        let statements: Vec<String> = list.iter().take(SHOWN).map(|f| shorten(&f.sql)).collect();
        let statements = statements.join("\n");
        let fence = "`".repeat(longest_run(&statements).max(2) + 1);
        let _ = writeln!(out, "\n{fence}sql\n{statements}\n{fence}");
        if list.len() > SHOWN {
            let _ = writeln!(out, "\nand {} more", list.len() - SHOWN);
        }
    }
    if groups.len() > MOST_PROBLEMS {
        let _ = writeln!(out, "\nand {} more problems. The log of this step has them all.", groups.len() - MOST_PROBLEMS);
    }
    let fixes = fixes_for(r);
    if !fixes.is_empty() {
        out.push_str("\n### How to fix it\n\n");
    }
    for (code, advice) in fixes {
        let _ = writeln!(out, "- **{}**: {advice}", if code.is_empty() { "WARNING" } else { code });
    }
    let gaps = gaps(m, r);
    if !gaps.is_empty() {
        out.push_str("\n<details><summary>Not checked</summary>\n\n");
        for g in gaps.iter().take(MOST_PROBLEMS) {
            let _ = writeln!(out, "- {}", code(g));
        }
        out.push_str("\n</details>\n");
    }
    out
}

/// One line for each migration that causes something. GitHub shows it at the file in the pull request.
/// `files` are the paths of all files in the repository.
pub fn annotations(r: &Report, files: &[String]) -> String {
    let mut found: Vec<(Level, Option<&str>, Vec<String>)> = vec![];
    for (f, list) in groups(r).into_iter().filter(|(f, _)| f.accepted.is_none()) {
        let line = format!("{} of the old release: {}", many(list.len(), "statement"), message(f));
        match found.iter_mut().find(|x| (x.0, x.1) == (f.level, f.migration.as_deref())) {
            Some((_, _, lines)) => lines.push(line),
            None => found.push((f.level, f.migration.as_deref(), vec![line])),
        }
    }
    let mut out = String::new();
    for (level, migration, lines) in found {
        let (kind, title) = match level {
            Level::Breaks => ("error", "schemagap found a break of the old release"),
            Level::Likely => ("warning", "schemagap found a likely break of the old release"),
            Level::Warning => ("warning", "schemagap found a changed result in the old release"),
        };
        let place = migration.and_then(|m| file_of(m, files)).map(|f| format!("file={},line=1,", property(f))).unwrap_or_default();
        let name = migration.map(|m| format!("{m}\n")).unwrap_or_default();
        let _ = writeln!(out, "::{kind} {place}title={}::{}", property(title), data(&format!("{name}{}", lines.join("\n"))));
    }
    out
}

/// The file of a migration: the name itself, `NAME.py`, `NAME.rb` or `NAME/migration.sql`. `None` if it is not clear which.
fn file_of<'a>(migration: &str, files: &'a [String]) -> Option<&'a String> {
    // Django puts the app in front, `shop.0002_drop_nick`. The name of a migration has no dot.
    let (app, name) = migration.split_once('.').map_or((None, migration), |(a, n)| (Some(a), n));
    let fits = |path: &&String| {
        let mut parts = path.rsplit('/');
        let file = parts.next().unwrap_or_default();
        file == migration || file.split('.').next() == Some(name) || (file == "migration.sql" && parts.next() == Some(name))
    };
    let all: Vec<&String> = files.iter().filter(fits).collect();
    let in_app: Vec<&String> = all.iter().copied().filter(|f| f.split('/').any(|p| Some(p) == app)).collect();
    match (&in_app[..], &all[..]) {
        ([one], _) | ([], [one]) => Some(one),
        _ => None,
    }
}

/// Text from the project as inline code, so that nothing in it counts as Markdown or HTML.
fn code(text: &str) -> String {
    let marks = "`".repeat(longest_run(text) + 1);
    let text = text.replace(['\r', '\n'], " ");
    if marks.len() == 1 { format!("`{text}`") } else { format!("{marks} {text} {marks}") }
}

/// The largest number of backticks in a row.
fn longest_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// GitHub's own rules for the text of a workflow command.
fn data(text: &str) -> String {
    text.replace('%', "%25").replace('\r', "%0D").replace('\n', "%0A")
}

fn property(text: &str) -> String {
    data(text).replace(':', "%3A").replace(',', "%2C")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Finding, Level};
    use crate::report::tests::{finding, manifest, report};

    fn caused(level: Level, message: &str, migration: Option<&str>) -> Finding {
        Finding { migration: migration.map(String::from), ..finding(level, message, "SELECT nick FROM users WHERE id = ?") }
    }

    #[test]
    fn the_summary_says_what_breaks_and_how_to_fix_it() {
        let r = report(vec![caused(Level::Breaks, "column \"nick\" does not exist", Some("shop.0002_drop_nick"))]);
        let t = summary(&manifest(), &r, "The old release would fail on the new schema: 1 statement.");
        for part in ["v2.3.0", "would fail on the new schema", "BREAKS", "column \"nick\" does not exist", "shop.0002_drop_nick", "SELECT nick FROM users", "Keep the old column", "6 COPY statements"] {
            assert!(t.contains(part), "{part} missing in {t}");
        }
        assert!(!t.to_lowercase().contains("safe"));
    }

    #[test]
    fn text_from_the_project_cannot_leave_its_place_in_the_summary() {
        let mut f = caused(Level::Breaks, "column \"a`b<img src=x>\" does not exist", Some("0002_x"));
        f.sql = "select '```\n# hello'".into();
        let t = summary(&manifest(), &report(vec![f]), "x");
        assert!(t.contains("`` column \"a`b<img src=x>\" does not exist (42703) ``"), "{t}");
        assert!(t.contains("\n````sql\n"), "the fence must be longer than the one in the statement: {t}");
    }

    #[test]
    fn the_summary_stays_below_the_limit_of_github() {
        let many = (0..5000).map(|i| caused(Level::Breaks, &format!("column c{i} {} does not exist", "x".repeat(300)), None)).collect();
        let t = summary(&manifest(), &report(many), "The verdict.");
        assert!(t.len() < 1_000_000 && t.contains("The verdict.") && t.contains("more problems"), "{}", t.len());
    }

    #[test]
    fn annotations_point_at_the_migration_file() {
        let files: Vec<String> = ["server/shop/migrations/0002_drop_nick.py", "server/users/migrations/0002_drop_nick.py", "db/migrate/20260201000000_drop_nick.rb", "prisma/migrations/0003_total/migration.sql", "README.md", "sql/3.sql"].map(String::from).to_vec();
        let of = |m: Option<&str>| annotations(&report(vec![caused(Level::Breaks, "gone", m)]), &files);
        assert!(of(Some("shop.0002_drop_nick")).starts_with("::error file=server/shop/migrations/0002_drop_nick.py,line=1,title=schemagap"), "{}", of(Some("shop.0002_drop_nick")));
        assert!(of(Some("20260201000000_drop_nick")).contains("file=db/migrate/20260201000000_drop_nick.rb,"));
        assert!(of(Some("0003_total")).contains("file=prisma/migrations/0003_total/migration.sql,"));
        assert!(of(Some("3.sql")).contains("file=sql/3.sql,"), "some tools note the whole file name");
        // Two files fit, or none: still an annotation, but it must not point at the wrong file.
        for unclear in [Some("other.0002_drop_nick"), Some("0009_missing"), None] {
            let t = of(unclear);
            assert!(t.starts_with("::error title=schemagap") && !t.contains("file="), "{t}");
        }
    }

    #[test]
    fn one_annotation_for_each_migration_and_level() {
        let r = report(vec![caused(Level::Breaks, "a", Some("m1")), caused(Level::Breaks, "b", Some("m1")), caused(Level::Warning, "c", Some("m1")), caused(Level::Breaks, "d", Some("m2"))]);
        let t = annotations(&r, &[]);
        assert_eq!(t.lines().count(), 3, "{t}");
        assert_eq!((t.matches("::error ").count(), t.matches("::warning ").count()), (2, 1), "{t}");
        assert!(t.lines().next().unwrap().contains(": a (42703)%0A1 statement of the old release: b (42703)"), "{t}");
    }

    #[test]
    fn accepted_breaks_are_not_annotated() {
        let f = Finding { accepted: Some("Fine".into()), ..caused(Level::Breaks, "a", Some("m1")) };
        assert_eq!(annotations(&report(vec![f]), &[]), "");
    }

    #[test]
    fn text_in_annotations_cannot_start_a_command() {
        let f = caused(Level::Breaks, "100%\r\n::error::x", Some("m1"));
        let t = annotations(&report(vec![f]), &["a,b:c/m1.sql".to_string()]);
        assert_eq!(t.lines().count(), 1, "{t}");
        assert!(t.contains("file=a%2Cb%3Ac/m1.sql,") && t.contains("100%25%0D%0A::error::x"), "{t}");
    }
}
