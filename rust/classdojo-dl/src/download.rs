//! Downloading media files and writing post files to disk.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;
use tokio::io::AsyncWriteExt;

/// Attempts per HTTP request before giving up on a transient failure.
pub const ATTEMPTS: u32 = 3;

/// Whether an HTTP status is worth retrying.
pub fn retryable_status(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
}

/// Delay before retry number `attempt` (1-based): 1s, then 2s.
pub fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(u64::from(attempt))
}

/// Downloads `url` to `dest` via a `.part` file, retrying transient failures,
/// and sets the file's modified time to `mtime`.
pub async fn download(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    mtime: SystemTime,
) -> Result<()> {
    let part = part_path(dest);
    let mut attempt = 1;
    loop {
        match try_download(http, url, &part).await {
            Ok(()) => break,
            Err(e) if e.retryable && attempt < ATTEMPTS => {
                tokio::time::sleep(backoff(attempt)).await;
                attempt += 1;
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e.error);
            }
        }
    }
    set_mtime(&part, mtime)?;
    tokio::fs::rename(&part, dest)
        .await
        .with_context(|| format!("renaming {}", part.display()))?;
    Ok(())
}

struct DownloadError {
    error: anyhow::Error,
    retryable: bool,
}

impl<E: Into<anyhow::Error>> From<E> for DownloadError {
    fn from(e: E) -> Self {
        Self {
            error: e.into(),
            retryable: true,
        }
    }
}

async fn try_download(
    http: &reqwest::Client,
    url: &str,
    part: &Path,
) -> std::result::Result<(), DownloadError> {
    // Media URLs are signed and grant access on their own, so keep them out
    // of error messages (which end up in logs).
    let mut resp = http.get(url).send().await.map_err(|e| e.without_url())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(DownloadError {
            error: anyhow::anyhow!("HTTP {status}"),
            retryable: retryable_status(status),
        });
    }
    let mut file = tokio::fs::File::create(part).await?;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url())? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    file.sync_all().await?;
    Ok(())
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Outcome of writing a post's Markdown file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Created,
    Updated,
    Unchanged,
}

/// Writes `contents` to `path` unless it already holds exactly that, and sets
/// the modified time to `mtime`.
pub fn write_text(path: &Path, contents: &str, mtime: SystemTime) -> Result<WriteOutcome> {
    let outcome = match fs::read_to_string(path) {
        Ok(existing) if existing == contents => WriteOutcome::Unchanged,
        Ok(_) => WriteOutcome::Updated,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => WriteOutcome::Created,
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    if outcome != WriteOutcome::Unchanged {
        let part = part_path(path);
        fs::write(&part, contents).with_context(|| format!("writing {}", part.display()))?;
        set_mtime(&part, mtime)?;
        fs::rename(&part, path).with_context(|| format!("renaming {}", part.display()))?;
    }
    Ok(outcome)
}

fn set_mtime(path: &Path, mtime: SystemTime) -> Result<()> {
    let file = fs::File::options()
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.set_modified(mtime)
        .with_context(|| format!("setting modified time on {}", path.display()))
}

pub fn ensure_dir(dir: &Path) -> Result<()> {
    if dir.exists() && !dir.is_dir() {
        bail!("{} exists and is not a directory", dir.display());
    }
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("classdojo-dl-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_text_reports_created_updated_unchanged_and_sets_mtime() {
        let dir = scratch("write-text");
        let path = dir.join("143559.md");
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_000_000);

        assert_eq!(
            write_text(&path, "a\n", mtime).unwrap(),
            WriteOutcome::Created
        );
        assert_eq!(
            write_text(&path, "a\n", mtime).unwrap(),
            WriteOutcome::Unchanged
        );
        assert_eq!(
            write_text(&path, "b\n", mtime).unwrap(),
            WriteOutcome::Updated
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "b\n");
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime);
        assert!(!part_path(&path).exists());

        fs::remove_dir_all(dir).unwrap();
    }
}
