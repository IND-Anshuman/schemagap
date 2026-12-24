//! The baseline file: the old schema plus the statements the old release sends.
use crate::capture::shapes::Shape;
use crate::capture::sql;
use anyhow::{Context, Result, bail};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::Path;

pub const FORMAT: u32 = 1;

const MANIFEST: &str = "manifest.json";
const SCHEMA: &str = "schema.dump";
const STATEMENTS: &str = "statements.jsonl";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub release: String,
    pub commit: String,
    pub postgres_image: String,
    /// Major version, such as 17.
    pub postgres_version: i32,
    /// Roles made by the old migrations.
    pub roles: Vec<String>,
    pub usable_statements: u64,
    pub skipped: BTreeMap<String, u64>,
    pub has_values: bool,
    pub tests_failed: bool,
}

#[derive(Debug, PartialEq)]
pub struct Baseline {
    pub manifest: Manifest,
    /// Output of `pg_dump`, taken right after the old migrations.
    pub schema: Vec<u8>,
    pub shapes: Vec<Shape>,
}

impl Baseline {
    pub fn save(&self, path: &Path) -> Result<()> {
        let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        // Written under another name first, so a stopped run never leaves half a baseline.
        let file = tempfile::NamedTempFile::new_in(folder).with_context(|| format!("cannot write to {}", folder.display()))?;
        let mut tar = tar::Builder::new(GzEncoder::new(file, Compression::default()));
        let mut lines = vec![];
        for shape in &self.shapes {
            serde_json::to_writer(&mut lines, shape)?;
            lines.push(b'\n');
        }
        for (name, bytes) in [(MANIFEST, &serde_json::to_vec_pretty(&self.manifest)?), (SCHEMA, &self.schema), (STATEMENTS, &lines)] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            tar.append_data(&mut header, name, bytes.as_slice())?;
        }
        tar.into_inner()?.finish()?.persist(path).with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Baseline> {
        let file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) => bail!("cannot open the baseline {}: {e}. Make one with `schemagap record -- YOUR_TEST_COMMAND`, or use `schemagap check --old`", path.display()),
        };
        let damaged = || format!("{} is damaged or is not a baseline", path.display());
        let mut parts: HashMap<String, Vec<u8>> = HashMap::new();
        for entry in tar::Archive::new(GzDecoder::new(file)).entries().with_context(damaged)? {
            let mut entry = entry.with_context(damaged)?;
            let name = entry.path().with_context(damaged)?.to_string_lossy().to_string();
            let mut bytes = vec![];
            entry.read_to_end(&mut bytes).with_context(damaged)?;
            parts.insert(name, bytes);
        }
        let mut take = |name: &str| parts.remove(name).with_context(damaged);
        // Look at the format number alone first: the rest may look different in another version.
        let manifest: serde_json::Value = serde_json::from_slice(&take(MANIFEST)?).with_context(damaged)?;
        match manifest["format"].as_u64() {
            Some(f) if f == u64::from(FORMAT) => {}
            Some(f) if f > u64::from(FORMAT) => bail!("{} was made by a newer version of schemagap (format {f}, this version reads {FORMAT}). Update schemagap, or record again", path.display()),
            _ => bail!("{} has a format this version cannot read. Record again", path.display()),
        }
        let manifest = serde_json::from_value(manifest).with_context(damaged)?;
        let schema = take(SCHEMA)?;
        let shapes = take(STATEMENTS)?.split(|b| *b == b'\n').filter(|l| !l.is_empty()).map(serde_json::from_slice).collect::<Result<_, _>>().with_context(damaged)?;
        Ok(Baseline { manifest, schema, shapes })
    }
    /// Removes every value that came from the tests. Such a baseline finds missing tables and columns, but not broken rules.
    pub fn remove_values(&mut self) {
        self.manifest.has_values = false;
        for shape in &mut self.shapes {
            for s in &mut shape.samples {
                s.sql = sql::values_to_params(&s.sql);
                s.params.clear();
            }
            shape.samples.dedup();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::shapes::Sample;

    fn example() -> Baseline {
        Baseline {
            manifest: Manifest { format: FORMAT, release: "v1".into(), commit: "abc".into(), postgres_image: "postgres:17".into(), postgres_version: 17, roles: vec!["reader".into()], tests_failed: false, usable_statements: 3, skipped: BTreeMap::from([("COPY".into(), 2)]), has_values: true },
            schema: vec![0, 159, 146, 150, 10],
            shapes: vec![Shape { id: "k".into(), count: 3, samples: vec![Sample { sql: "update t set a='it''s secret\n日本' where b=$1".into(), params: vec![Some("secret 2".into())], search_path: None }] }],
        }
    }

    #[test]
    fn comes_back_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a b.schemagap");
        example().save(&p).unwrap();
        assert_eq!(Baseline::load(&p).unwrap(), example());
    }

    #[test]
    fn a_newer_format_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x");
        let mut b = example();
        b.manifest.format = FORMAT + 1;
        b.save(&p).unwrap();
        assert!(Baseline::load(&p).unwrap_err().to_string().contains("newer version"));
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x");
        example().save(&p).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        std::fs::write(&p, &bytes[..bytes.len() / 2]).unwrap();
        assert!(Baseline::load(&p).is_err());
        std::fs::write(&p, "hello").unwrap();
        assert!(Baseline::load(&p).is_err());
        assert!(Baseline::load(&d.path().join("missing")).unwrap_err().to_string().contains("schemagap record"));
    }

    #[test]
    fn values_can_be_removed() {
        let mut b = example();
        b.remove_values();
        assert!(!serde_json::to_string(&b.shapes).unwrap().contains("secret"));
        assert!(!b.manifest.has_values);
        assert_eq!(b.shapes[0].samples[0].sql, "update t set a=$2 where b=$1");
    }
}
