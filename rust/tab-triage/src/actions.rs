//! Batch input: the shorthand subcommands and `--file` JSON, both validated
//! against the protocol's Action shapes.

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Map, Value, json};

pub const COLORS: &[&str] = &[
    "grey", "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Color {
    Grey,
    Blue,
    Red,
    Yellow,
    Green,
    Pink,
    Purple,
    Cyan,
    Orange,
}

impl Color {
    fn as_str(self) -> &'static str {
        COLORS[self as usize]
    }
}

/// One batch, written as a subcommand of `apply` / `propose`.
#[derive(Debug, Clone, Subcommand)]
pub enum ActionCmd {
    /// Close tabs.
    Close {
        #[command(flatten)]
        common: TabsArgs,
    },
    /// Bookmark tabs into a folder path, creating missing folders.
    Bookmark {
        /// Folder path, e.g. "Other Bookmarks/JIRA".
        #[arg(long)]
        folder: String,
        /// Close the tabs after bookmarking them.
        #[arg(long)]
        close: bool,
        #[command(flatten)]
        common: TabsArgs,
    },
    /// Add tabs to an existing group (--id) or a new one (--title).
    Group {
        /// Existing group id.
        #[arg(long, conflicts_with_all = ["title", "color", "window"], required_unless_present = "title")]
        id: Option<i64>,
        /// Title of a new group.
        #[arg(long)]
        title: Option<String>,
        /// Colour of the new group.
        #[arg(long, value_enum)]
        color: Option<Color>,
        /// Window for the new group (default: the first tab's window).
        #[arg(long)]
        window: Option<i64>,
        #[command(flatten)]
        common: TabsArgs,
    },
    /// Remove tabs from their groups.
    Ungroup {
        #[command(flatten)]
        common: TabsArgs,
    },
    /// Change a group's title, colour or collapsed state.
    UpdateGroup {
        group_id: i64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, value_enum)]
        color: Option<Color>,
        #[arg(long, action = clap::ArgAction::Set, value_name = "true|false")]
        collapsed: Option<bool>,
        #[command(flatten)]
        why: WhyArg,
    },
    /// Move tabs to an index (-1 = end), optionally in another window.
    Move {
        #[arg(long, allow_negative_numbers = true)]
        index: i64,
        #[arg(long)]
        window: Option<i64>,
        #[command(flatten)]
        common: TabsArgs,
    },
    /// Move a whole group to an index, optionally in another window.
    MoveGroup {
        group_id: i64,
        #[arg(long, allow_negative_numbers = true)]
        index: i64,
        #[arg(long)]
        window: Option<i64>,
        #[command(flatten)]
        why: WhyArg,
    },
}

#[derive(Debug, Clone, Args)]
pub struct WhyArg {
    /// Rationale shown to the user.
    #[arg(long)]
    pub why: String,
}

#[derive(Debug, Clone, Args)]
pub struct TabsArgs {
    #[command(flatten)]
    pub why: WhyArg,
    /// Tab ids.
    #[arg(required = true, value_name = "TAB")]
    pub tabs: Vec<i64>,
}

impl ActionCmd {
    /// The BatchInput JSON for this shorthand.
    pub fn to_batch_input(&self) -> Value {
        let (action, rationale, tabs): (Value, &str, Option<&[i64]>) = match self {
            ActionCmd::Close { common } => (
                json!({"type": "close"}),
                &common.why.why,
                Some(&common.tabs),
            ),
            ActionCmd::Bookmark {
                folder,
                close,
                common,
            } => {
                let mut a = json!({"type": "bookmark", "folder": folder});
                if *close {
                    a["close"] = json!(true);
                }
                (a, &common.why.why, Some(&common.tabs))
            }
            ActionCmd::Group {
                id,
                title,
                color,
                window,
                common,
            } => {
                let mut a = Map::new();
                a.insert("type".into(), json!("group"));
                if let Some(id) = id {
                    a.insert("groupId".into(), json!(id));
                }
                if let Some(t) = title {
                    a.insert("title".into(), json!(t));
                }
                if let Some(c) = color {
                    a.insert("color".into(), json!(c.as_str()));
                }
                if let Some(w) = window {
                    a.insert("windowId".into(), json!(w));
                }
                (Value::Object(a), &common.why.why, Some(&common.tabs))
            }
            ActionCmd::Ungroup { common } => (
                json!({"type": "ungroup"}),
                &common.why.why,
                Some(&common.tabs),
            ),
            ActionCmd::UpdateGroup {
                group_id,
                title,
                color,
                collapsed,
                why,
            } => {
                let mut a = Map::new();
                a.insert("type".into(), json!("update_group"));
                a.insert("groupId".into(), json!(group_id));
                if let Some(t) = title {
                    a.insert("title".into(), json!(t));
                }
                if let Some(c) = color {
                    a.insert("color".into(), json!(c.as_str()));
                }
                if let Some(c) = collapsed {
                    a.insert("collapsed".into(), json!(c));
                }
                (Value::Object(a), &why.why, None)
            }
            ActionCmd::Move {
                index,
                window,
                common,
            } => {
                let mut a = json!({"type": "move", "index": index});
                if let Some(w) = window {
                    a["windowId"] = json!(w);
                }
                (a, &common.why.why, Some(&common.tabs))
            }
            ActionCmd::MoveGroup {
                group_id,
                index,
                window,
                why,
            } => {
                let mut a = json!({"type": "move_group", "groupId": group_id, "index": index});
                if let Some(w) = window {
                    a["windowId"] = json!(w);
                }
                (a, &why.why, None)
            }
        };
        let mut b = json!({"rationale": rationale, "action": action});
        if let Some(tabs) = tabs {
            b["tabs"] = json!(tabs);
        }
        b
    }
}

