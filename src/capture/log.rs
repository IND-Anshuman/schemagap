//! Reads Postgres JSON log lines written with `log_min_duration_statement=0`.
use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// One completed statement from the log.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub database: String,
    pub user: String,
    pub session: String,
    pub sql: String,
    pub params: Vec<Option<String>>,
}

/// Returns `None` for lines that are not completed statements (parse and bind steps, errors, notices).
pub fn read_line(line: &str) -> Result<Option<Entry>> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        dbname: String,
        #[serde(default)]
        user: String,
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        message: String,
        #[serde(default)]
        detail: String,
    }
    let raw: Raw = serde_json::from_str(line).context("unreadable log line")?;
    let Some(sql) = statement(&raw.message) else { return Ok(None) };
    let params = if raw.detail.get(..11).is_some_and(|d| d.eq_ignore_ascii_case("parameters:")) { read_params(&raw.detail)? } else { vec![] };
    Ok(Some(Entry { sql: sql.to_string(), params, database: raw.dbname, user: raw.user, session: raw.session_id }))
}

/// `duration: 0.2 ms  statement: SQL` or `duration: 0.2 ms  execute NAME: SQL`
fn statement(message: &str) -> Option<&str> {
    let (_, rest) = message.strip_prefix("duration: ")?.split_once(" ms  ")?;
    if let Some(sql) = rest.strip_prefix("statement: ") {
        return Some(sql);
    }
    rest.strip_prefix("execute ")?.split_once(": ").map(|(_, sql)| sql)
}

/// Reads `Parameters: $1 = 'it''s', $2 = NULL`.
pub fn read_params(detail: &str) -> Result<Vec<Option<String>>> {
    let (_, mut rest) = detail.split_once(": ").context("no parameters")?;
    let mut out = vec![];
    loop {
        rest = rest.strip_prefix(&format!("${} = ", out.len() + 1)).context("unexpected parameter format")?;
        if let Some(r) = rest.strip_prefix("NULL") {
            out.push(None);
            rest = r;
        } else {
            rest = rest.strip_prefix('\'').context("parameter value without quotes")?;
            let mut value = String::new();
            // Quotes inside a value are doubled, so a single quote ends it.
            loop {
                let Some((part, r)) = rest.split_once('\'') else { bail!("parameter value is cut off") };
                value.push_str(part);
                if let Some(r) = r.strip_prefix('\'') {
                    value.push('\'');
                    rest = r;
                } else {
                    rest = r;
                    break;
                }
            }
            out.push(Some(value));
        }
        if rest.is_empty() {
            return Ok(out);
        }
        rest = rest.strip_prefix(", ").context("unexpected text after a parameter")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> Option<String> {
        Some(x.to_string())
    }

    fn line(message: &str, detail: Option<&str>) -> String {
        let mut v = serde_json::json!({"user": "app", "dbname": "test_app", "session_id": "s1", "error_severity": "LOG", "message": message});
        if let Some(d) = detail {
            v["detail"] = d.into();
        }
        v.to_string()
    }

    #[test]
    fn reads_plain_values_and_null() {
        assert_eq!(read_params("Parameters: $1 = 'a', $2 = NULL, $3 = ''").unwrap(), vec![s("a"), None, s("")]);
    }

    #[test]
    fn older_postgres_writes_parameters_in_lower_case() {
        assert_eq!(read_params("parameters: $1 = '7'").unwrap(), vec![s("7")]);
    }

    #[test]
    fn the_text_null_is_not_null() {
        assert_eq!(read_params("Parameters: $1 = 'NULL'").unwrap(), vec![s("NULL")]);
    }

    #[test]
    fn a_value_can_look_like_the_log_format() {
        assert_eq!(read_params("Parameters: $1 = 'x'', $2 = ''y', $2 = '7'").unwrap(), vec![s("x', $2 = 'y"), s("7")]);
    }

    #[test]
    fn keeps_quotes_newlines_backslashes_and_unicode() {
        assert_eq!(read_params("Parameters: $1 = 'it''s\n\\ 日本 🐘'''").unwrap(), vec![s("it's\n\\ 日本 🐘'")]);
    }

    #[test]
    fn more_than_nine_parameters() {
        let d: Vec<String> = (1..=12).map(|i| format!("${i} = '{i}'")).collect();
        let got = read_params(&format!("Parameters: {}", d.join(", "))).unwrap();
        assert_eq!(got[11], s("12"));
        assert_eq!(got.len(), 12);
    }

    #[test]
    fn a_cut_off_value_is_an_error_not_a_guess() {
        assert!(read_params("Parameters: $1 = 'abc").is_err());
        assert!(read_params("Parameters: nonsense").is_err());
    }

    #[test]
    fn reads_an_inlined_statement() {
        let e = read_line(&line("duration: 0.291 ms  statement: SELECT 'a: b'", None)).unwrap().unwrap();
        assert_eq!((e.sql.as_str(), e.params.len(), e.database.as_str(), e.user.as_str()), ("SELECT 'a: b'", 0, "test_app", "app"));
    }

    #[test]
    fn reads_an_executed_statement_with_values() {
        let e = read_line(&line("duration: 1.5 ms  execute s1/C_2: select $1", Some("Parameters: $1 = 'q'"))).unwrap().unwrap();
        assert_eq!((e.sql.as_str(), e.params), ("select $1", vec![s("q")]));
    }

    #[test]
    fn ignores_parse_bind_and_errors() {
        for m in ["duration: 0.1 ms  parse <unnamed>: select 1", "duration: 0.1 ms  bind <unnamed>: select 1", "relation \"x\" does not exist", "duration: 0.1 ms"] {
            assert_eq!(read_line(&line(m, None)).unwrap(), None, "{m}");
        }
    }

    #[test]
    fn a_broken_line_is_an_error() {
        assert!(read_line("{\"message\": \"dur").is_err());
    }
}
