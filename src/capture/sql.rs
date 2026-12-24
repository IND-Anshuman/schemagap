//! A small SQL tokenizer. It does not understand SQL: Postgres does that during the check.
//! It only has to know where names, values and comments start and end.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Word,
    /// `"Quoted name"`
    Name,
    /// `'text'`, `E'text'`, `$tag$text$tag$`
    Text,
    Number,
    /// `$1`
    Param,
    Symbol,
    Space,
    Comment,
}

pub fn tokens(sql: &str) -> Vec<(Kind, &str)> {
    let mut out = vec![];
    let mut rest = sql;
    while let Some(c) = rest.chars().next() {
        let (kind, len) = next(rest, c);
        let (token, r) = rest.split_at(len);
        out.push((kind, token));
        rest = r;
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Length of the longest start of `s` whose characters all match.
fn while_len(s: &str, f: impl Fn(char) -> bool) -> usize {
    s.find(|c| !f(c)).unwrap_or(s.len())
}

fn next(s: &str, c: char) -> (Kind, usize) {
    let b = s.as_bytes();
    if c.is_whitespace() {
        return (Kind::Space, while_len(s, char::is_whitespace));
    }
    if s.starts_with("--") {
        return (Kind::Comment, s.find('\n').unwrap_or(s.len()));
    }
    if s.starts_with("/*") {
        return (Kind::Comment, block_comment(s));
    }
    if c == '\'' {
        return (Kind::Text, quoted(s, 0, b'\'', false));
    }
    if c == '"' {
        return (Kind::Name, quoted(s, 0, b'"', false));
    }
    // E'..' has backslash escapes. B'', X'' and N'' are ordinary quoted values with a letter in front.
    if b.get(1) == Some(&b'\'') && matches!(c, 'e' | 'E' | 'b' | 'B' | 'x' | 'X' | 'n' | 'N') {
        return (Kind::Text, quoted(s, 1, b'\'', matches!(c, 'e' | 'E')));
    }
    if c == '$' {
        let digits = while_len(&s[1..], |c| c.is_ascii_digit());
        if digits > 0 {
            return (Kind::Param, 1 + digits);
        }
        let tag = 1 + while_len(&s[1..], |c| c.is_alphanumeric() || c == '_');
        if b.get(tag) == Some(&b'$') {
            let fence = &s[..=tag];
            let end = s[tag + 1..].find(fence).map_or(s.len(), |i| tag + 1 + i + fence.len());
            return (Kind::Text, end);
        }
        return (Kind::Symbol, 1);
    }
    if c.is_ascii_digit() || (c == '.' && b.get(1).is_some_and(u8::is_ascii_digit)) {
        let mut n = while_len(s, |c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
        if matches!(b[n - 1], b'e' | b'E') && matches!(b.get(n), Some(b'+' | b'-')) {
            n += 1 + while_len(&s[n + 1..], |c| c.is_ascii_digit());
        }
        return (Kind::Number, n);
    }
    if is_word(c) {
        return (Kind::Word, while_len(s, is_word));
    }
    (Kind::Symbol, c.len_utf8())
}

fn block_comment(s: &str) -> usize {
    let (b, mut i, mut depth) = (s.as_bytes(), 0, 0);
    while i + 1 < b.len() {
        match &b[i..i + 2] {
            b"/*" => (depth, i) = (depth + 1, i + 2),
            b"*/" => (depth, i) = (depth - 1, i + 2),
            _ => i += 1,
        }
        if depth == 0 {
            return i;
        }
    }
    s.len()
}

/// `start` is the position of the opening quote.
fn quoted(s: &str, start: usize, quote: u8, backslash: bool) -> usize {
    let (b, mut i) = (s.as_bytes(), start + 1);
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
        } else if b[i] == quote {
            if b.get(i + 1) != Some(&quote) {
                return i + 1;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    s.len()
}

/// Tokens without comments, and with each run of spaces reduced to one.
fn tidy(sql: &str) -> Vec<(Kind, &str)> {
    let mut out: Vec<(Kind, &str)> = vec![];
    for t in tokens(sql) {
        match t.0 {
            Kind::Space | Kind::Comment => {
                if out.last().is_some_and(|l| l.0 != Kind::Space) {
                    out.push((Kind::Space, " "));
                }
            }
            _ => out.push(t),
        }
    }
    if out.last().is_some_and(|l| l.0 == Kind::Space) {
        out.pop();
    }
    out
}

/// First word in lower case, ignoring comments and opening brackets.
pub fn first_word(sql: &str) -> String {
    tokens(sql).iter().find(|t| t.0 == Kind::Word).map(|t| t.1.to_lowercase()).unwrap_or_default()
}

/// The statement with every value shown as `?`. Safe to print.
pub fn without_values(sql: &str) -> String {
    tidy(sql).iter().map(|t| if matches!(t.0, Kind::Text | Kind::Number) { "?" } else { t.1 }).collect()
}

/// Two statements with the same key differ only in values, comments, spacing or list lengths.
/// With `detailed`, statements that send NULL or another type (`'1'::int`) in some place get different keys.
pub fn key(sql: &str, detailed: bool) -> String {
    let t: Vec<_> = tidy(sql).into_iter().filter(|t| t.0 != Kind::Space).collect();
    let mut parts: Vec<String> = vec![];
    let mut previous = String::new(); // last word, to tell `= NULL` from `IS NULL`
    let mut i = 0;
    while i < t.len() {
        let (kind, text) = t[i];
        i += 1;
        let word = if kind == Kind::Word { text.to_lowercase() } else { String::new() };
        let constant = matches!(word.as_str(), "null" | "true" | "false") && !matches!(previous.as_str(), "is" | "not");
        if constant || matches!(kind, Kind::Text | Kind::Number | Kind::Param) {
            let cast = cast_len(&t[i..]);
            parts.push(match (detailed, word.as_str()) {
                (true, "null") => "NULL".into(),
                (true, _) => "?".to_string() + &t[i..i + cast].iter().map(|t| if t.0 == Kind::Number { "?" } else { t.1 }).collect::<String>(),
                (false, _) => "?".into(),
            });
            i += cast;
        } else {
            parts.push(if kind == Kind::Word { word.clone() } else { text.to_string() });
        }
        previous = word;
    }
    shorten_lists(&parts).join(" ")
}

/// Number of tokens in a cast such as `::uuid` or `::varchar(5)[]`.
fn cast_len(t: &[(Kind, &str)]) -> usize {
    let is = |i: usize, s: &str| t.get(i).is_some_and(|t| t.1 == s);
    if !(is(0, ":") && is(1, ":") && t.get(2).is_some_and(|t| matches!(t.0, Kind::Word | Kind::Name))) {
        return 0;
    }
    let mut n = 3;
    if is(n, "(") && t.get(n + 1).is_some_and(|t| t.0 == Kind::Number) && is(n + 2, ")") {
        n += 3;
    }
    if is(n, "[") && is(n + 1, "]") {
        n += 2;
    }
    n
}

/// `in (?, ?, ?)` and `array[?, ?]` become one value. `values (a), (a)` becomes one row.
fn shorten_lists(parts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i < parts.len() {
        out.push(parts[i].clone());
        i += 1;
        let word = out.last().map(String::as_str);
        let open = parts.get(i).map(String::as_str);
        if (word == Some("in") && open == Some("(")) || (word == Some("array") && open == Some("[")) {
            let end = i + 1 + parts[i + 1..].iter().take_while(|p| p.starts_with('?') || matches!(p.as_str(), "," | "NULL")).count();
            if end > i + 1 && matches!(parts.get(end).map(String::as_str), Some(")" | "]")) {
                out.extend([parts[i].clone(), parts[i + 1].clone(), parts[end].clone()]);
                i = end + 1;
            }
        } else if word == Some("values") && open == Some("(") {
            let mut last: &[String] = &[];
            while parts.get(i).is_some_and(|p| p == "(") {
                let end = group_end(parts, i);
                let row = &parts[i..end];
                if row != last {
                    if !last.is_empty() {
                        out.push(",".into());
                    }
                    out.extend_from_slice(row);
                }
                last = row;
                i = end;
                if parts.get(i).is_some_and(|p| p == ",") && parts.get(i + 1).is_some_and(|p| p == "(") {
                    i += 1;
                } else {
                    break;
                }
            }
        }
    }
    out
}

/// Position after the bracket that closes the one at `start`.
fn group_end(parts: &[String], start: usize) -> usize {
    let mut depth = 0;
    for (i, p) in parts.iter().enumerate().skip(start) {
        match p.as_str() {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return i + 1;
        }
    }
    parts.len()
}

/// The table of a plain `INSERT INTO t` or `UPDATE t`, as written.
pub fn target_table(sql: &str) -> Option<String> {
    let mut t = tidy(sql).into_iter().filter(|t| t.0 != Kind::Space).peekable();
    let word = |t: &(Kind, &str), w: &str| t.0 == Kind::Word && t.1.eq_ignore_ascii_case(w);
    let first = t.next()?;
    if word(&first, "insert") {
        t.next_if(|t| word(t, "into"))?;
    } else if word(&first, "update") {
        t.next_if(|t| word(t, "only"));
    } else {
        return None;
    }
    let mut name = t.next_if(|t| matches!(t.0, Kind::Word | Kind::Name))?.1.to_string();
    while t.next_if(|t| t.1 == ".").is_some() {
        name = format!("{name}.{}", t.next()?.1);
    }
    Some(name)
}

/// The table of `CREATE TABLE [IF NOT EXISTS] t`, as written.
pub fn created_table(sql: &str) -> Option<String> {
    let t: Vec<_> = tidy(sql).into_iter().filter(|t| t.0 != Kind::Space).collect();
    let starts = |i: usize, words: &[&str]| words.iter().enumerate().all(|(n, w)| t.get(i + n).is_some_and(|t| t.1.eq_ignore_ascii_case(w)));
    if !starts(0, &["create", "table"]) {
        return None;
    }
    let first = if starts(2, &["if", "not", "exists"]) { 5 } else { 2 };
    Some(t[first..].iter().take_while(|t| matches!(t.0, Kind::Word | Kind::Name) || t.1 == ".").map(|t| t.1).collect())
}

/// Columns and values of the first row of an `INSERT`. A value that is not plain text or a parameter is `None`.
pub fn inserted_row(sql: &str, params: &[Option<String>]) -> Vec<(String, Option<String>)> {
    let t: Vec<_> = tidy(sql).into_iter().filter(|t| t.0 != Kind::Space).collect();
    let Some(values) = t.iter().position(|t| t.0 == Kind::Word && t.1.eq_ignore_ascii_case("values")) else { return vec![] };
    let names: Vec<&str> = match t[..values].iter().position(|t| t.1 == "(") {
        Some(open) => t[open + 1..values].iter().filter(|t| matches!(t.0, Kind::Word | Kind::Name)).map(|t| t.1.trim_matches('"')).collect(),
        None => vec![],
    };
    let (mut row, mut depth, mut value) = (vec![], 0, None);
    for (kind, text) in &t[values + 1..] {
        let end = matches!((depth, *text), (1, "," | ")"));
        if end {
            row.push((names.get(row.len()).unwrap_or(&"").to_string(), value.take()));
        }
        match *text {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ if depth != 1 || end => {}
            _ if *kind == Kind::Param => value = text[1..].parse().ok().and_then(|n: usize| params.get(n.wrapping_sub(1))).cloned().flatten(),
            _ if *kind == Kind::Text && text.starts_with('\'') => value = Some(text[1..].trim_end_matches('\'').replace("''", "'")),
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    row
}

/// Whether a transaction is open after this text, which may hold several statements.
pub fn in_transaction(sql: &str, mut open: bool) -> bool {
    let t: Vec<_> = tidy(sql).into_iter().filter(|t| t.0 != Kind::Space).collect();
    for statement in t.split(|t| t.1 == ";") {
        let word = |i: usize| statement.get(i).map(|t| t.1.to_lowercase()).unwrap_or_default();
        match word(0).as_str() {
            "begin" | "start" => open = true,
            "commit" | "end" | "abort" => open = false,
            "rollback" if word(1) != "to" && word(2) != "to" => open = false,
            _ => {}
        }
    }
    open
}

/// Replaces every value by a parameter, for baselines saved with `--no-values`.
pub fn values_to_params(sql: &str) -> String {
    let t = tidy(sql);
    let mut next = t.iter().filter(|t| t.0 == Kind::Param).filter_map(|t| t.1[1..].parse::<usize>().ok()).max().unwrap_or(0);
    t.iter()
        .map(|(kind, text)| {
            if matches!(kind, Kind::Text | Kind::Number) {
                next += 1;
                format!("${next}")
            } else {
                text.to_string()
            }
        })
        .collect()
}

pub fn has_params(sql: &str) -> bool {
    tokens(sql).iter().any(|t| t.0 == Kind::Param)
}

/// Changes an UPDATE so that it reaches every row, without changing its parameters.
/// `None` when that is not simple: `FROM`, `WITH`, `WHERE CURRENT OF`, or not an UPDATE.
pub fn reach_all_rows(sql: &str) -> Option<String> {
    if first_word(sql) != "update" {
        return None;
    }
    let t = tidy(sql);
    let (mut depth, mut start, mut end) = (0, None, t.len());
    for (i, (kind, text)) in t.iter().enumerate() {
        match (*kind, text.to_lowercase().as_str()) {
            (Kind::Symbol, "(") => depth += 1,
            (Kind::Symbol, ")") => depth -= 1,
            (Kind::Word, "from") if depth == 0 && start.is_none() => return None,
            (Kind::Word, "where") if depth == 0 && start.is_none() => start = Some(i + 1),
            (Kind::Word, "returning") if depth == 0 => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let text = |r: &[(Kind, &str)]| r.iter().map(|t| t.1).collect::<String>();
    let Some(start) = start else { return Some(text(&t)) };
    let condition = text(&t[start..end]);
    let condition = condition.trim_start();
    if condition.to_lowercase().starts_with("current of") {
        return None;
    }
    let rest = text(&t[end..]);
    Some(format!("{} ({condition}) or true{}{rest}", text(&t[..start]), if rest.is_empty() { "" } else { " " }))
}

/// A value as SQL text.
pub fn literal(value: &str) -> String {
    let quoted = value.replace('\'', "''");
    if quoted.contains('\\') { format!("E'{}'", quoted.replace('\\', "\\\\")) } else { format!("'{quoted}'") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_cover_the_whole_text() {
        for q in ["SELECT 'a''b', E'\\'x', $1, $t$ it's $t$, \"n\"\"m\", 1.5e3, a1 /* /* nested */ */ -- end", "日本 '🐘", "'open", "$", "E", "/* open"] {
            assert_eq!(tokens(q).iter().map(|t| t.1).collect::<String>(), q);
        }
    }

    #[test]
    fn hides_values_but_not_names() {
        assert_eq!(without_values(r#"SELECT "a1", t2.b3 FROM "it's 5" WHERE x = 'C:\' AND y=-1.5 AND z = $1 AND w = NULL"#), r#"SELECT "a1", t2.b3 FROM "it's 5" WHERE x = ? AND y=-? AND z = $1 AND w = NULL"#);
        assert_eq!(without_values("SELECT $tag$ it's 1 $tag$,  E'a\\'b', B'01', X'ff'"), "SELECT ?, ?, ?, ?");
        assert_eq!(without_values("SELECT 1 -- secret 'x'"), "SELECT ?");
    }

    #[test]
    fn list_lengths_and_repeated_rows_do_not_matter() {
        assert_eq!(key("SELECT a FROM t WHERE id IN (1, 2)", false), key("select a from t where id in (3)", false));
        assert_eq!(key("SELECT a FROM t WHERE id IN ($1, $2)", false), key("SELECT a FROM t WHERE id IN ($1)", false));
        assert_eq!(key("INSERT INTO t (a,b) VALUES ($1,$2), ($3,$4)", false), key("INSERT INTO t (a,b) VALUES ($1,$2)", false));
        assert_eq!(key("SELECT ARRAY[1,2,3]", false), key("SELECT ARRAY[1]", false));
    }

    /// Found on a real Django project, where these split 1,725 shapes into 2,081.
    #[test]
    fn true_false_and_casts_are_part_of_the_value() {
        assert_eq!(key("UPDATE t SET a = true", false), key("UPDATE t SET a = false", false));
        assert_eq!(key("INSERT INTO t VALUES ('x'::uuid, 1)", false), key("INSERT INTO t VALUES (NULL, 1)", false));
        assert_eq!(key("SELECT a FROM t WHERE b IN ('x'::uuid, 'y'::uuid)", false), key("SELECT a FROM t WHERE b IN ('x'::uuid)", false));
        assert_eq!(key("SELECT a FROM t WHERE b IN ('x'::uuid, 'y'::uuid)", true), key("SELECT a FROM t WHERE b IN ('x'::uuid)", true));
        assert_eq!(key("SELECT '{}'::varchar(5)[]", false), key("SELECT '{a}'::varchar(9)[]", false));
        // Another type is another way to send the value, so one sample of each is kept.
        assert_ne!(key("SELECT '1'::int", true), key("SELECT '1'::text", true));
        assert_ne!(key("SELECT a IS TRUE", false), key("SELECT a IS NOT TRUE", false));
        assert_ne!(key("SELECT a::int FROM t", false), key("SELECT a::text FROM t", false));
    }

    #[test]
    fn real_differences_matter() {
        assert_ne!(key("SELECT f(1)", false), key("SELECT f(1, 2)", false));
        assert_ne!(key("SELECT \"A\" FROM t", false), key("SELECT \"a\" FROM t", false));
        assert_ne!(key("SELECT a FROM t WHERE b IS NULL", false), key("SELECT a FROM t WHERE b IS NOT NULL", false));
        assert_ne!(key("SELECT a FROM t WHERE id IN (SELECT 1)", false), key("SELECT a FROM t WHERE id IN (1)", false));
    }

    #[test]
    fn null_is_a_value_that_can_be_shown() {
        let (a, b) = ("UPDATE t SET a = NULL", "UPDATE t SET a = 'x'");
        assert_eq!(key(a, false), key(b, false));
        assert_ne!(key(a, true), key(b, true));
    }

    #[test]
    fn finds_the_first_word() {
        assert_eq!(first_word("/* c */ -- d\n ( SELECT 1)"), "select");
        assert_eq!(first_word(""), "");
    }

    #[test]
    fn finds_the_target_table() {
        assert_eq!(target_table(r#"INSERT INTO "public"."User" ("name") VALUES ($1)"#).as_deref(), Some(r#""public"."User""#));
        assert_eq!(target_table("update only t set a=1").as_deref(), Some("t"));
        assert_eq!(target_table("insert into t(a) values (1)").as_deref(), Some("t"));
        assert_eq!(target_table("WITH x AS (SELECT 1) UPDATE t SET a=1"), None);
        assert_eq!(target_table("select 1"), None);
    }

    #[test]
    fn widens_an_update() {
        assert_eq!(reach_all_rows("update t set a=$1 where id=$2").as_deref(), Some("update t set a=$1 where (id=$2) or true"));
        assert_eq!(reach_all_rows("update t set a=1 where id=2 or b returning id").as_deref(), Some("update t set a=1 where (id=2 or b ) or true returning id"));
        assert_eq!(reach_all_rows("update t set a=1").as_deref(), Some("update t set a=1"));
        assert_eq!(reach_all_rows("update t set a=(select max(x) from u where u.i=1) where id=2 -- note").as_deref(), Some("update t set a=(select max(x) from u where u.i=1) where (id=2) or true"));
    }

    #[test]
    fn reads_the_row_of_an_insert() {
        let row = inserted_row("INSERT INTO s.\"T\" (\"App\", name, at, n) VALUES ('it''s'::text, $1, now(1, 2), 5), ('x', 'y', 'z', 6)", &[Some("p".into())]);
        assert_eq!(row, vec![("App".into(), Some("it's".into())), ("name".into(), Some("p".into())), ("at".into(), None), ("n".into(), None)]);
        assert_eq!(inserted_row("insert into t values ($1)", &[Some("2.sql".into())]), vec![("".into(), Some("2.sql".into()))]);
        assert_eq!(inserted_row("insert into t select 1", &[]), vec![]);
    }

    #[test]
    fn follows_transactions() {
        assert!(in_transaction("BEGIN", false) && in_transaction("select 1", true) && in_transaction("ROLLBACK TO SAVEPOINT a", true));
        assert!(!in_transaction("begin; alter table t drop a; commit", false) && !in_transaction("COMMIT", true) && !in_transaction("select 'begin'", false));
    }

    #[test]
    fn values_become_numbered_parameters() {
        assert_eq!(values_to_params("select a from t where b='secret' and c=5 and d=$2"), "select a from t where b=$3 and c=$4 and d=$2");
        assert!(has_params("select $1") && !has_params("select '$1'"));
    }

    #[test]
    fn leaves_complicated_updates_alone() {
        for q in ["update t set a=1 from u where u.i=t.i", "with x as (select 1) update t set a=1", "update t set a=1 where current of c", "delete from t"] {
            assert_eq!(reach_all_rows(q), None, "{q}");
        }
    }
}
