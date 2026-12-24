//! Breaks that the team has decided are fine, from `[[accept]]` in the settings file.
use crate::check::Finding;
use anyhow::{Result, bail};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accept {
    /// Name of the migration, as the report shows it.
    pub migration: String,
    pub reason: String,
    /// Last day on which it counts.
    pub expires: toml::value::Datetime,
}

/// Marks findings whose migration is accepted. Returns warnings, for example about dates that have passed.
/// `today` is written as `2026-12-23`.
pub fn apply(list: &[Accept], findings: &mut [Finding], today: &str) -> Result<Vec<String>> {
    let mut warnings = vec![];
    for a in list {
        let name = &a.migration;
        if a.reason.trim().is_empty() {
            bail!("the accepted break for {name} needs a reason");
        }
        let Some(day) = a.expires.date.map(|d| d.to_string()) else { bail!("`expires` for {name} needs a date, such as 2027-01-13") };
        let mut matches = findings.iter_mut().filter(|f| f.migration.as_ref() == Some(name)).peekable();
        if day.as_str() < today {
            // Written year first, so comparing the text compares the dates.
            warnings.push(format!("the accepted break for {name} ended on {day}. Remove it from the settings, or decide again"));
        } else if matches.peek().is_none() {
            warnings.push(format!("the accepted break for {name} matches nothing in this check"));
        } else {
            matches.for_each(|f| f.accepted = Some(format!("{} (until {day})", a.reason.trim())));
        }
    }
    Ok(warnings)
}

/// Today in UTC, as `2026-12-23`.
pub fn today() -> String {
    date(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()))
}

/// Days to a calendar date, with years that start in March so that the leap day comes last.
fn date(seconds: u64) -> String {
    let days = seconds / 86_400 + 719_468; // since 1 March of year 0
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let m = (5 * day_of_year + 2) / 153;
    let (day, month) = (day_of_year - (153 * m + 2) / 5 + 1, if m < 10 { m + 3 } else { m - 9 });
    format!("{:04}-{month:02}-{day:02}", era * 400 + year_of_era + u64::from(month <= 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::Level;
    use crate::project::config::Settings;

    fn list(entries: &str) -> Vec<Accept> {
        Settings::parse(&format!("[commands]\nmigrate='m'\n{entries}")).unwrap().accept
    }

    fn finding(migration: Option<&str>) -> Finding {
        Finding { level: Level::Breaks, code: "42703".into(), message: "m".into(), note: None, sql: "s".into(), count: 1, migration: migration.map(String::from), accepted: None, probe: Default::default() }
    }

    const ONE: &str = "[[accept]]\nmigration = 'shop.0042_drop'\nreason = 'Maintenance window'\nexpires = 2027-01-13";

    #[test]
    fn only_the_named_migration_is_accepted() {
        let mut f = [finding(Some("shop.0042_drop")), finding(Some("shop.0043_drop")), finding(None)];
        assert!(apply(&list(ONE), &mut f, "2026-12-23").unwrap().is_empty());
        assert_eq!(f.iter().map(|f| f.accepted.as_deref()).collect::<Vec<_>>(), [Some("Maintenance window (until 2027-01-13)"), None, None]);
    }

    #[test]
    fn it_ends_after_the_last_day() {
        for (today, accepted, warnings) in [("2027-01-13", true, 0), ("2027-01-14", false, 1)] {
            let mut f = [finding(Some("shop.0042_drop"))];
            let w = apply(&list(ONE), &mut f, today).unwrap();
            assert_eq!((f[0].accepted.is_some(), w.len()), (accepted, warnings), "{today} {w:?}");
        }
    }

    #[test]
    fn an_entry_that_matches_nothing_is_mentioned() {
        let w = apply(&list(ONE), &mut [finding(Some("other"))], "2026-12-23").unwrap();
        assert!(w[0].contains("shop.0042_drop"), "{w:?}");
    }

    #[test]
    fn reason_and_date_are_required() {
        for bad in ["[[accept]]\nmigration='a'\nreason='r'", "[[accept]]\nmigration='a'\nexpires=2027-01-13"] {
            assert!(Settings::parse(&format!("[commands]\nmigrate='m'\n{bad}")).is_err());
        }
        assert!(apply(&list("[[accept]]\nmigration='a'\nreason=' '\nexpires=2027-01-13"), &mut [], "2026-12-23").is_err());
        assert!(apply(&list("[[accept]]\nmigration='a'\nreason='r'\nexpires=10:00:00"), &mut [], "2026-12-23").is_err());
    }

    #[test]
    fn counts_days_correctly() {
        for (seconds, day) in [(0, "1970-01-01"), (951_782_400, "2000-02-29"), (1_798_761_599, "2026-12-31"), (1_798_761_600, "2027-01-01")] {
            assert_eq!(date(seconds), day);
        }
    }
}
