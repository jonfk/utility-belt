//! Command-line interface: argument definitions and command dispatch.

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{ArgGroup, Parser, Subcommand};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::actions::{self, ActionCmd};
use crate::client::{self, Instance, RpcError};
use crate::format::{self, ContextFile, SnapshotHeader, now_ms};
use crate::install;
use crate::model::{Batch, BookmarkNode, Content, Session, SessionSummary, Snapshot, WaitResult};
use crate::paths::{Paths, VERSION};
use crate::snapshot_cache::{self, SnapshotCache};

/// Read and organize browser tabs through the tab-triage extension.
///
/// Each browser profile with the extension loaded is one instance. Commands
/// talk to the only connected instance, or the one named by --instance.
#[derive(Debug, Parser)]
#[command(name = "tab-triage", version, about, long_about)]
pub struct Cli {
    /// Instance to talk to: exact name, or a unique prefix of a name or id.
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
    /// Rename the selected instance.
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
    Apply(SubmitArgs),
    /// Propose one batch for the user to review (shorthand subcommand or --file).
    Propose(SubmitArgs),
    /// List pending proposals.
    Proposals {
        /// Session id (default: all sessions).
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
    /// Undo a batch, or with --session every undoable batch of a session.
    Undo {
        #[arg(required_unless_present = "session")]
        batch_id: Option<String>,
        /// Undo a whole session (default: the current one).
        #[arg(long, num_args = 0..=1, value_name = "ID", conflicts_with = "batch_id")]
        session: Option<Option<String>>,
    },
    /// Wait until the user finishes reviewing (Done, nothing pending, or timeout).
    Wait {
        /// Seconds to wait.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Open the review page in the browser.
    Review,
    /// Print the socket, extension and context file locations.
    Paths,
    /// Install the extension files, native host manifests and skill.
    Setup {
        /// Extra directory to write the native host manifest into (repeatable).
        #[arg(long, value_name = "DIR")]
        manifest_dir: Vec<PathBuf>,
    },
    /// Remove the host manifests, extension files and installed skills.
    Uninstall {
        /// Extra manifest directory used with `setup --manifest-dir` (repeatable).
        #[arg(long, value_name = "DIR")]
        manifest_dir: Vec<PathBuf>,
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
    Show { session_id: Option<String> },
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

struct Ctx {
    paths: Paths,
    instance: Option<String>,
    json: bool,
}

impl Ctx {
    fn select(&self) -> Result<Instance> {
        let all = client::discover(&self.paths);
        client::select(&all, self.instance.as_deref()).cloned()
    }

    fn call(&self, method: &str, params: Value) -> Result<(Instance, Value)> {
        let inst = self.select()?;
        let v = client::call(&inst.socket, method, params)?;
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
            SessionCmd::Show { session_id } => {
                ctx.run("session.show", session_params(session_id), |s: Session| {
                    format::session_block(&s, now)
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
                    format::session_block(&s, now)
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
                    format::session_block(&w.session, now_ms())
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
        Command::Setup { manifest_dir } => {
            print!("{}", install::setup(&ctx.paths, &manifest_dir)?);
            Ok(())
        }
        Command::Uninstall { manifest_dir } => {
            print!("{}", install::uninstall(&ctx.paths, &manifest_dir)?);
            Ok(())
        }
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
    let all = client::discover(&ctx.paths);
    if ctx.json {
        let infos: Vec<&client::InstanceInfo> = all.iter().map(|i| &i.info).collect();
        println!("{}", serde_json::to_string_pretty(&infos)?);
        return Ok(());
    }
    if all.is_empty() {
        println!(
            "no instances connected (the browser must be running with the tab-triage extension \
             loaded; see `tab-triage setup`)"
        );
        return Ok(());
    }
    for i in &all {
        let info = &i.info;
        let ext = info.extension_version.as_deref().unwrap_or("?");
        let host = info.host_version.as_deref().unwrap_or("?");
        println!(
            "{} | {} | profile {} | extension {} | host {} | id {}",
            info.display_name(),
            info.browser.as_deref().unwrap_or("unknown browser"),
            info.profile_name.as_deref().unwrap_or("unknown"),
            ext,
            host,
            info.instance_id
        );
        if ext != host {
            println!(
                "  warning: extension {ext} and host {host} differ; run `tab-triage setup` and reload the extension"
            );
        }
        if host != VERSION {
            println!(
                "  warning: host {host} differs from this CLI ({VERSION}); restart the browser to respawn the host"
            );
        }
        if let Some(name) = &info.name
            && all.iter().any(|o| {
                o.info.instance_id != info.instance_id && o.info.name.as_ref() == Some(name)
            })
        {
            let prefix: String = info.instance_id.chars().take(8).collect();
            println!(
                "  warning: another connected instance is also named {name}; give this one its own name with `tab-triage -i {prefix} rename <name>`"
            );
        }
    }
    Ok(())
}

const UNNAMED_NOTE: &str = "This instance has no name yet, so it has no per-instance files. It names itself within a minute of first loading; `tab-triage rename <name>` names it now.";

fn read_context(path: PathBuf) -> (PathBuf, Option<String>) {
    let content = std::fs::read_to_string(&path).ok();
    (path, content)
}

fn snapshot(ctx: &Ctx, now: f64) -> Result<()> {
    let (inst, v) = ctx.call("snapshot", json!({}))?;
    let cache = SnapshotCache::from_snapshot(&v);
    if let Err(e) = snapshot_cache::save(&ctx.paths, &inst.info.instance_id, &cache) {
        eprintln!("note: could not save the snapshot for the stale-tab check: {e:#}");
    }
    // (heading, json key, path, content). An instance with no name yet has no
    // folder: its per-instance files are reported as unavailable, not created.
    let key = inst.info.key();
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
        instance: inst.info.display_name(),
        browser: inst.info.browser.as_deref().unwrap_or("unknown browser"),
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
    let inst = ctx.select()?;
    let mut params = json!({"mode": mode, "batches": batches});
    if !args.force
        && let Some(cache) = snapshot_cache::load(&ctx.paths, &inst.info.instance_id)
    {
        params["expect"] = cache.expect_for(&batches);
    }
    let v = client::call(&inst.socket, "batch.submit", params).map_err(|e| {
        match e.downcast_ref::<RpcError>() {
            Some(rpc) if rpc.code == "stale" => anyhow::anyhow!("{rpc}\n{STALE_HINT}"),
            _ => e,
        }
    })?;
    ctx.print(v, |list: Vec<Batch>| {
        list.iter()
            .map(format::submitted_batch)
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn paths(ctx: &Ctx) -> Result<()> {
    let p = &ctx.paths;
    let selected = ctx.select();
    let key = selected.as_ref().ok().and_then(|i| i.info.key());
    if ctx.json {
        let mut v = json!({
            "socketDir": p.run_dir(),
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
    println!("socket dir: {}", p.run_dir().display());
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
