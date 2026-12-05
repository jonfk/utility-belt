//! Archive ClassDojo story posts (text, photos, videos) into per-day folders.

mod client;
mod download;
mod feed;
mod plan;

use std::{
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::SystemTime,
};

use anyhow::{Context, Result, bail};
use clap::Parser;
use futures::{StreamExt, stream};
use jiff::{ZonedDateTime, civil::Date};

use client::{Client, Credentials, Prompter};
use download::WriteOutcome;
use plan::{DateRange, PostPlan};

const CONCURRENT_DOWNLOADS: usize = 4;

/// Archive ClassDojo story posts into DIR/YYYY-MM-DD/ folders.
///
/// Each post becomes HHMMSS.md plus HHMMSS_NN.<ext> media files, with dates
/// and times in America/Montreal. Existing media files are skipped and
/// nothing is ever deleted, so repeated runs are safe.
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
    let tz = plan::zone();
    let range = match args.days {
        Some(days) => {
            DateRange::last_days(ZonedDateTime::now().with_time_zone(tz.clone()).date(), days)?
        }
        None => DateRange {
            since: args.since,
            until: args.until,
        },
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

    let posts = client.posts_in_range(&range, &tz).await?;
    let plans: Vec<PostPlan> = plan::plan_posts(&posts, &tz);

    let mut summary = Summary {
        posts: plans.len(),
        ..Summary::default()
    };
    if !args.dry_run {
        download::ensure_dir(&args.dir)?;
    }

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

    // ClassDojo may refresh cookies on any request; keep the newest ones.
    client.save_session()?;
    Ok(summary)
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
