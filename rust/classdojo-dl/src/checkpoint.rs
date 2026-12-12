//! The archive's checkpoint and run lock, both kept in the archive directory.
//!
//! The checkpoint records when the last complete run started, so the next
//! run only walks the feed from shortly before then. It lives with the
//! archive because it describes what the archive holds: an emptied or new
//! directory has no checkpoint, and its first run fetches the whole history.

use std::{
    fs::{self, File, TryLockError},
    path::Path,
};

use anyhow::{Context, Result, bail};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde::{Deserialize, Serialize};

const CHECKPOINT_FILE: &str = ".classdojo-dl.json";
const LOCK_FILE: &str = ".classdojo-dl.lock";

#[derive(Debug, Serialize, Deserialize)]
struct Checkpoint {
    /// Start of the last run that saved every post and media file in its range.
    last_complete_run: Timestamp,
}

/// Reads when the last complete run started, if any run has completed.
pub fn read(dir: &Path) -> Result<Option<Timestamp>> {
    let path = dir.join(CHECKPOINT_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let checkpoint: Checkpoint =
        serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(checkpoint.last_complete_run))
}

/// Records `started` as the start of the last complete run.
pub fn write(dir: &Path, started: Timestamp) -> Result<()> {
    let path = dir.join(CHECKPOINT_FILE);
    let part = dir.join(format!("{CHECKPOINT_FILE}.part"));
    let json = serde_json::to_string_pretty(&Checkpoint {
        last_complete_run: started,
    })?;
    fs::write(&part, json + "\n").with_context(|| format!("writing {}", part.display()))?;
    fs::rename(&part, &path).with_context(|| format!("renaming {}", part.display()))
}

/// First day the next run covers: the day before the last complete run.
/// The extra day picks up posts edited shortly after that run saw them.
pub fn since(last_complete_run: Timestamp, tz: &TimeZone) -> Result<Date> {
    last_complete_run
        .to_zoned_datetime(tz.clone())
        .date()
        .yesterday()
        .context("checkpoint date is out of range")
}

/// Takes an exclusive lock on the archive, held until the returned file is
/// dropped. Fails at once if another run holds it.
pub fn lock(dir: &Path) -> Result<File> {
    let path = dir.join(LOCK_FILE);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            bail!("another classdojo-dl run is using {}", dir.display())
        }
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("classdojo-dl-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn checkpoint_round_trips_and_starts_empty() {
        let dir = scratch("checkpoint");
        assert_eq!(read(&dir).unwrap(), None);

        let started: Timestamp = "2026-12-11T00:00:05Z".parse().unwrap();
        write(&dir, started).unwrap();
        assert_eq!(read(&dir).unwrap(), Some(started));
        assert!(!dir.join(format!("{CHECKPOINT_FILE}.part")).exists());

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn since_is_the_local_day_before_the_last_complete_run() {
        let tz = crate::plan::zone();
        // 00:00:05 UTC is still the evening of the 10th in Montreal.
        let started: Timestamp = "2026-12-11T00:00:05Z".parse().unwrap();
        assert_eq!(since(started, &tz).unwrap(), date(2026, 12, 9));
    }

    #[test]
    fn lock_is_exclusive_until_dropped() {
        let dir = scratch("lock");
        let held = lock(&dir).unwrap();
        let err = lock(&dir).unwrap_err();
        assert!(
            err.to_string().contains("another classdojo-dl run"),
            "{err:#}"
        );
        drop(held);
        lock(&dir).unwrap();

        fs::remove_dir_all(dir).unwrap();
    }
}
