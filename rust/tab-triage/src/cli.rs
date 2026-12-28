//! Command-line interface: argument definitions and command dispatch.

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{ArgGroup, Parser, Subcommand};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::actions::{self, ActionCmd};
use crate::client::{self, Daemon, InstanceInfo, RpcError, Status};
use crate::daemon;
use crate::format::{self, ContextFile, Rows, SnapshotHeader, now_ms};
use crate::install;
use crate::model::{Batch, BookmarkNode, Content, Session, SessionSummary, Snapshot, WaitResult};
use crate::paths::{Paths, VERSION};
use crate::snapshot_cache::{self, SnapshotCache};

/// Read and organize browser tabs through the tab-triage extension.
///
/// Each browser profile with the extension loaded is one instance. Commands
/// talk to the only connected instance, or the one named by --instance. The
/// first command starts a background daemon (`tab-triage daemon run`) that
/// every profile's extension connects to; it exits after 30 idle minutes.
#[derive(Debug, Parser)]
#[command(name = "tab-triage", version, about, long_about)]
pub struct Cli {
    /// Instance to talk to: exact name, or a unique prefix of a name or id
    /// (instances that share a name: id prefix only).
    #[arg(short, long, global = true, env = "TAB_TRIAGE_INSTANCE")]
    pub instance: Option<String>,

