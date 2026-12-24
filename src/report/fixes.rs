//! What to do about each kind of break. The words follow the "expand, then contract" way of changing a schema:
//! first add what the new code needs, deploy, and only later remove what the old code needs.

/// `None` for errors without good general advice.
pub fn advice(code: &str) -> Option<&'static str> {
    Some(match code {
        "42703" => "Keep the old column in this release. First deploy code that no longer uses it, then drop it in the next release. For a rename, add the new column, fill both, and drop the old one later.",
        "42P01" => "Keep the old table in this release. Drop or rename it in the next release, when no running code uses it. For a rename, a view with the old name can fill the gap.",
        "23502" => "Give the column a default in the database, or let it be empty for now. Make it required in the next release, when all running code fills it. A default in the code only is not enough.",
        "23514" => "The old code still writes values that the new rule forbids. First deploy code that respects the rule, then add the rule in the next release.",
        "22001" => "The old code still writes longer values. Keep the old length until code that limits it is deployed, then make the column shorter.",
        "22003" => "The old code still writes numbers that the new type cannot hold. Keep the wider type until the code no longer sends them.",
        "22P02" => "The old code sends a value that the new type does not know. For an enum, add the new value next to the old one, and remove the old one in a later release.",
        "42804" | "42883" => "The column changed its type and the old code still sends the old one. Add a new column with the new type, fill both, and switch over in the next release.",
        "42P10" => "The old code uses ON CONFLICT and needs the unique rule you removed. Keep that rule until this code is gone.",
        "42702" => "A new column has the same name as a column in another table of this query. Choose another name, or first deploy code that writes table.column.",
        "428C9" => "The old code still writes to a column that Postgres now fills itself. First deploy code that no longer writes it.",
        "" => "The query still runs, but its result has changed. Check that the old code copes with a missing column or another type.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_from_the_checker_tests_has_advice() {
        for code in ["42703", "42P01", "23502", "23514", "22001", "22P02", "42804", "42883", "42P10", "42702", "428C9", "22003", ""] {
            assert!(advice(code).is_some_and(|a| a.len() > 40), "{code}");
        }
        assert_eq!(advice("XX000"), None);
    }

    #[test]
    fn a_dropped_column_is_dropped_one_release_later() {
        assert!(advice("42703").unwrap().contains("next release"));
        assert!(advice("23502").unwrap().contains("default"));
    }
}
