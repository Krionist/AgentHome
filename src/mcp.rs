//! MCP server (stdio, newline-delimited JSON-RPC 2.0) so an agent can manage AgentHome agents and tasks.
//! stdout carries the protocol only; diagnostics go to stderr.

use crate::config::{self, Config};
use crate::{channel, launch, prefs, tasks, tmux};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::Path;

type Loader<'a> = &'a dyn Fn() -> Result<Config>;

/// Runs the server until stdin closes. The config is reloaded on every tool call.
/// `channel`: only the channel tools, as the agent named by `AGENTHOME_AGENT` (set in its mcp.json).
pub fn run(path: &Path, channel: bool) -> Result<()> {
    let me = std::env::var("AGENTHOME_AGENT").unwrap_or_default();
    let loader = || -> Result<Config> {
        let mut cfg = Config::load(path)?;
        // A broken prefs.json falls back to defaults, like in the CLI.
        let p = prefs::load().unwrap_or_default();
        if let Some(w) = p.apply(&mut cfg) {
            eprintln!("{w}");
        }
        Ok(cfg)
    };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(req) if channel => handle_channel(&req, &loader, &me),
            Ok(req) => handle(&req, &loader),
            Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(r) = resp {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn error(id: Value, code: i32, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

/// Handles one request; `None` for notifications (no `id`).
fn handle(req: &Value, load: Loader) -> Option<Value> {
    serve(req, tools(), &|name, args| call(name, args, load))
}

/// Like `handle`, with the channel tools only, as agent `me`.
fn handle_channel(req: &Value, load: Loader, me: &str) -> Option<Value> {
    serve(req, channel_tools(), &|name, args| {
        channel_call(name, args, load, me)
    })
}

fn serve(req: &Value, list: Value, call: &dyn Fn(&str, &Value) -> Result<String>) -> Option<Value> {
    let id = req.get("id").cloned()?;
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let result = match req.get("method").and_then(Value::as_str) {
        Some("initialize") => json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2024-11-05"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "agenthome", "version": env!("CARGO_PKG_VERSION")},
        }),
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools": list}),
        Some("tools/call") => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (text, is_error) = match call(name, &args) {
                Ok(t) => (t, false),
                Err(e) => (format!("{e:#}"), true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": is_error})
        }
        Some(m) => return Some(error(id, -32601, &format!("method not found: {m}"))),
        None => return Some(error(id, -32600, "invalid request: missing method")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn tool(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": desc,
        "inputSchema": {"type": "object", "properties": props, "required": required},
    })
}

fn tools() -> Value {
    let id = |d: &str| json!({"id": {"type": "string", "description": d}});
    json!([
        tool(
            "list_repos",
            "List the projects (with their working directory) and their repos AgentHome knows, as `project  <dir>` lines followed by `project/repo  <path>` lines. Use these ids for create_agent's `repo`.",
            json!({}),
            &[]
        ),
        tool(
            "list_agent_types",
            "List the agent types (templates from agents.toml) usable in create_agent's `type`, with the first line of their role.",
            json!({}),
            &[]
        ),
        tool(
            "list_agents",
            "List all agents and their running instances with state (invalid/stopped/idle/done/working/blocked), current task and activity.",
            json!({}),
            &[]
        ),
        tool(
            "agent_status",
            "Detailed status of one agent or instance: state, task, activity, working directory, tmux session, config errors.",
            id("Agent id `project/repo/agent` or `project/agent`, or instance id with `~N`."),
            &["id"]
        ),
        tool(
            "create_agent",
            "Create a new agent for a repo (`project/repo`) or for a project (`project`, a project-level agent) from an agent type and (by default) start it in its own tmux session. \
             It runs autonomously with the type's permission_mode and the given prompt.",
            json!({
                "repo": {"type": "string", "description": "Repo id `project/repo`, or project id `project` for a project-level agent (see list_repos)."},
                "type": {"type": "string", "description": "Agent type name (see list_agent_types)."},
                "name": {"type": "string", "description": "Agent name (letters, digits, '-', '_'); defaults to the type name and must be unique within the repo (or project)."},
                "prompt": {"type": "string", "description": "First prompt for the agent; also shown as its task."},
                "start": {"type": "boolean", "description": "Start the agent right away (default true)."}
            }),
            &["repo", "type"]
        ),
        tool(
            "stop_agent",
            "Stop a running agent. With an instance id (`~N`) only that instance, with a plain agent id all running instances. The agent stays defined.",
            id(
                "Agent id `project/repo/agent` or `project/agent` (all instances), or instance id with `~N`."
            ),
            &["id"]
        ),
        tool(
            "delete_agent",
            "Stop all instances of an agent and delete its definition. Irreversible.",
            id("Agent id `project/repo/agent` or `project/agent` (not an instance id)."),
            &["id"]
        ),
        tool(
            "list_tasks",
            "List the tasks grouped by day (subtasks indented under their parent) with status mark, priority, assignee and dependencies.",
            json!({
                "project": {"type": "string", "description": "Only this project (default: all)."},
                "all": {"type": "boolean", "description": "Include archived tasks (default false)."}
            }),
            &[]
        ),
        tool(
            "show_task",
            "Show a task's full text (title, description, parent, dependencies, time, result file): what an assigned agent should do.",
            json!({"id": {"type": "integer", "description": "Task id."}}),
            &["id"]
        ),
        tool(
            "add_task",
            "Add a task (unassigned, todo) to a project, or a subtask under a top-level task of the same project. The user assigns it in the TUI.",
            json!({
                "project": {"type": "string", "description": "Project name (see list_repos)."},
                "title": {"type": "string", "description": "Task title."},
                "description": {"type": "string", "description": "Details for the agent doing it (optional)."},
                "parent": {"type": "integer", "description": "Parent task id: makes it a subtask (it follows the parent's day and priority)."},
                "day": {"type": "string", "description": "today (default), tomorrow, YYYY-MM-DD, MM-DD, +N, -N, mon..sun or none."},
                "priority": {"type": "string", "description": "none (default), low, med or high."}
            }),
            &["project", "title"]
        ),
    ])
}

fn channel_tools() -> Value {
    let ch = json!({"type": "string", "description": "Channel: `global`, `project`, `project/repo` or `task-<id>` (default: your repo's channel, or your project's for a project-level agent). See channel_list."});
    json!([
        tool(
            "channel_list",
            "Your channels (global, your project, your repo, and one per open task assigned to you) with their unread message counts.",
            json!({}),
            &[]
        ),
        tool(
            "channel_members",
            "The agents on a channel with their state (stopped/idle/done/working/blocked), task and activity.",
            json!({"channel": ch}),
            &[]
        ),
        tool(
            "channel_read",
            "Read the messages of a channel you have not read yet (marks them read).",
            json!({"channel": ch, "all": {"type": "boolean", "description": "The last 50 messages instead of only the unread ones."}}),
            &[]
        ),
        tool(
            "channel_post",
            "Post a message to a channel, e.g. when you finished a task or need something from another agent. \
             `@name` (an agent's name on that channel, or its full id `project/repo/name`) or `@all` tags agents: a tagged agent is \
             notified right away and started if it is stopped, so tag only when you need its action. Untagged posts wake nobody.",
            json!({"channel": ch, "text": {"type": "string", "description": "The message (Markdown)."}}),
            &["text"]
        ),
    ])
}

fn channel_call(name: &str, args: &Value, load: Loader, me: &str) -> Result<String> {
    if ![
        "channel_list",
        "channel_members",
        "channel_read",
        "channel_post",
    ]
    .contains(&name)
    {
        bail!("unknown tool: {name}");
    }
    if me.is_empty() {
        bail!("AGENTHOME_AGENT is not set: channels work only in agents started by AgentHome");
    }
    let ch = match opt_str(args, "channel")?.filter(|s| !s.trim().is_empty()) {
        Some(c) => channel::normalize(c),
        None => channel::home(me),
    };
    let all_tasks = tasks::load(&tasks::default_path())?;
    match name {
        "channel_list" => Ok(channel::channels_of(me, &all_tasks)
            .iter()
            .map(|c| format!("#{c}  {} unread", channel::unread_count(me, c)))
            .collect::<Vec<_>>()
            .join("\n")),
        "channel_read" => {
            let all = matches!(args.get("all"), Some(Value::Bool(true)));
            let cfg = load()?;
            channel::members(&cfg, &all_tasks, &ch)?; // unknown channel: error
            Ok(channel::read(me, &ch, all))
        }
        "channel_members" => {
            let cfg = load()?;
            let running = tmux::sessions();
            let v: Vec<String> = channel::members(&cfg, &all_tasks, &ch)?
                .into_iter()
                .map(|a| instance_line(&cfg, a, 1, &running))
                .collect();
            Ok(if v.is_empty() {
                format!("#{ch} has no members")
            } else {
                v.join("\n")
            })
        }
        _ => channel::post(&load()?, &ch, me, str_arg(args, "text")?),
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    match args.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s),
        Some(Value::String(_)) | None | Some(Value::Null) => {
            bail!("missing required argument: {key}")
        }
        Some(_) => bail!("argument '{key}' must be a string"),
    }
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => bail!("argument '{key}' must be a string"),
    }
}

fn opt_u32(args: &Value, key: &str) -> Result<Option<u32>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(n) => Ok(Some(n)),
            None => bail!("argument '{key}' must be a task id (positive integer)"),
        },
    }
}

