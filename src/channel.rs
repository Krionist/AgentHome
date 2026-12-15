//! Agent channels: chat rooms per project (`shop`), repo (`shop/be`) and task (`task-12`),
//! plus the global one (`global`, every agent of every project).
//! Membership is derived from the config and the tasks; messages are append-only JSONL files.

use crate::config::{Agent, Config, state_dir};
use crate::launch::{self, State};
use crate::tasks::{self, Status, Task};
use crate::tmux;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Sender name of messages typed by the user (TUI / CLI).
pub const USER: &str = "user";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub channel: String,
    pub ts: i64,
    pub from: String,
    pub text: String,
    /// Agent ids tagged with `@`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
}

/// Name of the channel every agent is a member of.
pub const GLOBAL: &str = "global";

enum Kind<'a> {
    Global,
    Project(&'a str),
    Repo(&'a str),
    Task(u32),
}

// ponytail: a project named `task-N` or `global` reads as that channel instead; not guarded.
fn kind(ch: &str) -> Kind<'_> {
    if ch == GLOBAL {
        Kind::Global
    } else if let Some(n) = ch.strip_prefix("task-").and_then(|n| n.parse().ok()) {
        Kind::Task(n)
    } else if ch.contains('/') {
        Kind::Repo(ch)
    } else {
        Kind::Project(ch)
    }
}

/// `#shop/be` or `shop/be` → `shop/be`.
pub fn normalize(ch: &str) -> String {
    ch.trim().trim_start_matches('#').to_string()
}

pub fn file(ch: &str) -> PathBuf {
    state_dir()
        .join("channels")
        .join(format!("{}.jsonl", ch.replace('/', "__")))
}

fn append_line(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).with_context(|| format!("cannot create: {}", d.display()))?;
    }
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    // One write on an O_APPEND file: concurrent writers (one MCP process per agent) don't mix lines.
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .with_context(|| format!("not writable: {}", path.display()))
}

fn parse(text: &str) -> Vec<Message> {
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// All messages of a channel (a missing file: none).
pub fn messages(ch: &str) -> Vec<Message> {
    parse(&fs::read_to_string(file(ch)).unwrap_or_default())
}

fn top_task(tasks: &[Task], id: u32) -> u32 {
    tasks::get(tasks, id).and_then(|t| t.parent).unwrap_or(id)
}

/// The agent's own channel: its repo's, or its project's for a project-level agent.
pub fn home(agent_id: &str) -> String {
    let base = agent_id.split('~').next().unwrap_or(agent_id);
    let parts: Vec<&str> = base.split('/').collect();
    if parts.len() == 3 {
        format!("{}/{}", parts[0], parts[1])
    } else {
        parts[0].to_string()
    }
}

/// Channels of an agent (instance suffix ignored): global, project, repo (repo-level agents) and the
/// channels of its open tasks. Needs no config, so the hook can use it.
pub fn channels_of(agent_id: &str, tasks: &[Task]) -> Vec<String> {
    let base = agent_id.split('~').next().unwrap_or(agent_id);
    let mut v = vec![
        GLOBAL.to_string(),
        base.split('/').next().unwrap_or(base).to_string(),
    ];
    let h = home(base);
    if !v.contains(&h) {
        v.push(h);
    }
    for t in tasks {
        if t.assignee.as_deref() == Some(base) && t.status != Status::Done && !t.archived {
            let ch = format!("task-{}", top_task(tasks, t.id));
            if !v.contains(&ch) {
                v.push(ch);
            }
        }
    }
    v
}

/// The members (1st instances) of a channel; an unknown channel is an error.
pub fn members<'a>(cfg: &'a Config, tasks: &[Task], ch: &str) -> Result<Vec<&'a Agent>> {
    match kind(ch) {
        Kind::Global => Ok(cfg.agents().collect()),
        Kind::Task(n) => {
            if tasks::get(tasks, n).is_none() {
                bail!("no such channel: #{ch} (task #{n} does not exist)");
            }
            let ids: Vec<&str> = tasks
                .iter()
                .filter(|t| t.id == n || t.parent == Some(n))
                .filter_map(|t| t.assignee.as_deref())
                .collect();
            Ok(cfg
                .agents()
                .filter(|a| ids.contains(&a.id.as_str()))
                .collect())
        }
        Kind::Repo(id) => match cfg
            .projects
            .iter()
            .flat_map(|p| &p.repos)
            .find(|r| r.id == id)
        {
            Some(r) => Ok(r.agents.iter().collect()),
            None => bail!("no such channel: #{ch} (no such repo)"),
        },
        Kind::Project(name) => match cfg.projects.iter().find(|p| p.name == name) {
            Some(p) => Ok(p
                .agents
                .iter()
                .chain(p.repos.iter().flat_map(|r| &r.agents))
                .collect()),
            None => bail!("no such channel: #{ch} (no such project)"),
        },
    }
}