    /// Print the raw JSON result instead of text.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List connected instances.
    Instances,
    /// Name the selected instance (names are unique among connected instances).
    Rename { name: String },
    /// Print every window, group and tab, plus preferences and memory.
    Snapshot,
    /// Print the bookmark folder tree.
    Bookmarks {
        /// Include bookmarked URLs, not just folders.
        #[arg(long)]
        all: bool,
    },
    /// Print the text content of a tab.
    Content {
        tab_id: i64,
        /// Maximum characters of text to return.
        #[arg(long, value_name = "N")]
        max_chars: Option<u64>,
        /// Load a discarded or never-loaded tab first.
        #[arg(long)]
        load: bool,
    },
    /// Start or show a triage session.
    Session {
        #[command(subcommand)]
        command: SessionCmd,
    },
    /// List sessions, newest first.
    Sessions,
    /// Execute one batch now (shorthand subcommand or --file).
    #[command(after_help = actions::FILE_HELP)]
    Apply(SubmitArgs),
    /// Propose one batch for the user to review (shorthand subcommand or --file).
    #[command(after_help = actions::FILE_HELP)]
    Propose(SubmitArgs),
    /// List pending proposals.
    Proposals {
        /// Session id (default: the current session).
        #[arg(long, value_name = "ID")]
        session: Option<String>,
    },
    /// Accept or reject a pending proposal.
    #[command(group(ArgGroup::new("decision").required(true).args(["accept", "reject"])))]
    Resolve {
        batch_id: String,
        #[arg(long)]
        accept: bool,
        #[arg(long)]
        reject: bool,
        /// Tab ids to leave out when accepting.
        #[arg(long, value_delimiter = ',', value_name = "IDS")]
        exclude: Vec<i64>,
        /// Note stored with the decision.
        #[arg(long)]
        note: Option<String>,
    },
    /// Withdraw a pending proposal.
    Withdraw { batch_id: String },
    /// Undo a batch, or with --session every undoable batch of a session
    /// (printed compactly, as by `session show`).
    Undo {
        #[arg(required_unless_present = "session")]
        batch_id: Option<String>,
        /// Undo a whole session (default: the current one).
        #[arg(long, num_args = 0..=1, value_name = "ID", conflicts_with = "batch_id")]
        session: Option<Option<String>>,
    },
    /// Wait until the user finishes reviewing (Done, nothing pending, or timeout).
    ///
    /// Prints the session compactly: per batch its header, the user's note,
    /// one line of counts, and only the tabs that are unselected or did not
    /// end `done`. `tab-triage session show --rows` lists every tab.
    Wait {
        /// Seconds to wait.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Open the review page in the browser.
    Review,
    /// Print the daemon, extension and context file locations.
    Paths,
    /// Install the extension files, pairing file and skill.
    Setup {
        /// Port on 127.0.0.1 for the daemon (default: keep the current one, or 47821).
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..))]
        port: Option<u16>,
    },
    /// Stop the daemon and remove the extension files, the installed skills
    /// and the tool's state (snapshot cache, daemon log). Preference files stay.
    Uninstall,
    /// Run, inspect or stop the daemon the extensions connect to.
    Daemon {
        #[command(subcommand)]
        command: DaemonCmd,
    },
    /// Install or print the agent skill.
    Skill {
        #[command(subcommand)]
        command: SkillCmd,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionCmd {
    /// Start a new session; earlier pending proposals expire.
    Start {
        #[arg(long)]
        title: Option<String>,
    },
    /// Show a session and its batches (default: the current one).
    ///
    /// Per batch: its header, the user's note, one line of counts, and only
    /// the tabs that are unselected or did not end `done`.
    Show {
        session_id: Option<String>,
        /// List every tab of every batch.
        #[arg(long)]
        rows: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum DaemonCmd {
    /// Run the daemon in the foreground (other commands start it as needed).
    Run,
    /// Show the running daemon and its connected instances.
    Status,
    /// Stop the running daemon.
    Stop,
}

#[derive(Debug, Subcommand)]
pub enum SkillCmd {
    /// Write the skill to <DIR>/tab-triage/ (default: ~/.claude/skills and
    /// ~/.agents/skills, when ~/.claude or ~/.agents exist).
    Install {
        #[arg(long, value_name = "DIR")]
        dir: Vec<PathBuf>,
    },
    /// Print the embedded SKILL.md.
    Show,
}

// --file and an action subcommand exclude each other (checked in `submit`);
// --force goes with either.
#[derive(Debug, clap::Args)]
pub struct SubmitArgs {
    /// Read a BatchInput object or array from a file ("-" for stdin).
    #[arg(long, value_name = "PATH")]
    pub file: Option<String>,

    /// Act even if the tabs changed since the last snapshot (send no `expect`).
    #[arg(long, global = true)]
    pub force: bool,

    #[command(subcommand)]
    pub action: Option<ActionCmd>,
}

const STALE_HINT: &str =
    "take a new snapshot (tab-triage snapshot) and decide again, or pass --force to act anyway";
const LOAD_HINT: &str =
    "pass --load to load the page in the user's browser first (it stays loaded)";

/// An RPC error with the hint for what to do about it on the next line.
fn with_hint(e: anyhow::Error) -> anyhow::Error {
    let hint = match e.downcast_ref::<RpcError>() {
        Some(rpc) if rpc.code == "stale" => STALE_HINT,
        Some(rpc) if rpc.code == "not_loaded" => LOAD_HINT,
        _ => return e,
    };
    anyhow::anyhow!("{e}\n{hint}")
}

struct Ctx {
    paths: Paths,
    instance: Option<String>,
    json: bool,
}

impl Ctx {
    /// The daemon (started if needed), once the instance this command wants
    /// had its chance to connect.
    fn connect(&self) -> Result<(Daemon, Status)> {
        let (daemon, status) = Daemon::ensure(&self.paths)?;
        if status.version != VERSION {
            eprintln!(
                "note: the running daemon is version {}, this CLI is {VERSION}; \
                 `tab-triage daemon stop` lets the next command start a matching one",
                status.version
            );
        }
        let recent = snapshot_cache::recent_instances(&self.paths);
        let status = daemon.wait_for(status, self.instance.as_deref(), &recent)?;
        Ok((daemon, status))
    }

    fn select(&self) -> Result<(Daemon, InstanceInfo)> {
        let (daemon, status) = self.connect()?;
        let inst = client::select(&status.instances, self.instance.as_deref())?.clone();
        Ok((daemon, inst))
    }

    fn call(&self, method: &str, params: Value) -> Result<(InstanceInfo, Value)> {
        let (daemon, inst) = self.select()?;
        let v = daemon
            .call(&inst.instance_id, method, params)
            .map_err(with_hint)?;
        Ok((inst, v))
    }

    /// Call, then print either the raw JSON or the text rendering.
    fn run<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
        render: impl FnOnce(T) -> String,
    ) -> Result<()> {
        let (_, v) = self.call(method, params)?;
        self.print(v, render)
    }

    fn print<T: DeserializeOwned>(&self, v: Value, render: impl FnOnce(T) -> String) -> Result<()> {
        if self.json {
            println!("{}", serde_json::to_string_pretty(&v)?);
            return Ok(());
        }
        let typed: T = serde_json::from_value(v).context("unexpected result shape")?;
        let text = render(typed);
        println!("{}", text.trim_end());
        Ok(())
    }
}

pub fn run(cli: Cli) -> Result<()> {
    let ctx = Ctx {
        paths: Paths::from_env()?,
        instance: cli.instance.filter(|s| !s.is_empty()),
        json: cli.json,
    };
    let now = now_ms();
    match cli.command {
        Command::Instances => instances(&ctx),
        Command::Rename { name } => {
            ctx.run("instance.rename", json!({"name": name}), |v: Value| {
                format!(
                    "renamed to {}",
                    v.get("name").and_then(Value::as_str).unwrap_or("?")
                )
            })
        }
        Command::Snapshot => snapshot(&ctx, now),
        Command::Bookmarks { all } => ctx.run(
            "bookmarks",
            json!({"foldersOnly": !all}),
            |nodes: Vec<BookmarkNode>| format::bookmarks(&nodes),
        ),
        Command::Content {
            tab_id,
            max_chars,
            load,
        } => {
            let mut params = json!({"tabId": tab_id, "load": load});
            if let Some(m) = max_chars {
                params["maxChars"] = json!(m);
            }
            ctx.run("content", params, |c: Content| format::content(&c))
        }
        Command::Session { command } => match command {
            SessionCmd::Start { title } => {
                let mut params = json!({});
                if let Some(t) = title {
                    params["title"] = json!(t);
                }
                ctx.run("session.start", params, |s: Session| {
                    format!(
                        "started session {}",
                        format::session_line(&s.summary, now, false)
                    )
                })
            }
            SessionCmd::Show { session_id, rows } => {
                let rows = if rows { Rows::All } else { Rows::Notable };
                ctx.run("session.show", session_params(session_id), |s: Session| {
                    format::session_block(&s, now, rows)
                })
            }
        },
        Command::Sessions => ctx.run("session.list", json!({}), |list: Vec<SessionSummary>| {
            if list.is_empty() {
                return "no sessions".into();
            }
            list.iter()
                .map(|s| format::session_line(s, now, true))
                .collect::<Vec<_>>()
                .join("\n")
        }),
        Command::Apply(args) => submit(&ctx, "apply", args),
        Command::Propose(args) => submit(&ctx, "propose", args),
        Command::Proposals { session } => {
            let mut params = json!({"status": "pending"});
            if let Some(s) = session {
                params["sessionId"] = json!(s);
            }
            ctx.run("batch.list", params, |list: Vec<Batch>| {
                if list.is_empty() {
                    return "no pending proposals".into();
                }
                list.iter()
                    .map(|b| format::batch_block(b, false))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        Command::Resolve {
            batch_id,
            accept,
            reject: _,
            exclude,
            note,
        } => {
            let mut params = json!({
                "batchId": batch_id,
                "decision": if accept { "accept" } else { "reject" },
            });
            if !exclude.is_empty() {
                params["excludeTabIds"] = json!(exclude);
            }
            if let Some(n) = note {
                params["note"] = json!(n);
            }
            ctx.run("batch.resolve", params, |b: Batch| {
                format::batch_block(&b, true)
            })
        }
        Command::Withdraw { batch_id } => ctx.run(
            "batch.withdraw",
            json!({"batchId": batch_id}),
            |b: Batch| format::batch_block(&b, true),
        ),
        Command::Undo { batch_id, session } => match (batch_id, session) {
            (_, Some(session_id)) => {
                ctx.run("session.undo", session_params(session_id), |s: Session| {
                    format::session_block(&s, now, Rows::Notable)
                })
            }
            (Some(batch_id), None) => {
                ctx.run("batch.undo", json!({"batchId": batch_id}), |b: Batch| {
                    format::batch_block(&b, true)
                })
            }
            (None, None) => bail!("give a batch id or --session"),
        },
        Command::Wait { timeout } => ctx.run(
            "wait",
            json!({"timeoutMs": timeout.saturating_mul(1000)}),
            |w: WaitResult| {
                format!(
                    "reason: {}\n{}",
                    w.reason,
                    format::session_block(&w.session, now_ms(), Rows::Notable)
                )
            },
        ),
        Command::Review => ctx.run("review.open", json!({}), |v: Value| {
            match v.get("tabId").and_then(Value::as_i64) {
                Some(id) => format!("review page open in tab {id}"),
                None => "review page open".into(),
            }
        }),
        Command::Paths => paths(&ctx),
        Command::Setup { port } => {
            print!("{}", install::setup(&ctx.paths, port)?);
            Ok(())
        }
        Command::Uninstall => {
            print!("{}", install::uninstall(&ctx.paths)?);
            Ok(())
        }
        Command::Daemon { command } => match command {
            DaemonCmd::Run => daemon::run(&ctx.paths),
            DaemonCmd::Status => daemon_status(&ctx),
            DaemonCmd::Stop => match Daemon::running(&ctx.paths)? {
                Some((d, status)) => {
                    d.stop(&status)?;
                    println!("stopped the daemon (pid {})", status.pid);
                    Ok(())
                }
                None => {
                    println!("the daemon is not running");
                    Ok(())
                }
            },
        },
        Command::Skill { command } => match command {
            SkillCmd::Install { dir } => {
                let written = install::skill_install(&ctx.paths, &dir)?;
                if written.is_empty() {
                    println!(
                        "no skill directory found (~/.claude and ~/.agents do not exist); use --dir"
                    );
                }
                for f in written {
                    println!("wrote {}", f.display());
                }
                Ok(())
            }
            SkillCmd::Show => {
                print!("{}", install::skill_md());
                Ok(())
            }
        },
    }
}

fn session_params(session_id: Option<String>) -> Value {
    match session_id {
        Some(id) => json!({"sessionId": id}),
        None => json!({}),
    }
}

fn instances(ctx: &Ctx) -> Result<()> {
    let (_, status) = ctx.connect()?;
    let all = &status.instances;
    let settling = status.settling().then(|| {
        format!(
            "note: the daemon started {}s ago; other browser profiles may still be connecting \
             (up to 30 seconds)",
            status.uptime_ms / 1000
        )
    });
    if ctx.json {
        println!("{}", serde_json::to_string_pretty(all)?);
        if let Some(note) = settling {
            eprintln!("{note}");
        }
        return Ok(());
    }
    if all.is_empty() {
        println!(
            "no instances connected (each browser profile needs the tab-triage extension loaded; \
             `tab-triage setup` prints the steps)"
        );
    }
    let dups = client::duplicate_names(all);
    for info in all {
        let ext = info.extension_version.as_deref().unwrap_or("?");
        println!(
            "{} | {} | extension {} | id {}",
            info.display_name(),
            info.browser.as_deref().unwrap_or("unknown browser"),
            ext,
            info.instance_id
        );
        if ext != VERSION {
            println!(
                "  warning: extension {ext} differs from this CLI ({VERSION}); run `tab-triage setup` and reload the extension"
            );
        }
        if let Some(name) = &info.name
            && dups.contains(name)
        {
            let prefix: String = info.instance_id.chars().take(8).collect();
            println!(
                "  warning: another connected instance is also named {name}, so this one is addressed by id only (`-i {prefix}`); give it its own name with `tab-triage -i {prefix} rename <name>`"
            );
        }
    }
    if status.version != VERSION {
        println!(
            "warning: the daemon is version {}, this CLI is {VERSION}; run `tab-triage daemon stop` so the next command starts a matching one",
            status.version
        );
    }
    if let Some(note) = settling {
        println!("{note}");
    }
    Ok(())
}

fn daemon_status(ctx: &Ctx) -> Result<()> {
    let Some((_, status)) = Daemon::running(&ctx.paths)? else {
        if ctx.json {
            println!("null");
        } else {
            println!("the daemon is not running");
        }
        return Ok(());
    };
    if ctx.json {
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    println!(
        "daemon {} | pid {} | ws://127.0.0.1:{}/link | up {}s | exits after {}s idle",
        status.version,
        status.pid,
        status.port,
        status.uptime_ms / 1000,
        status.idle_exit_ms / 1000
    );
    if status.instances.is_empty() {
        println!("no instances connected");
    }
    for i in &status.instances {
        println!(
            "  {} | {} | extension {} | id {}",
            i.display_name(),
            i.browser.as_deref().unwrap_or("unknown browser"),
            i.extension_version.as_deref().unwrap_or("?"),
            i.instance_id
        );
    }
    Ok(())
}

const UNNAMED_NOTE: &str = "This instance has no name yet, so it has no per-instance files. Name it on the extension's review page (\"Name this profile\") or with `tab-triage rename <name>`.";

fn read_context(path: PathBuf) -> (PathBuf, Option<String>) {
    let content = std::fs::read_to_string(&path).ok();
    (path, content)
}

fn snapshot(ctx: &Ctx, now: f64) -> Result<()> {
    let (inst, v) = ctx.call("snapshot", json!({}))?;
    let cache = SnapshotCache::from_snapshot(&v);
    if let Err(e) = snapshot_cache::save(&ctx.paths, &inst.instance_id, &cache) {
        eprintln!("note: could not save the snapshot for the stale-tab check: {e:#}");
    }
    // (heading, json key, path, content). An instance with no name yet has no
    // folder: its per-instance files are reported as unavailable, not created.
    let key = inst.key();
    let mut files: Vec<(&'static str, &'static str, Option<PathBuf>, Option<String>)> = Vec::new();
    let (path, content) = read_context(ctx.paths.global_agents());
    files.push(("Preferences", "global", Some(path), content));
    match &key {
        Some(key) => {
            let dir = ctx.paths.instance_dir(key);
            if let Err(e) = std::fs::create_dir_all(&dir) {
                eprintln!("note: could not create {}: {e}", dir.display());
            }
            let (path, content) = read_context(ctx.paths.instance_agents(key));
            files.push(("Instance preferences", "instance", Some(path), content));
            let (path, content) = read_context(ctx.paths.instance_memory(key));
            files.push(("Agent memory", "memory", Some(path), content));
        }
        None => {
            files.push(("Instance preferences", "instance", None, None));
            files.push(("Agent memory", "memory", None, None));
        }
    }
    if ctx.json {
        let mut context = serde_json::Map::new();
        for (_, k, path, content) in &files {
            context.insert((*k).into(), json!({"path": path, "content": content}));
        }
        let out = json!({"context": context, "snapshot": v});
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    let snap: Snapshot = serde_json::from_value(v).context("unexpected snapshot shape")?;
    let context: Vec<ContextFile> = files
        .into_iter()
        .map(|(heading, _, path, content)| match path {
            Some(path) => ContextFile {
                heading,
                display_path: ctx.paths.tilde(&path),
                content,
            },
            None => ContextFile {
                heading,
                display_path: "(none yet)".to_string(),
                content: Some(UNNAMED_NOTE.to_string()),
            },
        })
        .collect();
    let header = SnapshotHeader {
        instance: inst.display_name(),
        browser: inst.browser.as_deref().unwrap_or("unknown browser"),
    };
    print!("{}", format::snapshot(&snap, &header, &context, now));
    Ok(())
}

fn submit(ctx: &Ctx, mode: &str, args: SubmitArgs) -> Result<()> {
    let batches = match (args.file, args.action) {
        (Some(path), None) => {
            let text = if path == "-" {
                let mut s = String::new();
                std::io::stdin()
                    .read_to_string(&mut s)
                    .context("reading batches from stdin")?;
                s
            } else {
                std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?
            };
            actions::parse_batch_file(&text)?
        }
        (None, Some(action)) => {
            let b = action.to_batch_input();
            actions::validate_batch_input(&b)?;
            vec![b]
        }
        (Some(_), Some(_)) => bail!("give either --file or an action, not both"),
        (None, None) => bail!(
            "give an action (close, bookmark, group, ungroup, update-group, move, move-group) or --file"
        ),
    };
    let (daemon, inst) = ctx.select()?;
    let mut params = json!({"mode": mode, "batches": batches});
    if !args.force
        && let Some(cache) = snapshot_cache::load(&ctx.paths, &inst.instance_id)
    {
        params["expect"] = cache.expect_for(&batches);
    }
    let v = daemon
        .call(&inst.instance_id, "batch.submit", params)
        .map_err(with_hint)?;
    ctx.print(v, |list: Vec<Batch>| {
        list.iter()
            .map(format::submitted_batch)
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn paths(ctx: &Ctx) -> Result<()> {
    let p = &ctx.paths;
    // Per-instance paths need the instance's name, which only a running
    // daemon knows; this command does not start one.
    let selected = match Daemon::running(p)? {
        Some((_, status)) => client::select(&status.instances, ctx.instance.as_deref()).cloned(),
        None => Err(anyhow::anyhow!(
            "the daemon is not running (any other command starts it)"
        )),
    };
    let key = selected.as_ref().ok().and_then(|i| i.key());
    if ctx.json {
        let mut v = json!({
            "daemonSocket": p.daemon_socket(),
            "daemonLog": p.daemon_log(),
            "pairingFile": p.pairing_file(),
            "extensionDir": p.extension_dir(),
            "global": p.global_agents(),
        });
        if let Some(k) = &key {
            v["instance"] = json!(k);
            v["instancePreferences"] = json!(p.instance_agents(k));
            v["memory"] = json!(p.instance_memory(k));
        }
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    println!("daemon socket: {}", p.daemon_socket().display());
    println!("daemon log: {}", p.daemon_log().display());
    println!("pairing file: {}", p.pairing_file().display());
    println!("extension dir: {}", p.extension_dir().display());
    println!("preferences: {}", p.global_agents().display());
    match (&key, selected) {
        (Some(k), _) => {
            println!("instance preferences: {}", p.instance_agents(k).display());
            println!("agent memory: {}", p.instance_memory(k).display());
        }
        (None, Err(e)) => eprintln!("note: no instance selected, so no per-instance paths: {e:#}"),
        (None, Ok(_)) => eprintln!("note: {UNNAMED_NOTE}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(code: &str, message: &str) -> anyhow::Error {
        RpcError {
            code: code.into(),
            message: message.into(),
        }
        .into()
    }

    #[test]
    fn errors_get_hints() {
        assert_eq!(
            format!("{:#}", with_hint(rpc("not_loaded", "tab 7 is not loaded"))),
            format!("not_loaded: tab 7 is not loaded\n{LOAD_HINT}")
        );
        assert!(format!("{:#}", with_hint(rpc("stale", "1 tab changed"))).ends_with(STALE_HINT));
        assert_eq!(
            format!("{:#}", with_hint(rpc("not_found", "no tab 7"))),
            "not_found: no tab 7"
        );
    }
}