/// Help for `apply` / `propose`: the `--file` shape by example. A unit test
/// checks the JSON below against `validate_batch_input`.
pub const FILE_HELP: &str = r#"--file <PATH> (or - for stdin) holds one BatchInput object or an array of them:
[
  {"rationale": "PR #412 merged; its review tabs", "action": {"type": "close"}, "tabs": [101, 102]},
  {"rationale": "Reference worth keeping", "action": {"type": "bookmark", "folder": "Other Bookmarks/Docs", "close": true}, "tabs": [103]},
  {"rationale": "Release planning", "action": {"type": "group", "title": "Release", "color": "blue"}, "tabs": [104, 105]}
]
update_group and move_group take no "tabs"."#;

/// Parse `--file` content: one BatchInput object or an array of them.
pub fn parse_batch_file(text: &str) -> Result<Vec<Value>> {
    let v: Value = serde_json::from_str(text).context("batch file is not valid JSON")?;
    let batches = match v {
        Value::Array(a) => a,
        obj @ Value::Object(_) => vec![obj],
        _ => bail!("batch file must hold a BatchInput object or an array of them"),
    };
    if batches.is_empty() {
        bail!("batch file holds an empty array");
    }
    for (i, b) in batches.iter().enumerate() {
        validate_batch_input(b).with_context(|| format!("batch {}", i + 1))?;
    }
    Ok(batches)
}

const TAB_ACTIONS: &[&str] = &["close", "bookmark", "group", "ungroup", "move"];
const GROUP_ACTIONS: &[&str] = &["update_group", "move_group"];

/// Check one BatchInput against the protocol.
pub fn validate_batch_input(b: &Value) -> Result<()> {
    let obj = b.as_object().context("must be an object")?;
    for k in obj.keys() {
        if !["rationale", "action", "tabs"].contains(&k.as_str()) {
            bail!("unknown field {k:?} (expected rationale, action, tabs)");
        }
    }
    match obj.get("rationale") {
        Some(Value::String(s)) if !s.trim().is_empty() => {}
        Some(Value::String(_)) => bail!("rationale must not be empty"),
        Some(_) => bail!("rationale must be a string"),
        None => bail!("missing field \"rationale\""),
    }
    let action = obj.get("action").context("missing field \"action\"")?;
    let ty = validate_action(action).context("action")?;
    let group_level = GROUP_ACTIONS.contains(&ty);
    match obj.get("tabs") {
        None if group_level => {}
        None => bail!("missing field \"tabs\" (required for {ty})"),
        Some(_) if group_level => bail!("tabs must be omitted for {ty}"),
        Some(Value::Array(a)) => {
            if a.is_empty() {
                bail!("tabs must not be empty");
            }
            for (i, t) in a.iter().enumerate() {
                if t.as_i64().is_none() {
                    bail!("tabs[{i}]: {t} is not an integer tab id");
                }
            }
        }
        Some(_) => bail!("tabs must be an array of tab ids"),
    }
    Ok(())
}