fn list_tasks(args: &Value) -> Result<String> {
    let all = match args.get("all") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => bail!("argument 'all' must be a boolean"),
    };
    let lines = tasks::cli_list(
        &tasks::default_path(),
        opt_str(args, "project")?,
        all,
        tasks::today(),
        tasks::now(),
    )?;
    Ok(if lines.is_empty() {
        "no tasks".into()
    } else {
        lines.join("\n")
    })
}

fn show_task(args: &Value) -> Result<String> {
    let id =
        opt_u32(args, "id")?.ok_or_else(|| anyhow::anyhow!("missing required argument: id"))?;
    tasks::cli_show(
        &tasks::default_path(),
        &tasks::results_dir(),
        id,
        tasks::now(),
    )
}

fn add_task(cfg: &Config, args: &Value) -> Result<String> {
    let project = str_arg(args, "project")?;
    if !cfg.projects.iter().any(|p| p.name == project) {
        bail!("unknown project: {project} (see list_repos)");
    }
    let today = tasks::today();
    let day = match opt_str(args, "day")? {
        Some(d) => tasks::parse_day(d, today)?,
        None => Some(today),
    };
    let priority = tasks::Priority::parse(opt_str(args, "priority")?.unwrap_or("none"))?;
    tasks::cli_add(
        &tasks::default_path(),
        project,
        str_arg(args, "title")?,
        opt_str(args, "description")?.unwrap_or(""),
        opt_u32(args, "parent")?,
        day,
        priority,
    )
}

