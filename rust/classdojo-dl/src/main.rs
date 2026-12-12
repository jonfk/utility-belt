//! Archive ClassDojo story posts (text, photos, videos) into per-day folders.

mod checkpoint;
mod client;
mod download;
mod feed;
mod plan;

use std::{
    collections::BTreeSet,
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::SystemTime,
};

use anyhow::{Context, Result, bail};
use clap::Parser;
use futures::{StreamExt, stream};
use jiff::{Timestamp, ZonedDateTime, civil::Date, tz::TimeZone};

use client::{Client, Credentials, Prompter};
use download::WriteOutcome;
use plan::{Archive, DateRange, PostPlan};

const CONCURRENT_DOWNLOADS: usize = 4;

/// Archive ClassDojo story posts into DIR/YYYY-MM-DD/ folders.
///
/// Each post becomes HHMMSS.md plus HHMMSS_NN.<ext> media files, with dates
/// and times in America/Montreal. Existing media files are skipped and
/// nothing is ever deleted, so repeated runs are safe.
///
/// Without date flags, a run covers the day before the last complete run
/// onwards, or the whole history if no run has completed yet. That
/// checkpoint is kept in DIR/.classdojo-dl.json and only advances when a run
/// saves everything in its range. Runs with date flags neither read nor
/// update it. Only one run at a time may use DIR.
///
/// Credentials come from CLASSDOJO_EMAIL and CLASSDOJO_PASSWORD, or are
/// prompted for when run in a terminal. The session is cached so ClassDojo
/// only sends a login email when the cached session stops working.
///
/// Exit codes: 0 success, 1 some files failed, 2 login failed or another
/// fatal error (including an unexpected API response).
#[derive(Debug, Parser)]
#[command(version, about, long_about)]
struct Args {
    /// Archive directory (created if missing).
    dir: PathBuf,

    /// First local date to archive (YYYY-MM-DD, inclusive).
    #[arg(long, conflicts_with = "days")]
    since: Option<Date>,

    /// Last local date to archive (YYYY-MM-DD, inclusive).
    #[arg(long, conflicts_with = "days")]
    until: Option<Date>,

    /// Archive today and the N-1 days before it.
    #[arg(long, value_name = "N")]
    days: Option<u32>,

    /// Archive the whole history instead of resuming from the checkpoint.
    #[arg(long, conflicts_with_all = ["since", "until", "days"])]
    full: bool,

    /// Show what would be written without writing or downloading anything.
    /// It still logs in if needed and updates the session cache.
    #[arg(long)]
    dry_run: bool,

    /// Print a line per file written or downloaded.
    #[arg(short, long, conflicts_with = "quiet")]
    verbose: bool,

    /// Print only errors.
    #[arg(short, long)]
    quiet: bool,