/// Check an Action and return its type.
pub fn validate_action(a: &Value) -> Result<&'static str> {
    let obj = a.as_object().context("must be an object")?;
    let ty = match obj.get("type") {
        Some(Value::String(t)) => t.as_str(),
        Some(_) => bail!("type must be a string"),
        None => bail!("missing field \"type\""),
    };
    let Some(ty) = TAB_ACTIONS
        .iter()
        .chain(GROUP_ACTIONS)
        .find(|t| **t == ty)
        .copied()
    else {
        bail!(
            "unknown type {ty:?} (expected one of {})",
            TAB_ACTIONS
                .iter()
                .chain(GROUP_ACTIONS)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        );
    };
    let (required, optional): (&[&str], &[&str]) = match ty {
        "close" | "ungroup" => (&[], &[]),
        "bookmark" => (&["folder"], &["close"]),
        "group" => (&[], &["groupId", "title", "color", "windowId"]),
        "update_group" => (&["groupId"], &["title", "color", "collapsed"]),
        "move" => (&["index"], &["windowId"]),
        "move_group" => (&["groupId", "index"], &["windowId"]),
        _ => unreachable!(),
    };
    for k in obj.keys().filter(|k| *k != "type") {
        if !required.contains(&k.as_str()) && !optional.contains(&k.as_str()) {
            let mut allowed: Vec<&str> = required.iter().chain(optional).copied().collect();
            if allowed.is_empty() {
                allowed.push("(none)");
            }
            bail!(
                "unknown field {k:?} for {ty} (allowed: {})",
                allowed.join(", ")
            );
        }
    }
    for k in required {
        if !obj.contains_key(*k) {
            bail!("missing field {k:?} for {ty}");
        }
    }
    for (k, v) in obj.iter().filter(|(k, _)| *k != "type") {
        check_field(k, v)?;
    }
    match ty {
        "group" => {
            let has_id = obj.contains_key("groupId");
            if has_id {
                for k in ["title", "color", "windowId"] {
                    if obj.contains_key(k) {
                        bail!("group takes either groupId or title/color/windowId, not both ({k})");
                    }
                }
            } else if !obj.contains_key("title") {
                bail!("group needs groupId (existing group) or title (new group)");
            }
        }
        "update_group" => {
            if !["title", "color", "collapsed"]
                .iter()
                .any(|k| obj.contains_key(*k))
            {
                bail!("update_group needs at least one of title, color, collapsed");
            }
        }
        _ => {}
    }
    Ok(ty)
}