fn call(name: &str, args: &Value, load: Loader) -> Result<String> {
    let known = [
        "list_repos",
        "list_agent_types",
        "list_agents",
        "agent_status",
        "create_agent",
        "stop_agent",
        "delete_agent",
        "list_tasks",
        "show_task",
        "add_task",
    ];
    if !known.contains(&name) {
        bail!("unknown tool: {name}");
    }
    let cfg = load()?;
    match name {
        "list_repos" => Ok(list_repos(&cfg)),
        "list_agent_types" => Ok(list_types(&cfg)),
        "list_agents" => Ok(list_agents(&cfg)),
        "agent_status" => agent_status(&cfg, str_arg(args, "id")?),
        "create_agent" => create_agent(&cfg, args, load),
        "stop_agent" => stop_agent(&cfg, str_arg(args, "id")?),
        "list_tasks" => list_tasks(args),
        "show_task" => show_task(args),
        "add_task" => add_task(&cfg, args),
        _ => delete_agent(&cfg, str_arg(args, "id")?),
    }
}

fn list_repos(cfg: &Config) -> String {
    let mut v = Vec::new();
    for p in &cfg.projects {
        v.push(format!("{}  {}", p.name, config::pretty(&p.dir)));
        if let Some(e) = &p.error {
            v.push(format!("  error: {e}"));
        }
        for r in &p.repos {
            v.push(format!("{}  {}", r.id, config::pretty(&r.path)));
            if let Some(e) = &r.error {
                v.push(format!("  error: {e}"));
            }
        }
    }
    if v.is_empty() {
        "no repos configured".into()
    } else {
        v.join("\n")
    }
}