    /// Session cookie cache [default: $XDG_STATE_HOME/classdojo-dl/session.json].
    #[arg(long, value_name = "PATH")]
    session_file: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    match run(&args).await {
        Ok(summary) => {
            if !args.quiet {
                println!("{}", summary.line(args.dry_run));
            }
            if summary.failed > 0 {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("classdojo-dl: {e:#}");
            ExitCode::from(2)
        }
    }
}

#[derive(Debug, Default)]
struct Summary {
    posts: usize,
    created: usize,
    updated: usize,
    downloaded: usize,
    skipped: usize,
    failed: usize,
}

impl Summary {
    fn line(&self, dry_run: bool) -> String {
        if dry_run {
            return format!(
                "dry run: {} posts in range; would create {} and update {} post files, \
                 download {} files ({} already present)",
                self.posts, self.created, self.updated, self.downloaded, self.skipped
            );
        }
        format!(
            "{} posts in range: {} new, {} updated; {} files downloaded, {} already present, {} failed",
            self.posts, self.created, self.updated, self.downloaded, self.skipped, self.failed
        )
    }
}

async fn run(args: &Args) -> Result<Summary> {
    let started = Timestamp::now();
    let tz = plan::zone();
    // Held until the run ends. A dry run writes nothing, so it doesn't lock.
    let _lock = if args.dry_run {
        None
    } else {
        download::ensure_dir(&args.dir)?;
        Some(checkpoint::lock(&args.dir)?)
    };

    let uses_checkpoint = args.since.is_none() && args.until.is_none() && args.days.is_none();
    let range = if let Some(days) = args.days {
        DateRange::last_days(ZonedDateTime::now().with_time_zone(tz.clone()).date(), days)?
    } else if uses_checkpoint && !args.full {
        let since = match checkpoint::read(&args.dir)? {
            Some(last) => Some(checkpoint::since(last, &tz)?),
            None => None,
        };
        DateRange { since, until: None }
    } else {
        DateRange {
            since: args.since,
            until: args.until,
        }
    };
    if let (Some(since), Some(until)) = (range.since, range.until)
        && since > until
    {
        bail!("--since {since} is after --until {until}");
    }

    let session_file = match &args.session_file {
        Some(path) => path.clone(),
        None => default_session_file()?,
    };
    let client = Client::new(session_file)?;
    let logged_in = client.ensure_session(&TerminalPrompter).await?;
    if logged_in && !args.quiet {
        eprintln!("logged in to ClassDojo (session cached)");
    }

    // ClassDojo may refresh cookies on any request. Keep the newest ones even
    // when the run fails, so a failed run doesn't force a new login.
    let result = archive_posts(args, &client, &range, &tz).await;
    if let Err(e) = client.save_session() {
        match &result {
            Ok(_) => return Err(e),
            Err(_) => eprintln!("classdojo-dl: also failed to save the session: {e:#}"),
        }
    }
    let summary = result?;
    if uses_checkpoint && !args.dry_run && summary.failed == 0 {
        checkpoint::write(&args.dir, started)?;
    }
    Ok(summary)
}

async fn archive_posts(
    args: &Args,
    client: &Client,
    range: &DateRange,
    tz: &TimeZone,
) -> Result<Summary> {
    let posts = client.posts_in_range(range, tz).await?;
    let days = posts
        .iter()
        .map(|p| p.time.to_zoned_datetime(tz.clone()).date());
    let archive = read_archive(&args.dir, days)?;
    let plans: Vec<PostPlan> = plan::plan_posts(&posts, tz, &archive);

    let mut summary = Summary {
        posts: plans.len(),
        ..Summary::default()
    };
    let mut jobs = Vec::new();
    for plan in &plans {
        let day_dir = args.dir.join(plan.day_dir());
        let mtime = SystemTime::try_from(plan.time).context("post time out of range")?;
        if !args.dry_run {
            download::ensure_dir(&day_dir)?;
        }

        let md_path = day_dir.join(plan.markdown_file_name());
        let outcome = if args.dry_run {
            dry_run_text_outcome(&md_path, &plan.markdown)?
        } else {
            download::write_text(&md_path, &plan.markdown, mtime)?
        };
        match outcome {
            WriteOutcome::Created => summary.created += 1,
            WriteOutcome::Updated => summary.updated += 1,
            WriteOutcome::Unchanged => {}
        }
        let list_files = args.verbose || (args.dry_run && !args.quiet);
        if outcome != WriteOutcome::Unchanged && list_files {
            let verb = match (args.dry_run, outcome) {
                (true, WriteOutcome::Created) => "would create",
                (true, _) => "would update",
                (false, WriteOutcome::Created) => "created",
                (false, _) => "updated",
            };
            println!("{verb} {}", md_path.display());
        }

        for media in &plan.media {
            let dest = day_dir.join(&media.file_name);
            if dest.exists() {
                summary.skipped += 1;
            } else if args.dry_run {
                summary.downloaded += 1;
                if list_files {
                    println!("would download {}", dest.display());
                }
            } else {
                jobs.push((media.url.clone(), dest, mtime));
            }
        }
    }

    let http = client.http();
    let mut results = stream::iter(jobs)
        .map(|(url, dest, mtime)| async move {
            let result = download::download(http, &url, &dest, mtime).await;
            (dest, result)
        })
        .buffer_unordered(CONCURRENT_DOWNLOADS);
    while let Some((dest, result)) = results.next().await {
        match result {
            Ok(()) => {
                summary.downloaded += 1;
                if args.verbose {
                    println!("downloaded {}", dest.display());
                }
            }
            Err(e) => {
                summary.failed += 1;
                eprintln!("classdojo-dl: failed to download {}: {e:#}", dest.display());
            }
        }
    }

    Ok(summary)
}

/// Reads the post `.md` files in `DIR/<day>/` for each of `days`, so
/// planning can see which post owns which stem. A missing folder is empty.
fn read_archive(dir: &Path, days: impl IntoIterator<Item = Date>) -> Result<Archive> {
    let mut archive = Archive::default();
    let days: BTreeSet<Date> = days.into_iter().collect();
    for day in days {
        let day_dir = dir.join(day.to_string());
        let entries = match std::fs::read_dir(&day_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {}", day_dir.display())),
        };
        for entry in entries {
            let path = entry
                .with_context(|| format!("reading {}", day_dir.display()))?
                .path();
            if path.extension().is_none_or(|ext| ext != "md") || !path.is_file() {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let markdown = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            archive.record(day, stem.to_string(), &markdown);
        }
    }
    Ok(archive)
}

fn dry_run_text_outcome(path: &Path, contents: &str) -> Result<WriteOutcome> {
    match std::fs::read_to_string(path) {
        Ok(existing) if existing == contents => Ok(WriteOutcome::Unchanged),
        Ok(_) => Ok(WriteOutcome::Updated),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(WriteOutcome::Created),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn default_session_file() -> Result<PathBuf> {
    let state_home = match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = std::env::var_os("HOME").context("HOME is not set; pass --session-file")?;
            PathBuf::from(home).join(".local").join("state")
        }
    };
    Ok(state_home.join("classdojo-dl").join("session.json"))
}

/// Reads credentials from the environment, prompting on a terminal for
/// anything missing.
struct TerminalPrompter;

impl TerminalPrompter {
    fn interactive() -> bool {
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
    }

    fn prompt_line(label: &str) -> Result<String> {
        eprint!("{label}");
        std::io::stderr().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(line.trim().to_string())
    }
}

impl Prompter for TerminalPrompter {
    fn credentials(&self) -> Result<Credentials> {
        let env = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
        let (email, password) = (env("CLASSDOJO_EMAIL"), env("CLASSDOJO_PASSWORD"));
        if (email.is_none() || password.is_none()) && !Self::interactive() {
            bail!(
                "no valid cached session and CLASSDOJO_EMAIL / CLASSDOJO_PASSWORD are not set \
                 (not prompting because this is not a terminal)"
            );
        }
        let email = match email {
            Some(e) => e,
            None => Self::prompt_line("ClassDojo email: ")?,
        };
        let password = match password {
            Some(p) => p,
            None => rpassword::prompt_password("ClassDojo password: ")?,
        };
        Ok(Credentials { email, password })
    }

    fn one_time_code(&self) -> Result<String> {
        if !Self::interactive() {
            bail!("run classdojo-dl once in a terminal to enter the code and cache a session");
        }
        Self::prompt_line("ClassDojo sent you a one-time login code. Code: ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn read_archive_records_markdown_in_day_dirs() {
        let dir =
            std::env::temp_dir().join(format!("classdojo-dl-test-{}-archive", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day_dir = dir.join("2026-12-03");
        std::fs::create_dir_all(&day_dir).unwrap();
        std::fs::write(day_dir.join("143559.md"), "---\nid: owner\n---\n\n# x\n").unwrap();
        std::fs::write(day_dir.join("143559_01.jpg"), "jpg").unwrap();
        std::fs::write(day_dir.join("150000.md.part"), "---\nid: partial\n---\n").unwrap();

        // A missing day folder is not an error.
        let day = date(2026, 12, 3);
        let archive = read_archive(&dir, [day, date(2026, 12, 4)]).unwrap();
        assert_eq!(archive.owner(day, "143559"), Some(Some("owner")));
        assert_eq!(archive.owner(day, "143559_01"), None);
        assert_eq!(archive.owner(day, "150000.md"), None);
        assert_eq!(archive.owner(day, "150000"), None);

        std::fs::remove_dir_all(dir).unwrap();
    }
}
