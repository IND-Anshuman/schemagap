//! Tests that need Docker. Run them with: cargo test --test checker -- --ignored
use std::process::Command;
use schemagap::capture::log::Entry;
use schemagap::check::blame::{Step, blame};
use schemagap::check::{Level, check};
use schemagap::container::{ADMIN, APP, Postgres};
use schemagap::capture::shapes::{Collector, Sample, Shape};

const IMAGE: &str = "postgres:17-alpine";
const BASE: &str = "create table users(id serial primary key, name text not null, nick text, email text unique, age int);
    create table orders(id serial primary key, user_id int references users(id), total numeric, note text);
    create type mood as enum ('ok', 'sad'); create table moods(m mood);";

fn shape(id: &str, sql: &str, params: &[Option<&str>]) -> Shape {
    Shape { id: id.into(), count: 1, samples: vec![Sample { sql: sql.into(), params: params.iter().map(|p| p.map(String::from)).collect(), search_path: None }] }
}

#[test]
#[ignore = "needs Docker"]
fn starts_logs_and_leaves_nothing_behind() {
    let pg = Postgres::start(IMAGE).unwrap();
    let id = pg.id.clone();
    let mut app = pg.connect(APP, "postgres").unwrap();
    app.batch_execute("select 'before'").unwrap();
    let from = pg.log_position().unwrap();
    app.query("select $1::text", &[&"it's\n日本"]).unwrap();
    pg.connect(ADMIN, "postgres").unwrap().batch_execute("select 'not the app'").unwrap();
    let mut c = Collector::new(APP, 0);
    pg.read_log(from, |l| c.add_line(l)).unwrap();
    let got = c.finish();
    assert_eq!(got.shapes.len(), 1, "{got:?}");
    assert_eq!(got.shapes[0].samples[0].params, vec![Some("it's\n日本".to_string())]);
    drop(app);
    drop(pg);
    let left = Command::new("docker").args(["ps", "-aq", "--no-trunc", "--filter", &format!("id={id}")]).output().unwrap();
    assert!(left.stdout.is_empty());
}