fn list_types(cfg: &Config) -> String {
    if cfg.types.is_empty() {
        return "no agent types configured".into();
    }
    cfg.types
        .iter()
        .map(|t| {
            let role = t.role_text().ok().flatten().unwrap_or_default();
            format!("{}  {}", t.name, role.lines().next().unwrap_or("").trim())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `id  state  task: ...  activity: ...` for one instance.
fn instance_line(
    cfg: &Config,
    a: &config::Agent,
    n: u32,
    running: &std::collections::HashSet<String>,
) -> String {
    let mut s = format!(
        "{}  {}",
        a.instance_id(n),
        launch::state_text(cfg, a, n, running)
    );
    let info = launch::info(a, n);
    if let Some(t) = info.task {
        s += &format!("  task: {t}");
    }
    if let Some(t) = info.activity {
        s += &format!("  activity: {t}");
    }
    s
}

fn list_agents(cfg: &Config) -> String {
    let running = tmux::sessions();
    let mut v = Vec::new();
    for a in cfg.agents() {
        v.push(instance_line(cfg, a, 1, &running));
        for n in launch::extra_instances(cfg, a, &running) {
            v.push(instance_line(cfg, a, n, &running));
        }
    }
    if v.is_empty() {
        "no agents".into()
    } else {
        v.join("\n")
    }
}

fn agent_status(cfg: &Config, id: &str) -> Result<String> {
    let (a, n) = cfg.instance(id)?;
    let running = tmux::sessions();
    let session = cfg.instance_session(a, n);
    let is_running = running.contains(&session);
    let info = launch::info(a, n);
    let mut v = vec![
        format!("id: {}", a.instance_id(n)),
        format!("state: {}", launch::state_text(cfg, a, n, &running)),
        format!("running: {is_running}"),
        format!("task: {}", info.task.as_deref().unwrap_or("-")),
        format!("activity: {}", info.activity.as_deref().unwrap_or("-")),
        format!("directory: {}", config::pretty(&a.dir)),
        format!("tmux session: {session}"),
    ];
    v.extend(a.errors.iter().map(|e| format!("error: {e}")));
    Ok(v.join("\n"))
}

fn create_agent(cfg: &Config, args: &Value, load: Loader) -> Result<String> {
    let repo = str_arg(args, "repo")?;
    let kind = str_arg(args, "type")?;
    let name = opt_str(args, "name")?.filter(|s| !s.trim().is_empty());
    let prompt = opt_str(args, "prompt")?;
    let start = match args.get("start") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => bail!("argument 'start' must be a boolean"),
    };
    let id = cfg.add_agent(repo, kind, name, prompt)?;
    if !start {
        return Ok(format!("created '{id}' (not started)"));
    }
    let started = (|| {
        crate::prefs::mem_start_guard()?;
        let cfg = load()?;
        let a = cfg.agent(&id)?;
        launch::start(&cfg, a, 1)
    })();
    match started {
        Ok(s) => Ok(format!("created and started '{id}' (tmux session: {s})")),
        Err(e) => bail!("'{id}' was created but did not start: {e:#}"),
    }
}

fn stop_agent(cfg: &Config, id: &str) -> Result<String> {
    if id.contains('~') {
        let (a, n) = cfg.instance(id)?;
        launch::stop(cfg, a, n)?;
        return Ok(format!("stopped '{id}'"));
    }
    let a = cfg.agent(id)?;
    let running = tmux::sessions();
    let count = std::iter::once(1)
        .chain(launch::extra_instances(cfg, a, &running))
        .filter(|&n| running.contains(&cfg.instance_session(a, n)))
        .count();
    if count == 0 {
        bail!("'{id}' is not running");
    }
    launch::stop_all(cfg, a)?;
    Ok(format!("stopped '{id}' ({count} instance(s))"))
}

fn delete_agent(cfg: &Config, id: &str) -> Result<String> {
    if id.contains('~') {
        bail!("delete_agent takes an agent id, not an instance id: {id}");
    }
    let a = cfg.agent(id)?;
    launch::stop_all(cfg, a)?;
    cfg.remove_agent(id)?;
    launch::clean_agent(a);
    Ok(format!("deleted '{id}'"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fx {
        base: PathBuf,
    }
    impl Fx {
        fn new(tag: &str) -> Fx {
            let base =
                std::env::temp_dir().join(format!("agenthome-mcp-{tag}-{}", std::process::id()));
            config::write(
                &base.join("projects.toml"),
                "[settings]\ntmux_prefix = \"mcptest\"\n[[project]]\nname = \"shop\"\nfile = \"shop.toml\"\n",
            );
            config::write(
                &base.join("agents.toml"),
                "[[type]]\nname = \"dev\"\nrole = \"First line.\\nSecond.\"\n",
            );
            config::write(
                &base.join("shop.toml"),
                "[[repo]]\nname = \"be\"\npath = \"./be\"\n",
            );
            std::fs::create_dir_all(base.join("be")).unwrap();
            // Agent state (clean-up on delete, saved sessions) stays under the temp dir.
            config::STATE_DIR_OVERRIDE.with(|o| *o.borrow_mut() = Some(base.join("state")));
            Fx { base }
        }
        fn load(&self) -> Result<Config> {
            Config::load_with(
                &self.base.join("projects.toml"),
                &self.base.join("state/agents.json"),
            )
        }
        fn call(&self, tool: &str, args: Value) -> (String, bool) {
            let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
            let r = handle(&req, &|| self.load()).unwrap();
            let c = &r["result"];
            (
                c["content"][0]["text"].as_str().unwrap().into(),
                c["isError"].as_bool().unwrap(),
            )
        }
    }
    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn no_cfg() -> Result<Config> {
        bail!("no config")
    }

    #[test]
    fn initialize_and_protocol() {
        let r = handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}), &no_cfg).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["serverInfo"]["name"], "agenthome");
        assert_eq!(r["result"]["capabilities"]["tools"], json!({}));
        let r = handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            &no_cfg,
        )
        .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
        assert!(
            handle(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &no_cfg
            )
            .is_none()
        );
        let r = handle(&json!({"jsonrpc":"2.0","id":2,"method":"ping"}), &no_cfg).unwrap();
        assert_eq!(r["result"], json!({}));
        let r = handle(&json!({"jsonrpc":"2.0","id":3,"method":"nope"}), &no_cfg).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn lists_all_tools() {
        let r = handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            &no_cfg,
        )
        .unwrap();
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "list_repos",
                "list_agent_types",
                "list_agents",
                "agent_status",
                "create_agent",
                "stop_agent",
                "delete_agent",
                "list_tasks",
                "show_task",
                "add_task"
            ]
        );
    }

    #[test]
    fn task_tools_add_list_show() {
        let fx = Fx::new("tasks");
        let (m, err) = fx.call("add_task", json!({"project":"nope","title":"x"}));
        assert!(err && m.contains("unknown project"), "{m}");
        let (m, err) = fx.call(
            "add_task",
            json!({"project":"shop","title":"Parent","priority":"high"}),
        );
        assert!(!err && m == "task #1 added", "{m}");
        let (m, err) = fx.call(
            "add_task",
            json!({"project":"shop","title":"Sub","description":"do it","parent":1}),
        );
        assert!(!err && m == "task #2 added", "{m}");
        let (m, err) = fx.call(
            "add_task",
            json!({"project":"shop","title":"x","parent":"1"}),
        );
        assert!(err && m.contains("positive integer"), "{m}");
        let (m, err) = fx.call("list_tasks", json!({"project":"shop"}));
        assert!(!err && m.contains("Parent") && m.contains("Sub"), "{m}");
        let (m, err) = fx.call("show_task", json!({"id":2}));
        assert!(
            !err && m.contains("Task #2: Sub") && m.contains("do it") && m.contains("Part of #1"),
            "{m}"
        );
        let (m, err) = fx.call("show_task", json!({"id":9}));
        assert!(err && m.contains("no such task"), "{m}");
    }

    #[test]
    fn lists_repos_and_types() {
        let fx = Fx::new("list");
        let (t, e) = fx.call("list_repos", json!({}));
        assert!(
            !e && t.starts_with("shop  ") && t.contains("\nshop/be  "),
            "{t}"
        );
        assert_eq!(
            fx.call("list_agent_types", json!({})),
            ("dev  First line.".into(), false)
        );
    }

    #[test]
    fn saved_sessions_are_listed_and_cleaned_on_delete() {
        let fx = Fx::new("sess");
        let (t, e) = fx.call(
            "create_agent",
            json!({"repo":"shop/be","type":"dev","name":"w","start":false}),
        );
        assert!(!e, "{t}");
        let state = fx.base.join("state/shop/be");
        let tr = fx.base.join("t.jsonl");
        config::write(&tr, "{}\n");
        let sess = format!(r#"{{"session_id":"s1","transcript_path":{:?}}}"#, tr);
        config::write(&state.join("w/session.json"), &sess);
        config::write(&state.join("w~2/session.json"), &sess);
        let (t, _) = fx.call("list_agents", json!({}));
        assert!(t.contains("shop/be/w  stopped (resumable)"), "{t}");
        assert!(t.contains("shop/be/w~2  stopped (resumable)"), "{t}");
        let (t, _) = fx.call("agent_status", json!({"id":"shop/be/w~2"}));
        assert!(t.contains("state: stopped (resumable)"), "{t}");
        let (t, e) = fx.call("delete_agent", json!({"id":"shop/be/w"}));
        assert!(!e, "{t}");
        assert!(!state.join("w").exists() && !state.join("w~2").exists());
    }

    #[test]
    fn create_list_delete() {
        let fx = Fx::new("crud");
        let (t, e) = fx.call(
            "create_agent",
            json!({"repo":"shop/be","type":"dev","name":"w","prompt":"do it","start":false}),
        );
        assert!(!e, "{t}");
        let (t, e) = fx.call("list_agents", json!({}));
        assert!(!e && t.contains("shop/be/w  stopped"), "{t}");
        let (t, e) = fx.call("agent_status", json!({"id":"shop/be/w"}));
        assert!(
            !e && t.contains("running: false") && t.contains("mcptest-shop-be-w"),
            "{t}"
        );
        let (t, e) = fx.call("stop_agent", json!({"id":"shop/be/w"}));
        assert!(e && t.contains("not running"), "{t}");
        let (t, e) = fx.call("delete_agent", json!({"id":"shop/be/w~2"}));
        assert!(e, "{t}");
        let (t, e) = fx.call("delete_agent", json!({"id":"shop/be/w"}));
        assert!(!e, "{t}");
        let (t, _) = fx.call("list_agents", json!({}));
        assert_eq!(t, "no agents");
    }

    #[test]
    fn project_level_create_list_delete() {
        let fx = Fx::new("proj");
        let (t, e) = fx.call(
            "create_agent",
            json!({"repo":"shop","type":"dev","name":"pm","start":false}),
        );
        assert!(!e && t.contains("'shop/pm'"), "{t}");
        let (t, e) = fx.call(
            "create_agent",
            json!({"repo":"shop","type":"dev","name":"pm"}),
        );
        assert!(e, "duplicate in scope: {t}");
        let (t, e) = fx.call(
            "create_agent",
            json!({"repo":"shop/be","type":"dev","name":"pm","start":false}),
        );
        assert!(!e, "same name in the repo scope is fine: {t}");
        let (t, _) = fx.call("list_agents", json!({}));
        assert!(
            t.contains("shop/pm  stopped") && t.contains("shop/be/pm  stopped"),
            "{t}"
        );
        let (t, e) = fx.call("agent_status", json!({"id":"shop/pm"}));
        assert!(!e && t.contains("mcptest-shop-pm"), "{t}");
        let (t, e) = fx.call("delete_agent", json!({"id":"shop/pm"}));
        assert!(!e, "{t}");
        let (t, _) = fx.call("list_agents", json!({}));
        assert!(!t.contains("shop/pm") && t.contains("shop/be/pm"), "{t}");
    }

    #[test]
    fn channel_mode_tools_post_and_read() {
        let fx = Fx::new("chan");
        for n in ["a", "b"] {
            fx.call(
                "create_agent",
                json!({"repo":"shop/be","type":"dev","name":n,"start":false}),
            );
        }
        let ch = |me: &str, method: &str, params: Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
            handle_channel(&req, &|| fx.load(), me).unwrap()["result"].clone()
        };
        let names: Vec<String> = ch("shop/be/a", "tools/list", json!({}))["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "channel_list",
                "channel_members",
                "channel_read",
                "channel_post"
            ]
        );
        let call = |me: &str, tool: &str, args: Value| {
            let r = ch(me, "tools/call", json!({"name": tool, "arguments": args}));
            (
                r["content"][0]["text"].as_str().unwrap().to_string(),
                r["isError"].as_bool().unwrap(),
            )
        };
        // No identity, unknown tool, unknown channel, unknown tag: errors.
        assert!(call("", "channel_list", json!({})).1);
        assert!(call("shop/be/a", "create_agent", json!({})).1);
        assert!(
            call(
                "shop/be/a",
                "channel_post",
                json!({"channel":"zz","text":"x"})
            )
            .1
        );
        assert!(call("shop/be/a", "channel_post", json!({"text":"@ghost x"})).1);
        // Posting defaults to the repo channel; the stopped tagged agent can't start in tests.
        let (t, err) = call(
            "shop/be/a",
            "channel_post",
            json!({"text":"done with X, @b review"}),
        );
        assert!(
            !err && t.starts_with("posted to #shop/be (@shop/be/b not notified"),
            "{t}"
        );
        let (t, _) = call(
            "shop/be/a",
            "channel_post",
            json!({"channel":"#shop","text":"hi all"}),
        );
        assert_eq!(t, "posted to #shop");
        let (t, _) = call("shop/be/b", "channel_list", json!({}));
        assert_eq!(t, "#global  0 unread\n#shop  1 unread\n#shop/be  1 unread");
        let (t, _) = call("shop/be/b", "channel_read", json!({}));
        assert!(t.ends_with("shop/be/a: done with X, @b review"), "{t}");
        let (t, _) = call("shop/be/b", "channel_members", json!({}));
        assert!(
            t.contains("shop/be/a  stopped") && t.contains("shop/be/b  stopped"),
            "{t}"
        );
    }

    #[test]
    fn bad_input_is_tool_error() {
        let fx = Fx::new("bad");
        for (tool, args) in [
            ("nope", json!({})),
            ("create_agent", json!({"type":"dev"})),
            (
                "create_agent",
                json!({"repo":"shop/be","type":"dev","start":"yes"}),
            ),
            (
                "create_agent",
                json!({"repo":"shop/zz","type":"dev","start":false}),
            ),
            (
                "create_agent",
                json!({"repo":"shop/be","type":"zz","start":false}),
            ),
            ("agent_status", json!({})),
            ("agent_status", json!({"id":"shop/be/none"})),
            ("stop_agent", json!({"id":5})),
            ("delete_agent", json!({"id":"shop/be/none"})),
        ] {
            let (t, e) = fx.call(tool, args.clone());
            assert!(e && !t.is_empty(), "{tool} {args}: {t}");
        }
    }
}