fn check_field(k: &str, v: &Value) -> Result<()> {
    match k {
        "folder" => match v.as_str() {
            Some(s) if !s.trim().is_empty() => Ok(()),
            Some(_) => bail!("folder must not be empty"),
            None => bail!("folder must be a string"),
        },
        "title" => v.as_str().map(|_| ()).context("title must be a string"),
        "close" | "collapsed" => v
            .as_bool()
            .map(|_| ())
            .with_context(|| format!("{k} must be true or false")),
        "groupId" | "windowId" => v
            .as_i64()
            .map(|_| ())
            .with_context(|| format!("{k} must be an integer")),
        "index" => match v.as_i64() {
            Some(i) if i >= -1 => Ok(()),
            Some(_) => bail!("index must be -1 (end) or a non-negative integer"),
            None => bail!("index must be an integer"),
        },
        "color" => match v.as_str() {
            Some(c) if COLORS.contains(&c) => Ok(()),
            _ => bail!(
                "color {v} is not a colour (expected one of {})",
                COLORS.join(" ")
            ),
        },
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct T {
        #[command(subcommand)]
        a: ActionCmd,
    }

    fn short(args: &[&str]) -> Result<Value, clap::Error> {
        let mut v = vec!["t"];
        v.extend_from_slice(args);
        T::try_parse_from(v).map(|t| t.a.to_batch_input())
    }

    #[test]
    fn shorthand_forms() {
        assert_eq!(
            short(&["close", "--why", "done", "101", "102"]).unwrap(),
            json!({"rationale": "done", "action": {"type": "close"}, "tabs": [101, 102]})
        );
        assert_eq!(
            short(&[
                "bookmark",
                "--folder",
                "Other Bookmarks/JIRA",
                "--close",
                "--why",
                "r",
                "5"
            ])
            .unwrap(),
            json!({"rationale": "r", "action": {"type": "bookmark", "folder": "Other Bookmarks/JIRA", "close": true}, "tabs": [5]})
        );
        assert_eq!(
            short(&[
                "group",
                "--title",
                "Terraform",
                "--color",
                "blue",
                "--window",
                "2",
                "--why",
                "r",
                "1",
                "2"
            ])
            .unwrap()["action"],
            json!({"type": "group", "title": "Terraform", "color": "blue", "windowId": 2})
        );
        assert_eq!(
            short(&["group", "--id", "12", "--why", "r", "1"]).unwrap()["action"],
            json!({"type": "group", "groupId": 12})
        );
        assert_eq!(
            short(&[
                "update-group",
                "12",
                "--collapsed",
                "false",
                "--color",
                "red",
                "--why",
                "r"
            ])
            .unwrap(),
            json!({"rationale": "r", "action": {"type": "update_group", "groupId": 12, "color": "red", "collapsed": false}})
        );
        assert_eq!(
            short(&[
                "move", "--index", "-1", "--window", "2", "--why", "r", "101"
            ])
            .unwrap()["action"],
            json!({"type": "move", "index": -1, "windowId": 2})
        );
        assert_eq!(
            short(&["move-group", "12", "--index", "0", "--why", "r"]).unwrap(),
            json!({"rationale": "r", "action": {"type": "move_group", "groupId": 12, "index": 0}})
        );
        for b in [
            short(&["close", "--why", "x", "1"]).unwrap(),
            short(&["ungroup", "--why", "x", "1"]).unwrap(),
            short(&["move-group", "1", "--index", "-1", "--why", "x"]).unwrap(),
        ] {
            validate_batch_input(&b).unwrap();
        }
    }

    #[test]
    fn shorthand_rejects() {
        assert!(short(&["close", "101"]).is_err(), "--why is required");
        assert!(short(&["close", "--why", "x"]).is_err(), "tabs required");
        assert!(short(&["group", "--why", "x", "1"]).is_err(), "id or title");
        assert!(short(&["group", "--id", "3", "--title", "t", "--why", "x", "1"]).is_err());
        assert!(
            short(&[
                "group", "--title", "t", "--color", "bleu", "--why", "x", "1"
            ])
            .is_err()
        );
        assert!(short(&["update-group", "1", "--collapsed", "maybe", "--why", "x"]).is_err());
    }

    #[test]
    fn file_help_example_is_valid() {
        let start = FILE_HELP.find("\n[").unwrap() + 1;
        let end = FILE_HELP.find("\n]").unwrap() + 2;
        let batches = parse_batch_file(&FILE_HELP[start..end]).unwrap();
        let types: Vec<&str> = batches
            .iter()
            .map(|b| b["action"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["close", "bookmark", "group"]);
    }

    fn file_err(text: &str) -> String {
        format!("{:#}", parse_batch_file(text).unwrap_err())
    }

    #[test]
    fn file_form_accepts_object_and_array() {
        let one = r#"{"rationale": "r", "action": {"type": "close"}, "tabs": [1, 2]}"#;
        assert_eq!(parse_batch_file(one).unwrap().len(), 1);
        let two = r#"[
            {"rationale": "r", "action": {"type": "bookmark", "folder": "A/B", "close": false}, "tabs": [1]},
            {"rationale": "r", "action": {"type": "update_group", "groupId": 4, "title": "x"}}
        ]"#;
        let parsed = parse_batch_file(two).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1]["action"]["title"], "x");
    }

    #[test]
    fn file_form_precise_errors() {
        let e = file_err(r#"{"rationale": "r", "action": {"type": "smash"}, "tabs": [1]}"#);
        assert!(e.contains("batch 1: action: unknown type \"smash\""), "{e}");
        let e = file_err(
            r#"[{"rationale": "r", "action": {"type": "close"}, "tabs": [1]},
                {"rationale": "r", "action": {"type": "group", "title": "t", "color": "bleu"}, "tabs": [1]}]"#,
        );
        assert!(
            e.contains("batch 2: action: color \"bleu\" is not a colour"),
            "{e}"
        );
        let e = file_err(r#"{"rationale": "r", "action": {"type": "bookmark"}, "tabs": [1]}"#);
        assert!(e.contains("missing field \"folder\" for bookmark"), "{e}");
        let e = file_err(r#"{"action": {"type": "close"}, "tabs": [1]}"#);
        assert!(e.contains("missing field \"rationale\""), "{e}");
        let e = file_err(r#"{"rationale": "r", "action": {"type": "close"}}"#);
        assert!(e.contains("missing field \"tabs\""), "{e}");
        let e = file_err(r#"{"rationale": "r", "action": {"type": "close"}, "tabs": ["a"]}"#);
        assert!(e.contains("tabs[0]"), "{e}");
        let e = file_err(
            r#"{"rationale": "r", "action": {"type": "move_group", "groupId": 1, "index": 0}, "tabs": [1]}"#,
        );
        assert!(e.contains("tabs must be omitted"), "{e}");
        let e = file_err(
            r#"{"rationale": "r", "action": {"type": "close", "folder": "x"}, "tabs": [1]}"#,
        );
        assert!(e.contains("unknown field \"folder\" for close"), "{e}");
        let e = file_err(
            r#"{"rationale": "r", "action": {"type": "group", "groupId": 1, "title": "x"}, "tabs": [1]}"#,
        );
        assert!(e.contains("either groupId or title"), "{e}");
        let e = file_err(r#"{"rationale": "r", "action": {"type": "update_group", "groupId": 1}}"#);
        assert!(e.contains("at least one of"), "{e}");
        let e =
            file_err(r#"{"rationale": "r", "action": {"type": "move", "index": -2}, "tabs": [1]}"#);
        assert!(e.contains("index must be -1"), "{e}");
        assert!(file_err("[]").contains("empty array"));
        assert!(file_err("3").contains("BatchInput"));
        assert!(file_err("{").contains("not valid JSON"));
    }
}