/// Agent ids tagged in `text`: `@name` (a member's name), `@project/repo/name` (full id) or `@all`.
/// The sender is never tagged. Unknown or ambiguous tags are errors.
pub fn resolve_mentions(text: &str, members: &[&Agent], sender: &str) -> Result<Vec<String>> {
    let sender = sender.split('~').next().unwrap_or(sender);
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: &str| {
        if id != sender && !out.iter().any(|x| x == id) {
            out.push(id.to_string());
        }
    };
    let word = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '/');
    let mut prev: Option<char> = None;
    for (i, c) in text.char_indices() {
        let starts = c == '@' && !prev.is_some_and(|p| p.is_alphanumeric() || p == '_');
        prev = Some(c);
        if !starts {
            continue;
        }
        let tag: String = text[i + 1..].chars().take_while(|&c| word(c)).collect();
        let tag = tag.trim_end_matches(['-', '/']);
        if tag.is_empty() {
            continue;
        }
        if members.is_empty() {
            bail!(
                "@{tag}: there are no agents on this channel to tag (add one in the TUI with `a`)"
            );
        }
        if tag == "all" {
            members.iter().for_each(|a| push(&a.id));
            continue;
        }
        let hits: Vec<&&Agent> = members
            .iter()
            .filter(|a| a.id == tag || a.name == tag)
            .collect();
        let names = || {
            members
                .iter()
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        match hits.as_slice() {
            [a] => push(&a.id),
            [] => bail!("@{tag} is not on this channel (members: {})", names()),
            _ => bail!(
                "@{tag} is ambiguous, use the full id: {}",
                hits.iter()
                    .map(|a| a.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
    Ok(out)
}

/// `[12-07 10:48] shop/be/dev: text`
pub fn format(m: &Message) -> String {
    use chrono::TimeZone;
    let when = chrono::Local
        .timestamp_opt(m.ts, 0)
        .single()
        .map(|t| t.format("%m-%d %H:%M").to_string())
        .unwrap_or_default();
    format!("[{when}] {}: {}", m.from, m.text)
}

/// The text a tagged agent gets (hook context or first prompt of a stopped agent).
fn tag_text(m: &Message) -> String {
    let from = if m.from == USER {
        "the user, posted on the channel".to_string()
    } else {
        format!("your teammate agent {}", m.from)
    };
    format!(
        "AgentHome channel #{} (a message from {from}): you were tagged.\n\n{}\n\nReply or report with the channel_post tool on #{} if needed.",
        m.channel,
        m.text.trim(),
        m.channel
    )
}

fn inbox(agent_id: &str) -> PathBuf {
    state_dir().join(agent_id).join("inbox.jsonl")
}

/// Hook side: takes the tagged messages waiting for the agent (clears the inbox).
// ponytail: no lock between a poster appending and the hook draining; a tag landing in between is lost.
fn drain_inbox(agent_id: &str) -> Vec<Message> {
    let f = inbox(agent_id);
    let v = parse(&fs::read_to_string(&f).unwrap_or_default());
    if !v.is_empty() {
        let _ = fs::remove_file(&f);
    }
    v
}

/// Posts `text` to `ch` as `from` and notifies the tagged agents: a stopped one is started with
/// the message, an idle/done one gets a line typed in, a working/blocked one gets it at its next
/// hook event. Untagged posts wake nobody. Returns a summary.
// ponytail: nothing stops two agents tagging each other forever; rate-limit if it happens.
pub fn post(cfg: &Config, ch: &str, from: &str, text: &str) -> Result<String> {
    let ch = normalize(ch);
    let text = text.trim();
    if text.is_empty() {
        bail!("the message is empty");
    }
    let all = tasks::load(&tasks::default_path()).unwrap_or_default();
    let members = members(cfg, &all, &ch)?;
    let mentions = resolve_mentions(text, &members, from)?;
    let m = Message {
        channel: ch.clone(),
        ts: tasks::now(),
        from: from.to_string(),
        text: text.to_string(),
        mentions,
    };
    append_line(&file(&ch), &m)?;
    let running = tmux::sessions();
    let notes: Vec<String> = m
        .mentions
        .iter()
        .map(|id| match notify(cfg, id, &m, &running) {
            Ok(s) => format!("@{id} {s}"),
            Err(e) => format!("@{id} not notified: {e:#}"),
        })
        .collect();
    let mut out = format!("posted to #{ch}");
    if !notes.is_empty() {
        out += &format!(" ({})", notes.join(", "));
    }
    Ok(out)
}

fn notify(
    cfg: &Config,
    id: &str,
    m: &Message,
    running: &std::collections::HashSet<String>,
) -> Result<&'static str> {
    let a = cfg.agent(id)?;
    match State::of(cfg, a, 1, running) {
        State::Invalid => bail!("invalid agent"),
        State::Stopped => {
            if m.from != USER {
                crate::prefs::mem_start_guard()?; // agents' tags come over MCP
            }
            let mut a = a.clone();
            a.prompt = Some(tag_text(m));
            a.prompt_is_task = true; // passed even when the saved session is resumed
            launch::start(cfg, &a, 1)?;
            Ok("started")
        }
        st => {
            append_line(&inbox(id), m)?;
            if !st.should_wake() {
                return Ok("will see it at its next step");
            }
            let first: String = m
                .text
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(80)
                .collect();
            tmux::send_line(
                &cfg.instance_session(a, 1),
                &format!("#{}: {} tagged you: {first}", m.channel, m.from),
            )?;
            Ok("woken")
        }
    }
}

/// Read cursors and the last unread counts told by the hook: `<agent dir>/channels.json`.
#[derive(Default, Serialize, Deserialize)]
struct Cursors {
    #[serde(default)]
    read: BTreeMap<String, u64>,
    #[serde(default)]
    noted: BTreeMap<String, usize>,
}

fn cursors_file(agent_id: &str) -> PathBuf {
    state_dir().join(agent_id).join("channels.json")
}

fn load_cursors(agent_id: &str) -> Cursors {
    fs::read_to_string(cursors_file(agent_id))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_cursors(agent_id: &str, c: &Cursors) {
    let f = cursors_file(agent_id);
    if let Some(d) = f.parent() {
        let _ = fs::create_dir_all(d);
    }
    let _ = fs::write(f, serde_json::to_string(c).unwrap_or_default());
}

/// Messages of `ch` from others that `agent_id` has not read yet.
fn unread_in(c: &Cursors, agent_id: &str, ch: &str) -> (Vec<Message>, u64) {
    let off = c.read.get(ch).copied().unwrap_or(0);
    let (text, end) = tasks::read_new_lines(&file(ch), off);
    let me = agent_id.split('~').next().unwrap_or(agent_id);
    let v = parse(&text)
        .into_iter()
        .filter(|m| m.from.split('~').next() != Some(me))
        .collect();
    (v, end)
}

pub fn unread_count(agent_id: &str, ch: &str) -> usize {
    unread_in(&load_cursors(agent_id), agent_id, ch).0.len()
}

/// The unread messages of `ch` (`all`: the last 50 instead), marking everything read.
pub fn read(agent_id: &str, ch: &str, all: bool) -> String {
    let mut c = load_cursors(agent_id);
    let (unread, end) = unread_in(&c, agent_id, ch);
    let v = if all {
        let m = messages(ch);
        m[m.len().saturating_sub(50)..].to_vec()
    } else {
        unread
    };
    c.read.insert(ch.to_string(), end);
    c.noted.remove(ch);
    save_cursors(agent_id, &c);
    if v.is_empty() {
        return format!("no {}messages on #{ch}", if all { "" } else { "new " });
    }
    v.iter().map(format).collect::<Vec<_>>().join("\n")
}

/// Hook side: tagged messages in full, plus a line about channels whose unread count changed
/// since the last time the agent was told. `None`: nothing to tell.
pub fn hook_text(agent_id: &str, tasks: &[Task]) -> Option<String> {
    let mut parts: Vec<String> = drain_inbox(agent_id).iter().map(tag_text).collect();
    let mut c = load_cursors(agent_id);
    let mut unread = Vec::new();
    for ch in channels_of(agent_id, tasks) {
        let n = unread_in(&c, agent_id, &ch).0.len();
        if n > 0 && c.noted.get(&ch) != Some(&n) {
            unread.push(format!("#{ch} {n}"));
        }
        if n == 0 {
            c.noted.remove(&ch);
        } else {
            c.noted.insert(ch, n);
        }
    }
    save_cursors(agent_id, &c);
    if !unread.is_empty() {
        parts.push(format!(
            "AgentHome channels: unread messages on {} (read them with the channel_read tool when useful).",
            unread.join(", ")
        ));
    }
    (!parts.is_empty()).then(|| parts.join("\n\n---\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    fn fixture(tag: &str) -> (Config, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("agenthome-chan-{tag}-{}", std::process::id()));
        config::write(
            &base.join("projects.toml"),
            "[settings]\ntmux_prefix = \"chantest\"\n[[project]]\nname = \"shop\"\nfile = \"shop.toml\"\n",
        );
        config::write(&base.join("agents.toml"), "[[type]]\nname = \"dev\"\n");
        config::write(
            &base.join("shop.toml"),
            "[[repo]]\nname = \"be\"\npath = \".\"\n[[repo]]\nname = \"fe\"\npath = \".\"\n",
        );
        config::write(
            &base.join("agents.json"),
            r#"[{"name":"pm","type":"dev","project":"shop"},
                {"name":"dev","type":"dev","project":"shop","repo":"be"},
                {"name":"rev","type":"dev","project":"shop","repo":"be"},
                {"name":"dev","type":"dev","project":"shop","repo":"fe"}]"#,
        );
        config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.join("state")));
        let cfg =
            Config::load_with(&base.join("projects.toml"), &base.join("agents.json")).unwrap();
        (cfg, base)
    }

    fn task(id: u32, assignee: &str, parent: Option<u32>, status: Status) -> Task {
        let mut t: Task = serde_json::from_value(serde_json::json!({
            "id": id, "project": "shop", "title": "t", "status": "todo"
        }))
        .unwrap();
        t.assignee = Some(assignee.into());
        t.parent = parent;
        t.status = status;
        t
    }

    fn ids(v: &[&Agent]) -> Vec<String> {
        v.iter().map(|a| a.id.clone()).collect()
    }

    #[test]
    fn channels_and_members() {
        let (cfg, base) = fixture("members");
        let ts = vec![
            task(1, "shop/be/dev", None, Status::Doing),
            task(2, "shop/fe/dev", Some(1), Status::Doing),
            task(3, "shop/be/dev", None, Status::Done),
        ];
        assert_eq!(
            channels_of("shop/be/dev~2", &ts),
            ["global", "shop", "shop/be", "task-1"]
        );
        assert_eq!(
            channels_of("shop/fe/dev", &ts),
            ["global", "shop", "shop/fe", "task-1"]
        );
        assert_eq!(channels_of("shop/pm", &ts), ["global", "shop"]);
        assert_eq!(
            members(&cfg, &ts, GLOBAL).unwrap().len(),
            cfg.agents().count()
        );
        assert_eq!(home("shop/pm"), "shop");
        assert_eq!(ids(&members(&cfg, &ts, "shop").unwrap()).len(), 4);
        assert_eq!(
            ids(&members(&cfg, &ts, "shop/be").unwrap()),
            ["shop/be/dev", "shop/be/rev"]
        );
        assert_eq!(
            ids(&members(&cfg, &ts, "task-1").unwrap()),
            ["shop/be/dev", "shop/fe/dev"]
        );
        assert!(members(&cfg, &ts, "nope").is_err());
        assert!(members(&cfg, &ts, "shop/x").is_err());
        assert!(members(&cfg, &ts, "task-9").is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn mentions() {
        let (cfg, base) = fixture("mentions");
        let all = members(&cfg, &[], "shop").unwrap();
        let be = members(&cfg, &[], "shop/be").unwrap();
        let r = |t: &str, m: &[&Agent], s: &str| resolve_mentions(t, m, s);
        assert_eq!(
            r("@rev pls check.", &be, "shop/be/dev").unwrap(),
            ["shop/be/rev"]
        );
        assert_eq!(
            r("@dev and @dev", &be, "shop/be/rev").unwrap(),
            ["shop/be/dev"]
        );
        assert!(
            r("@dev", &all, "shop/pm")
                .unwrap_err()
                .to_string()
                .contains("ambiguous")
        );
        assert_eq!(
            r("@shop/fe/dev hi", &all, "shop/pm").unwrap(),
            ["shop/fe/dev"]
        );
        assert!(
            r("@dev", &[], USER)
                .unwrap_err()
                .to_string()
                .contains("no agents on this channel")
        );
        assert!(r("no tags here", &[], USER).unwrap().is_empty());
        assert!(
            r("@ghost", &be, USER)
                .unwrap_err()
                .to_string()
                .contains("not on")
        );
        assert!(r("mail me@dev.hu, @ alone", &be, USER).unwrap().is_empty());
        // The sender (any of its instances) is never tagged, not even via @all.
        assert_eq!(r("@all", &be, "shop/be/dev~2").unwrap(), ["shop/be/rev"]);
        assert!(r("@dev", &be, "shop/be/dev").unwrap().is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn read_cursor_and_hook_text() {
        let (_cfg, base) = fixture("cursor");
        let msg = |from: &str, text: &str| Message {
            channel: "shop/be".into(),
            ts: 0,
            from: from.into(),
            text: text.into(),
            mentions: vec![],
        };
        append_line(&file("shop/be"), &msg("shop/be/rev", "one")).unwrap();
        append_line(&file("shop/be"), &msg("shop/be/dev", "mine")).unwrap();
        assert_eq!(unread_count("shop/be/dev", "shop/be"), 1);
        // Told once, not again while the count stays the same.
        let t = hook_text("shop/be/dev", &[]).unwrap();
        assert!(t.contains("#shop/be 1"), "{t}");
        assert!(hook_text("shop/be/dev", &[]).is_none());
        // A tag in the inbox comes in full.
        append_line(&inbox("shop/be/dev"), &msg("shop/be/rev", "@dev look")).unwrap();
        let t = hook_text("shop/be/dev", &[]).unwrap();
        assert!(
            t.contains("@dev look") && t.contains("you were tagged"),
            "{t}"
        );
        assert!(hook_text("shop/be/dev", &[]).is_none());
        // Reading moves the cursor: only newer lines are unread.
        assert!(read("shop/be/dev", "shop/be", false).ends_with("shop/be/rev: one"));
        assert!(read("shop/be/dev", "shop/be", false).starts_with("no new"));
        append_line(&file("shop/be"), &msg("shop/be/rev", "two")).unwrap();
        assert!(read("shop/be/dev", "shop/be", false).ends_with("two"));
        assert_eq!(read("shop/be/dev", "shop/be", true).lines().count(), 3);
        std::fs::remove_dir_all(base).unwrap();
    }
}