#[test]
#[ignore = "needs Docker"]
fn known_changes_get_the_right_level() {
    use Level::*;
    let ins_user = "insert into users(name,nick,email,age) values ($1,$2,$3,$4)";
    let ins_order = ("insert into orders(user_id,total) values ($1,$2)", vec![Some("1"), Some("9.5")]);
    let by_age = ("select id from users where age=$1", vec![Some("30")]);
    let nick = ("select id,nick from users where name=$1", vec![Some("a")]);
    let set_age = |v| ("update users set age=$1 where id=$2", vec![Some(v), Some("1")]);
    let not_null = "alter table users alter nick set not null";
    let cases: Vec<(&str, &str, (&str, Vec<Option<&str>>), Option<Level>)> = vec![
        ("drop column", "alter table users drop nick", nick.clone(), Some(Breaks)),
        ("rename column", "alter table users rename nick to nn", nick, Some(Breaks)),
        ("drop table", "drop table orders", ("select total from orders", vec![]), Some(Breaks)),
        ("select * after a drop", "alter table users drop nick", ("select * from users", vec![]), Some(Warning)),
        ("result type changed", "alter table users alter age type bigint", ("select age from users", vec![]), Some(Warning)),
        ("required column", "alter table orders add currency text not null", ins_order.clone(), Some(Breaks)),
        ("required column with default", "alter table orders add currency text not null default 'USD'", ins_order.clone(), None),
        ("optional column", "alter table orders add currency text", ins_order.clone(), None),
        ("optional column makes a join ambiguous", "alter table orders add name text", ("select name from users u join orders o on o.user_id=u.id where total>$1", vec![Some("1")]), Some(Breaks)),
        ("made required, insert sends null", not_null, (ins_user, vec![Some("a"), None, Some("b@x"), Some("1")]), Some(Breaks)),
        ("made required, update sends null", not_null, ("update users set nick=$1 where id=$2", vec![None, Some("1")]), Some(Likely)),
        ("made required, inlined update", not_null, (r#"UPDATE "users" SET "nick" = NULL WHERE "users"."id" = 7"#, vec![]), Some(Likely)),
        ("new check rule, update breaks it", "alter table users add check (age<100)", set_age("150"), Some(Likely)),
        ("new check rule, update respects it", "alter table users add check (age<100)", set_age("15"), None),
        ("shorter column", "alter table users alter name type varchar(3)", ("insert into users(name) values ($1)", vec![Some("annabel")]), Some(Breaks)),
        ("number becomes text", "alter table users alter age type text", by_age.clone(), Some(Likely)),
        ("number widened", "alter table users alter age type bigint", by_age, None),
        ("unique rule dropped, ON CONFLICT needs it", "alter table users drop constraint users_email_key", ("insert into users(name,email) values ($1,$2) on conflict (email) do nothing", vec![Some("a"), Some("b")]), Some(Breaks)),
        ("required column filled by a trigger", "alter table orders add currency text not null; create function f() returns trigger language plpgsql as
            $$begin new.currency:=coalesce(new.currency,'USD'); return new; end$$; create trigger t before insert on orders for each row execute function f()", ins_order.clone(), None),
        ("enum value renamed", "alter type mood rename value 'sad' to 'low'", ("insert into moods values ($1)", vec![Some("sad")]), Some(Breaks)),
        ("column becomes generated", "alter table orders drop total; alter table orders add total numeric generated always as (1) stored", ins_order, Some(Breaks)),
    ];
    let pg = Postgres::start(IMAGE).unwrap();
    let mut admin = pg.connect(ADMIN, "postgres").unwrap();
    let mut wrong = vec![];
    for (name, migration, (sql, params), want) in cases {
        admin.batch_execute("drop database if exists a with (force)").unwrap();
        admin.batch_execute("drop database if exists b with (force)").unwrap();
        admin.batch_execute("create database a").unwrap();
        pg.connect(ADMIN, "a").unwrap().batch_execute(BASE).unwrap();
        wait_until_free(&mut admin, "a");
        admin.batch_execute("create database b template a").unwrap();
        pg.connect(ADMIN, "b").unwrap().batch_execute(migration).unwrap();
        let shapes = [shape("rows", ins_user, &[Some("ann"), Some("n"), Some("a@x"), Some("30")]), shape("it", sql, &params)];
        let r = check(&shapes, &mut pg.connect(ADMIN, "a").unwrap(), &mut pg.connect(ADMIN, "b").unwrap()).unwrap();
        assert!(r.schema_changed, "{name}");
        let got = r.findings.iter().filter(|f| f.sql != schemagap::capture::sql::without_values(ins_user) || sql == ins_user).map(|f| f.level).min();
        if got != want {
            wrong.push(format!("{name}: want {want:?}, got {got:?} {:?}", r.findings));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn wait_until_free(admin: &mut postgres::Client, db: &str) {
    for _ in 0..100 {
        let n: i64 = admin.query_one("select count(*) from pg_stat_activity where datname=$1", &[&db]).unwrap().get(0);
        if n == 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Makes A from `base`, B from A plus `migration`, and checks one harmless statement.
fn report(pg: &Postgres, base: &str, migration: &str, shapes: &[Shape]) -> schemagap::check::Report {
    let mut admin = pg.connect(ADMIN, "postgres").unwrap();
    admin.batch_execute("drop database if exists a with (force)").unwrap();
    admin.batch_execute("drop database if exists b with (force)").unwrap();
    admin.batch_execute("create database a").unwrap();
    pg.connect(ADMIN, "a").unwrap().batch_execute(base).unwrap();
    wait_until_free(&mut admin, "a");
    admin.batch_execute("create database b template a").unwrap();
    pg.connect(ADMIN, "b").unwrap().batch_execute(migration).unwrap();
    check(shapes, &mut pg.connect(ADMIN, "a").unwrap(), &mut pg.connect(ADMIN, "b").unwrap()).unwrap()
}

#[test]
#[ignore = "needs Docker"]
fn lessons_from_a_real_project() {
    let pg = Postgres::start(IMAGE).unwrap();
    let one = [shape("1", "select 1", &[])];

    // A migration that did not run must be visible, so it can never look like good news.
    assert!(!report(&pg, BASE, "select 1", &one).schema_changed);

    // New rules on old tables, and foreign keys from new tables to old ones, are listed. Other rules on new tables are not.
    let r = report(&pg, BASE, "alter table users add unique(name); create table child(id int primary key, u int references users(id), code text unique)", &one);
    assert_eq!(r.not_checked.len(), 2, "{:?}", r.not_checked);
    assert!(r.not_checked.iter().any(|x| x.contains("UNIQUE (name)")) && r.not_checked.iter().any(|x| x.contains("delete from users")));

    // Postgres names only the first missing column. We name all of them.
    let ins = shape("i", "insert into orders(user_id,total) values ($1,$2)", &[Some("1"), Some("2")]);
    let r = report(&pg, BASE, "alter table orders add c1 text not null, add c2 text not null, add c3 text not null default ''", &[ins]);
    let note = r.findings[0].note.clone().unwrap_or_default();
    assert!(note.contains("c2") && !note.contains("c3"), "{:?}", r.findings);

    // A statement that already fails on the old schema proves nothing.
    let r = report(&pg, BASE, "drop table orders", &[shape("x", "select * from made_by_a_test", &[])]);
    assert_eq!((r.findings.len(), r.checked, r.failed_on_old.get("42P01")), (0, 0, Some(&1)));

    // One failure, on either side, must not spoil the statements after it.
    let good = |id| shape(id, "select id from users where name=$1", &[Some("a")]);
    let fails_on_new = shape("new", "insert into orders(user_id,total) values ($1,$2)", &[Some("1"), Some("2")]);
    let fails_on_old = shape("old", "insert into users(name) values ($1)", &[None]);
    let r = report(&pg, BASE, "alter table orders add c1 text not null", &[fails_on_old, good("1"), fails_on_new, good("2")]);
    assert_eq!((r.checked, r.findings.len()), (3, 1), "{r:?}");

    // Postgres repeats some values in its messages. They must not reach the report.
    let r = report(&pg, BASE, "alter type mood rename value 'sad' to 'low'", &[shape("m", "insert into moods values ('sad')", &[])]);
    assert_eq!(r.findings[0].message, "invalid input value for enum mood: \"?\"");

    // Without values, statements are only prepared. That is enough to find a missing column.
    let r = report(&pg, BASE, "alter table users drop nick", &[shape("n", "update users set nick=$1 where id=$2", &[])]);
    assert_eq!((r.checked, r.findings.len()), (1, 1), "{r:?}");

    // The same SQL can mean another table in another search_path.
    let mut s = shape("s", "select v from t", &[]);
    s.samples[0].search_path = Some("tenant_b".into());
    let r = report(&pg, "create schema tenant_a; create schema tenant_b; create table tenant_a.t(v int); create table tenant_b.t(v int)", "alter table tenant_b.t drop v", &[s]);
    assert_eq!(r.findings.len(), 1);

    // Nothing the checker runs may stay in the database.
    let mut b = pg.connect(ADMIN, "b").unwrap();
    assert_eq!(b.query_one("select count(*) from tenant_b.t", &[]).unwrap().get::<_, i64>(0), 0);
}

/// A migration: its name and its statements.
type Noted<'a> = (&'a str, &'a [&'a str]);

/// Runs `ran` as the new migrations, and asks which of `noted` caused the first finding.
/// They differ only where a test needs a repeat that goes wrong.
fn cause(pg: &Postgres, ran: &str, noted: &[Noted], shapes: &[Shape]) -> (String, Option<String>, Option<String>) {
    let r = report(pg, BASE, ran, shapes);
    let mut admin = pg.connect(ADMIN, "postgres").unwrap();
    admin.batch_execute("drop database if exists c with (force)").unwrap();
    wait_until_free(&mut admin, "a");
    admin.batch_execute("create database c template a").unwrap();
    let entry = |sql: &&str| Entry { database: "c".into(), user: ADMIN.into(), session: "s".into(), sql: sql.to_string(), params: vec![] };
    let steps: Vec<Step> = noted.iter().map(|(name, list)| Step { name: name.to_string(), statements: list.iter().map(entry).collect() }).collect();
    let probes: Vec<_> = r.findings.iter().map(|f| f.probe.clone()).collect();
    let got = blame(&steps, &probes, &r.new_schema, &mut pg.connect(ADMIN, "c").unwrap(), &mut pg.connect(ADMIN, "c").unwrap()).unwrap();
    (r.findings[0].message.clone(), got.causes[0].clone(), got.problem)
}

#[test]
#[ignore = "needs Docker"]
fn the_migration_that_fits_the_message_is_named() {
    let pg = Postgres::start(IMAGE).unwrap();
    let q = [shape("q", "select nick from users where age=$1", &[Some("30")])];

    // The first migration breaks the statement, the second breaks it in another way. The message is about the second.
    let (message, migration, problem) = cause(&pg, "alter table users drop age; alter table users drop nick; alter table orders drop note", &[("1_age", &["alter table users drop age"]), ("2_nick", &["alter table users drop nick"]), ("3_note", &["alter table orders drop note"])], &q);
    assert!(message.contains("nick"), "{message}");
    assert_eq!((migration.as_deref(), problem), (Some("2_nick"), None));

    // A migration may try something that fails, and go on. That is no reason to give up.
    let tries: &[&str] = &["begin", "savepoint s", "select * from nowhere", "rollback to savepoint s", "alter table users drop nick", "commit"];
    let (_, migration, problem) = cause(&pg, "alter table users drop nick", &[("1_tries", tries)], &q);
    assert_eq!((migration.as_deref(), problem), (Some("1_tries"), None));

    // Data that cannot be repeated does not matter while the schema ends up the same.
    let data: &[&str] = &["begin", "insert into orders(user_id) values (77)", "alter table users drop nick", "commit"];
    assert_eq!(cause(&pg, "alter table users drop nick", &[("1_data", data)], &q).1.as_deref(), Some("1_data"));

    // If the repeat ends with another schema, say nothing rather than something wrong, and say why.
    let (_, migration, problem) = cause(&pg, "alter table users drop nick; alter table orders drop note", &[("1_nick", &["alter table users drop nick"]), ("2_other", &["alter table nowhere drop note"])], &q);
    assert_eq!(migration, None);
    let problem = problem.unwrap();
    assert!(problem.contains("2_other") && problem.contains("nowhere"), "{problem}");
}
