//! Fixed-size, checksummed rolling journal. Each slot is independently recoverable.
use crate::evidence::Frame;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

pub const SLOT: usize = 4096;
pub const SLOTS: usize = 256;
const NAME: &str = "history-v1.ring";
const MAGIC: &[u8] = b"RCOP-1\n";

pub fn default_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".local/state"))
                .filter(|p| p.is_absolute())
        })
        .unwrap_or_else(|| PathBuf::from("/var/lib"));
    base.join("resource-cop/incidents")
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Observed,
    Proposed,
    Skipped,
    Failed,
    Completed,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Record {
    pub sequence: u64,
    pub onset: bool,
    pub action: String,
    pub outcome: Outcome,
    pub dropped: u64,
    pub frame: Frame,
}

fn checksum(bytes: &[u8]) -> u64 {
    // FNV-1a detects torn writes, not adversarial modification.
    bytes.iter().fold(0xcbf29ce484222325_u64, |h, &v| {
        (h ^ v as u64).wrapping_mul(0x100000001b3)
    })
}

fn open(dir: &Path, writer: bool) -> io::Result<File> {
    if writer {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .create(writer)
        .write(writer)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(NAME))?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
        || meta.len() > (SLOTS * SLOT) as u64
    {
        return Err(io::Error::other("unsafe or oversized history file"));
    }
    if writer {
        // SAFETY: file has a live descriptor throughout the syscall.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        File::open(dir)?.sync_all()?;
    }
    Ok(file)
}

fn scan(file: &File, mut accept: impl FnMut(Record)) -> io::Result<()> {
    let mut buf = [0; SLOT];
    for i in 0..file.metadata()?.len() as usize / SLOT {
        file.read_exact_at(&mut buf, (i * SLOT) as u64)?;
        if !buf.starts_with(MAGIC) {
            continue;
        }
        let (body, tail) = buf.split_at(SLOT - 8);
        if checksum(body).to_le_bytes() != tail {
            continue;
        }
        if let Ok(record) = serde_json::from_slice::<Record>(&body[MAGIC.len()..]) {
            accept(record)
        }
    }
    Ok(())
}

pub fn history(dir: &Path) -> io::Result<Vec<Record>> {
    let mut records = Vec::new();
    scan(&open(dir, false)?, |r| records.push(r))?;
    records.sort_by_key(|r| std::cmp::Reverse(r.sequence));
    Ok(records)
}

/// Read-only `(retained, observed)` counts from an existing ring without creating or locking it.
pub fn coverage(dir: &Path) -> io::Result<(u64, u64)> {
    let file = match open(dir, false) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(err) => return Err(err),
    };
    let mut retained = 0u64;
    let mut observed = 0u64;
    scan(&file, |r| {
        retained = retained.saturating_add(1).min(SLOTS as u64);
        observed = observed.max(r.sequence);
    })?;
    Ok((retained, observed))
}

pub struct Journal {
    file: File,
    last: u64,
    retained: u64,
}

impl Journal {
    pub fn start(dir: &Path) -> io::Result<Self> {
        let file = open(dir, true)?;
        let mut last = 0;
        let mut retained = 0u64;
        scan(&file, |r| {
            last = last.max(r.sequence);
            retained = retained.saturating_add(1).min(SLOTS as u64);
        })?;
        if last == 0 {
            // The very first write may have torn inside the header. Require
            // every byte present to match before reusing this incomplete slot.
            let len = file.metadata()?.len().min(MAGIC.len() as u64) as usize;
            let mut header = [0; MAGIC.len()];
            file.read_exact_at(&mut header[..len], 0)?;
            if header[..len] != MAGIC[..len] {
                return Err(io::Error::other("unknown history format"));
            }
        }
        Ok(Self {
            file,
            last,
            retained,
        })
    }

    pub fn last(&self) -> u64 {
        self.last
    }

    pub fn retained(&self) -> u64 {
        self.retained
    }

    pub fn append(&mut self, record: &mut Record) -> io::Result<()> {
        record.sequence = self
            .last
            .checked_add(1)
            .ok_or_else(|| io::Error::other("history sequence overflow"))?;
        let mut slot = [b' '; SLOT];
        slot[..MAGIC.len()].copy_from_slice(MAGIC);
        serde_json::to_writer(&mut slot[MAGIC.len()..SLOT - 8], record)?;
        let sum = checksum(&slot[..SLOT - 8]);
        slot[SLOT - 8..].copy_from_slice(&sum.to_le_bytes());
        self.file
            .write_all_at(&slot, (self.last % SLOTS as u64) * SLOT as u64)?;
        self.file.sync_data()?;
        self.last = record.sequence;
        self.retained = self.retained.saturating_add(1).min(SLOTS as u64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Collector;
    use rcop_core::TelemetrySnapshot;

    #[test]
    fn recover_torn_first_header_without_overwriting_unknown_files() {
        // Never reuse a locked inode between cases. A concurrent child can
        // inherit an open file description until exec closes it.
        fn fixture(prefix: &[u8]) -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dir.path().join(NAME))
                .unwrap()
                .write_all_at(prefix, 0)
                .unwrap();
            dir
        }

        for len in 1..=MAGIC.len() {
            let mut prefix = MAGIC[..len].to_vec();
            let valid = fixture(&prefix);
            assert!(history(valid.path()).unwrap().is_empty());
            assert_eq!(Journal::start(valid.path()).unwrap().last, 0);

            prefix[len - 1] ^= 1;
            let invalid = fixture(&prefix);
            let error = Journal::start(invalid.path())
                .err()
                .expect("invalid prefix accepted");
            assert_eq!(error.to_string(), "unknown history format");
            assert_eq!(fs::read(invalid.path().join(NAME)).unwrap(), prefix);
        }
    }

    #[test]
    fn rotate_recover_and_reject_oversize() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut journal = Journal::start(dir).unwrap();
        assert!(Journal::start(dir).is_err());
        let mut record = Record {
            sequence: 0,
            onset: false,
            action: "L2".into(),
            outcome: Outcome::Proposed,
            dropped: 0,
            frame: Collector::new(&dir.join("proc")).sample(&TelemetrySnapshot::default(), 0, 0),
        };
        for i in 0..SLOTS * 2 {
            record.outcome = [
                Outcome::Proposed,
                Outcome::Skipped,
                Outcome::Failed,
                Outcome::Completed,
            ][i % 4];
            journal.append(&mut record).unwrap();
        }
        drop(journal);
        let path = dir.join(NAME);
        let cap = (SLOTS * SLOT) as u64;
        assert_eq!(fs::metadata(&path).unwrap().len(), cap);
        let rows = history(dir).unwrap();
        assert_eq!(rows.len(), SLOTS);
        assert_eq!(rows[0].outcome, Outcome::Completed);
        assert_eq!(rows[1].outcome, Outcome::Failed);
        assert_eq!(rows[2].outcome, Outcome::Skipped);
        assert_eq!(rows[3].outcome, Outcome::Proposed);
        let f = OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(cap - 7).unwrap();
        assert_eq!(history(dir).unwrap()[0].sequence, 511);
        Journal::start(dir).unwrap().append(&mut record).unwrap();
        assert_eq!(history(dir).unwrap()[0].sequence, 512);
        f.write_all_at(b"x", cap - 8).unwrap();
        assert_eq!(history(dir).unwrap()[0].sequence, 511);
        f.set_len(cap + 1).unwrap();
        assert!(history(dir).is_err());
        assert!(Journal::start(dir).is_err());
    }
}
