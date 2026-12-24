//! A pretend project for the tests in tests/program.rs: `tiny_app migrate` and `tiny_app test`.
use postgres::{Client, NoTls};

fn main() {
    let command = std::env::args().nth(1).unwrap_or_default();
    if command == "sleep" {
        std::thread::sleep(std::time::Duration::from_secs(120));
    }
    let mut c = Client::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL"), NoTls).expect("connect");
    if command == "migrate" {
        c.batch_execute("create table if not exists schema_migrations(version text primary key)").unwrap();
        let mut files: Vec<_> = std::fs::read_dir("migrations").unwrap().map(|f| f.unwrap().path()).collect();
        files.sort();
        for f in files {
            let version = f.file_name().unwrap().to_string_lossy().to_string();
            if c.query("select 1 from schema_migrations where version = $1", &[&version]).unwrap().is_empty() {
                if let Err(e) = c.batch_execute(&std::fs::read_to_string(&f).unwrap()) {
                    eprintln!("migration {version} failed: {e}");
                    std::process::exit(1);
                }
                c.execute("insert into schema_migrations values ($1)", &[&version]).unwrap();
            }
        }
        return;
    }
    let mut code = 0;
    for line in std::fs::read_to_string("tests.txt").unwrap().lines() {
        match line {
            "fail" => code = 1,
            "sleep" => std::thread::sleep(std::time::Duration::from_secs(120)),
            sql => {
                let s = c.prepare(sql).unwrap();
                c.query(&s, &[]).unwrap();
            }
        }
    }
    std::process::exit(code);
}
