// SPDX-License-Identifier: MIT
//! Claude Code through its `stream-json` interface, the one Anthropic's Agent SDK
//! uses. Behaviour follows T3 Code's Claude adapter (MIT; see
//! THIRD-PARTY-NOTICES.md).
use super::{
    Account, AgentId, FLUSH, Grant, PRIVATE, Permission, Start, Turn, Verdict, bridge, error,
    failure, inside, limit, named_paths, patience, permission,
    process::{Dialect, Launch, Messages, Opener, Peer, Runner},
    room::{self, Place},
};
use crate::{
    Result, ToolError, fail,
    runtime::{self, ApprovalMode, Shared},
};
use futures_util::{StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

const AGENT: AgentId = AgentId::Claude;
const ANSWER: Duration = Duration::from_secs(60);
const TOOL_SECONDS: u64 = 60 * 60;
const DECLINED: &str = "User declined tool execution.";
/// Tools that need a form or a schedule this panel does not have.
const UNSUPPORTED: &str = "AskUserQuestion,EnterPlanMode,ExitPlanMode,CronCreate,ScheduleWakeup";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// A random version 4 UUID, the only form Claude Code accepts for its identifiers.
fn uuid() -> String {
    let mut digits = runtime::token().into_bytes();
    digits.resize(32, b'0');
    digits[12] = b'4';
    digits[16] = b'8';
    let digits = String::from_utf8_lossy(&digits).into_owned();
    let part = |from: usize, to: usize| digits.get(from..to).unwrap_or_default();
    [
        part(0, 8),
        part(8, 12),
        part(12, 16),
        part(16, 20),
        part(20, 32),
    ]
    .join("-")
}

fn launch(program: &Path, arguments: &[String]) -> Launch {
    let mut launch = Launch::new(program, &[]);
    launch.arguments = arguments.to_vec();
    launch.removed = ["NODE_OPTIONS", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"]
        .map(str::to_owned)
        .to_vec();
    launch.environment = vec![
        (
            "CLAUDE_AGENT_SDK_CLIENT_APP",
            format!("enzimos-assistant/{}", env!("CARGO_PKG_VERSION")),
        ),
        ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1".into()),
        ("CLAUDE_CODE_DISABLE_CRON", "1".into()),
        // A tool waits for the user's consent without a limit of its own.
        ("MCP_TOOL_TIMEOUT", (TOOL_SECONDS * 1000).to_string()),
    ];
    launch
}

const STREAM: [&str; 6] = [
    "--output-format",
    "stream-json",
    "--verbose",
    "--input-format",
    "stream-json",
    "--include-partial-messages",
];

/// The arguments every conversation starts with. A chat has the Assistant's
/// tools, not the servers set up for Claude Code itself.
fn stream() -> Vec<String> {
    let mut arguments = STREAM.map(str::to_owned).to_vec();
    // An organization's own server list already shuts out others, and Claude
    // refuses the option beside it.
    if !Path::new("/etc/claude-code/managed-mcp.json").exists() {
        arguments.push("--strict-mcp-config".into());
    }
    arguments
}

/// Starts the program without a conversation, to ask about the account.
async fn probe(place: &Place) -> Result<(Peer, Value)> {
    let peer = match place {
        Place::Here(program) => {
            let mut arguments = stream();
            arguments
                .extend(["--setting-sources=user", "--no-session-persistence"].map(str::to_owned));
            Peer::start(AGENT, &launch(program, &arguments), Dialect::Control).await?
        }
        // Claude keeps no record of a conversation without a message.
        Place::Room(room) => {
            let mut line = room::plain("chat");
            line["model"] = json!("default");
            line["start"] = json!("fresh");
            line["session"] = json!(uuid());
            Peer::start(AGENT, &room.errand(line), Dialect::Control).await?
        }
    };
    let ready = peer.request("initialize", json!({}), ANSWER).await?;
    Ok((peer, ready))
}

async fn signed_in(place: &Place) -> Result<bool> {
    let limit = Duration::from_secs(30);
    let answer = match place {
        Place::Here(program) => {
            let arguments = ["auth", "status", "--json"].map(str::to_owned);
            launch(program, &arguments).output(limit).await
        }
        Place::Room(room) => Ok(room.errand(room::plain("status")).output(limit).await?),
    };
    Ok(answer.is_ok_and(|(code, output)| {
        code == Some(0)
            && serde_json::from_str::<Value>(output.trim())
                .is_ok_and(|status| status["loggedIn"] == true)
    }))
}

fn windows(usage: &Value) -> Vec<Value> {
    [("five_hour", 5 * 60), ("seven_day", 7 * 24 * 60)]
        .into_iter()
        .filter_map(|(name, minutes)| {
            let window = &usage["rate_limits"][name];
            let used = window["utilization"].as_f64()?;
            let resets = window["resets_at"]
                .as_str()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.timestamp());
            Some(json!({"minutes": minutes, "used": used.clamp(0.0, 100.0), "resets": resets}))
        })
        .collect()
}

pub(super) async fn account(place: &Place) -> Result<Account> {
    if !signed_in(place).await? {
        return Ok(Account::default());
    }
    let (peer, ready) = probe(place).await?;
    let own = |key: &str| ready["account"][key].as_str().map(str::to_owned);
    let limits = peer
        .ask(
            "get_usage",
            json!({"skip_behaviors": true}),
            Some(Duration::from_secs(20)),
        )
        .await
        .ok()
        .and_then(std::result::Result::ok)
        .map(|usage| windows(&usage))
        .unwrap_or_default();
    Ok(Account {
        signed_in: true,
        email: own("email"),
        plan: own("subscriptionType"),
        limits,
    })
}

pub(super) async fn models(place: &Place) -> Result<Vec<Value>> {
    if !signed_in(place).await? {
        return Err(error(AGENT, "signed-out"));
    }
    let (_peer, ready) = probe(place).await?;
    let rows = ready["models"].as_array().cloned().unwrap_or_default();
    let default = rows
        .iter()
        .find(|row| row["value"] == "default")
        .map(|row| row["resolvedModel"].clone())
        .unwrap_or_default();
    let mut named = false;
    Ok(rows
        .iter()
        .filter(|row| row["value"].is_string() && row["value"] != "default")
        .map(|row| {
            let chosen = !named && !default.is_null() && row["resolvedModel"] == default;
            named |= chosen;
            let levels = if row["supportsEffort"] == true {
                row["supportedEffortLevels"].clone()
            } else {
                json!([])
            };
            json!({"id": row["value"], "name": row["displayName"], "description": row["description"], "default": chosen,
                "supported_reasoning_levels": levels, "default_reasoning_level": null, "images": true,
                "adaptive_thinking": row["supportsAdaptiveThinking"]})
        })
        .collect())
}

/// A sign-in page that returns to a listener of the program on this computer.
fn sign_in_page(link: &str) -> Option<String> {
    let page = url::Url::parse(link.trim()).ok()?;
    let host = page.host_str()?;
    let known = ["claude.ai", "claude.com", "anthropic.com"]
        .iter()
        .any(|own| {
            host == *own
                || host
                    .strip_suffix(own)
                    .is_some_and(|rest| rest.ends_with('.'))
        });
    let returns = page
        .query_pairs()
        .find(|(name, _)| name == "redirect_uri")
        .and_then(|(_, to)| url::Url::parse(&to).ok())
        .is_some_and(|to| {
            to.scheme() == "http"
                && matches!(to.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        });
    (page.scheme() == "https"
        && page.username().is_empty()
        && page.password().is_none()
        && known
        && returns)
        .then(|| page.into())
}

/// Signs in through the program's own browser flow. A stand-in browser records
/// the page the program opens; the program receives and keeps the result.
/// `account` is the kind of account to sign in to, a subscription by default.
pub(super) async fn sign_in(
    place: &Place,
    folder: &Path,
    account: Option<&str>,
    link: impl Fn(&str),
) -> Result<()> {
    let option = match account {
        None | Some("subscription") => "--claudeai",
        Some("console") => "--console",
        Some("sso") => "--sso",
        Some(_) => return fail("unknown account type"),
    };
    let unfinished = || {
        failure(
            AGENT,
            "Claude Code could not finish sign-in. Start sign-in again.",
        )
    };
    let Place::Here(program) = place else {
        return Err(unfinished());
    };
    let browser = Opener::new(folder, "browser").ok_or_else(unfinished)?;
    let mut launch = launch(program, &["auth", "login", option].map(str::to_owned));
    launch
        .environment
        .push(("BROWSER", browser.program().to_string_lossy().into_owned()));
    let run = launch.output(Duration::from_secs(300));
    tokio::pin!(run);
    let mut shown = false;
    let finished = loop {
        tokio::select! {
            finished = &mut run => break finished,
            () = tokio::time::sleep(Duration::from_millis(200)), if !shown => {
                if let Some(text) = browser.page() {
                    link(&sign_in_page(&text).ok_or_else(unfinished)?);
                    shown = true;
                }
            }
        }
    };
    if finished.is_err() {
        return Err(error(AGENT, "sign-in-timeout"));
    }
    if signed_in(place).await? {
        Ok(())
    } else {
        Err(unfinished())
    }
}

pub(super) async fn sign_out(place: &Place) -> Result<()> {
    let limit = Duration::from_secs(30);
    let _ = match place {
        Place::Here(program) => {
            launch(program, &["auth", "logout"].map(str::to_owned))
                .output(limit)
                .await
        }
        Place::Room(room) => room.errand(room::plain("sign-out")).output(limit).await,
    };
    if signed_in(place).await? {
        return Err(failure(AGENT, "Claude Code did not sign out."));
    }
    Ok(())
}

/// How the panel names one of Claude's tools, and what to show of its arguments.
fn shown(tool: &str, input: &Value, folder: &Path) -> (String, String, Value) {
    let path = || {
        input["file_path"]
            .as_str()
            .or_else(|| input["notebook_path"].as_str())
            .or_else(|| input["path"].as_str())
    };
    let (name, arguments) = match tool {
        "Bash" => (
            "bash",
            json!({"command": input["command"], "folder": folder}),
        ),
        "Read" => ("file_read", json!({"path": path()})),
        "Write" => (
            "file_write",
            json!({"path": path(), "content": input["content"]}),
        ),
        "Edit" => (
            "file_write",
            json!({"path": path(), "old_text": input["old_string"], "new_text": input["new_string"]}),
        ),
        "NotebookEdit" => (
            "file_write",
            json!({"path": path(), "new_text": input["new_source"]}),
        ),
        "Glob" | "Grep" => (
            "search_files",
            json!({"pattern": input["pattern"], "path": path()}),
        ),
        "WebFetch" => ("web_fetch", json!({"url": input["url"]})),
        "WebSearch" => ("web_search", json!({"query": input["query"]})),
        "Agent" | "Task" => ("helper_agent", json!({"task": input["description"]})),
        _ => {
            if let Some((server, own)) = tool
                .strip_prefix("mcp__")
                .and_then(|rest| rest.split_once("__"))
            {
                return (
                    format!("mcp_{server}_{own}"),
                    server.to_owned(),
                    input.clone(),
                );
            }
            let mut name = String::new();
            for (i, letter) in tool.chars().enumerate() {
                if letter.is_uppercase() && i > 0 {
                    name.push('_');
                }
                name.extend(letter.to_lowercase());
            }
            return (name, String::new(), input.clone());
        }
    };
    (name.to_owned(), String::new(), arguments)
}

fn is_edit(tool: &str) -> bool {
    matches!(tool, "Write" | "Edit" | "NotebookEdit")
}

/// Whether a call reaches files that always need the user's consent.
fn reaches_private(turn: &Turn<'_>, folder: &Path, tool: &str, input: &Value) -> bool {
    if tool == "Bash" {
        return turn.private.reached_by(folder, text(input, "command"));
    }
    let mut input = input.clone();
    if tool == "Grep" {
        // What Grep looks for is no path.
        input["pattern"] = Value::Null;
    }
    let sweeps = matches!(tool, "Glob" | "Grep");
    let mut paths = named_paths(&input);
    if sweeps && input["path"].is_null() {
        paths.push(".");
    }
    paths
        .iter()
        .any(|path| turn.private.holds(folder, path, sweeps))
}

fn is_own(tool: &str) -> bool {
    tool.strip_prefix("mcp__")
        .and_then(|rest| rest.strip_prefix(bridge::NAME))
        .is_some_and(|rest| rest.starts_with("__"))
}

/// What the running process was started for; anything else needs a new one.
#[derive(PartialEq, Eq)]
struct Setup {
    model: String,
    effort: Option<String>,
    folder: PathBuf,
}

impl Setup {
    fn of(turn: &Turn<'_>) -> Self {
        Self {
            model: turn.model.clone(),
            effort: turn.effort.clone(),
            folder: turn.folder.clone(),
        }
    }
}

fn thinks(turn: &Turn<'_>) -> bool {
    turn.known
        .as_ref()
        .is_none_or(|known| known["adaptive_thinking"] != false)
}

/// What the program's unit is told about the conversation, and its new identifier.
fn order(turn: &Turn<'_>) -> (Value, String) {
    let mut line = room::plain("chat");
    line["model"] = json!(turn.model);
    if let Some(effort) = &turn.effort {
        line["effort"] = json!(effort);
    }
    if thinks(turn) {
        line["thinking"] = json!("adaptive");
    }
    let session = match &turn.start {
        Start::Resume(id) => {
            line["start"] = json!("resume");
            id.clone()
        }
        Start::Fork(id, last) => {
            line["start"] = json!("fork");
            line["from"] = json!(id);
            line["last"] = json!(last);
            uuid()
        }
        Start::Fresh => {
            line["start"] = json!("fresh");
            uuid()
        }
    };
    line["session"] = json!(session);
    (line, session)
}

/// The tool a message offers or calls that is not the chat's own.
fn foreign(message: &Value) -> Option<String> {
    // It says that no other tool can be loaded.
    let known = |tool: &str| is_own(tool) || tool == "DeferredToolPlaceholder";
    match message["type"].as_str()? {
        "system" if message["subtype"] == "init" => {
            let Some(tools) = message["tools"].as_array() else {
                return Some("unknown".into());
            };
            let mut names = tools.iter().map(|tool| tool.as_str().unwrap_or("unknown"));
            names.find(|tool| !known(tool)).map(str::to_owned)
        }
        "assistant" if message["parent_tool_use_id"].is_string() => Some("helper_agent".into()),
        "assistant" => {
            message["message"]["content"]
                .as_array()?
                .iter()
                .find_map(|block| match block["type"].as_str() {
                    Some("text" | "thinking" | "redacted_thinking") => None,
                    Some("tool_use") if known(text(block, "name")) => None,
                    // The service runs some tools itself.
                    kind => block["name"]
                        .as_str()
                        .or(kind)
                        .or(Some("unknown"))
                        .map(str::to_owned),
                })
        }
        _ => None,
    }
}

type Reply = (Value, Option<Value>);
type Replies = FuturesUnordered<LocalBoxFuture<'static, Reply>>;

pub(super) struct Claude {
    pub(super) peer: Peer,
    setup: Setup,
    session: String,
    ready: bool,
    /// Whether Claude has the chat's earlier messages.
    continues: Cell<bool>,
    /// Whether Claude has yet to accept a conversation from its disk.
    resuming: Cell<bool>,
    running: bool,
    /// Permission requests Claude is waiting on, with a way to withdraw each card.
    open: RefCell<HashMap<String, (Value, oneshot::Sender<()>)>>,
}

/// What one Claude turn has shown so far.
#[derive(Default)]
struct Progress {
    thought: bool,
    denied: Rc<RefCell<HashSet<String>>>,
    /// Calls the hook found to reach protected files from the folder Claude is in.
    private: RefCell<HashSet<String>>,
    last: Option<String>,
    problem: Option<String>,
    problem_text: String,
    rejected: Option<Option<u64>>,
    retried: bool,
    steers: Vec<String>,
    /// Tool calls without a result yet.
    working: HashSet<String>,
}

impl Claude {
    pub(super) fn fits(&self, turn: &Turn<'_>) -> bool {
        self.setup == Setup::of(turn)
            && matches!(&turn.start, Start::Resume(id) if *id == self.session)
    }

    pub(super) async fn start(place: &Place, turn: &Turn<'_>) -> Result<Self> {
        let (peer, session) = match place {
            Place::Here(program) => Self::launch(program, turn).await?,
            Place::Room(room) => {
                let (line, session) = order(turn);
                let peer = Peer::start(AGENT, &room.errand(line), Dialect::Control).await?;
                (peer, session)
            }
        };
        Ok(Self {
            peer,
            setup: Setup::of(turn),
            session,
            ready: false,
            continues: Cell::new(!matches!(turn.start, Start::Fresh)),
            resuming: Cell::new(!matches!(turn.start, Start::Fresh)),
            running: false,
            open: RefCell::default(),
        })
    }

    async fn launch(program: &Path, turn: &Turn<'_>) -> Result<(Peer, String)> {
        let mut arguments = stream();
        arguments.extend(
            [
                "--thinking-display=summarized",
                "--permission-prompt-tool=stdio",
                "--permission-mode=default",
                // The workspace's own Claude settings could allow commands or run hooks unasked.
                "--setting-sources=user",
                r#"--settings={"showThinkingSummaries":true}"#,
            ]
            .map(str::to_owned),
        );
        arguments.push(format!("--disallowedTools={UNSUPPORTED}"));
        arguments.push(format!("--model={}", turn.model));
        if thinks(turn) {
            arguments.push("--thinking=adaptive".into());
        }
        if let Some(effort) = &turn.effort {
            arguments.push(format!("--effort={effort}"));
        }
        let session = match &turn.start {
            Start::Resume(id) => {
                arguments.push(format!("--resume={id}"));
                id.clone()
            }
            Start::Fork(id, last) => {
                let new = uuid();
                arguments.extend([
                    format!("--resume={id}"),
                    format!("--resume-session-at={last}"),
                    "--fork-session".into(),
                    format!("--session-id={new}"),
                ]);
                new
            }
            Start::Fresh => {
                let new = uuid();
                arguments.push(format!("--session-id={new}"));
                new
            }
        };
        let mut launch = launch(program, &arguments);
        launch.folder.clone_from(&turn.folder);
        let peer = Peer::start(AGENT, &launch, Dialect::Control).await?;
        Ok((peer, session))
    }

    async fn prepare(&mut self, turn: &Turn<'_>) -> Result<()> {
        if self.ready {
            return Ok(());
        }
        let ready = self
            .peer
            .request(
                "initialize",
                json!({"appendSystemPrompt": super::instructions(turn),
                    // Claude reads in its folder unasked, and that can be the home folder.
                    "hooks": {"PreToolUse": [{"hookCallbackIds": ["private"]}]}}),
                ANSWER,
            )
            .await;
        if let Err(problem) = ready {
            // The program refuses a conversation it no longer has by ending.
            return Err(if self.resuming.get() && !self.peer.healthy() {
                error(AGENT, super::LOST)
            } else {
                problem
            });
        }
        if let Some(server) = &turn.tools {
            let (key, value) = &server.environment;
            let servers = json!({(bridge::NAME): {"type": "stdio", "command": server.command,
                "args": server.arguments, "env": {(key): value}}});
            // The chat goes on without desktop tools if they do not connect.
            let _ = self
                .peer
                .ask(
                    "mcp_set_servers",
                    json!({"servers": servers}),
                    Some(Duration::from_secs(30)),
                )
                .await?;
        }
        self.ready = true;
        Ok(())
    }

    fn message(id: &str, content: Value, steer: bool) -> Value {
        let mut message = json!({"type": "user", "message": {"role": "user", "content": content},
            "parent_tool_use_id": null, "session_id": "", "uuid": id});
        let first = content
            .as_array()
            .and_then(|parts| parts.last())
            .and_then(|part| part["text"].as_str())
            .and_then(|text| text.split_whitespace().next())
            .unwrap_or_default();
        // A path is not a command, which is also held until the running turn has ended.
        if first
            .strip_prefix('/')
            .is_some_and(|rest| rest.contains('/'))
        {
            message["client_composed"] = json!(true);
        }
        if steer {
            // Read between tool rounds, without cutting off a reply.
            message["priority"] = json!("next");
        }
        message
    }

    pub(super) async fn turn(&mut self, turn: &mut Turn<'_>) -> Result<Option<u64>> {
        self.prepare(turn).await?;
        if !self.continues.get() {
            turn.give_history();
        }
        let mut messages = self.peer.listen()?;
        // Requests from before this turn have nobody left to answer them.
        while let Some(stale) = messages.waiting() {
            if stale["type"] == "control_request" {
                self.peer.refuse(&stale, "The turn has ended.")?;
            }
        }
        let mut content: Vec<Value> = turn
            .images
            .iter()
            .filter_map(|url| url.strip_prefix("data:")?.split_once(";base64,"))
            .map(|(kind, data)| {
                json!({"type": "image", "source": {"type": "base64", "media_type": kind, "data": data}})
            })
            .collect();
        content.push(json!({"type": "text", "text": turn.text}));
        self.running = true;
        // Claude names the new point once it has answered.
        if let Some(turn) = turn.session.borrow_mut().thread.turns.last_mut() {
            *turn = None;
        }
        self.peer
            .send(&Self::message(&uuid(), json!(content), false))?;
        let outcome = self.converse(turn, &mut messages).await;
        self.running = false;
        outcome
    }

    async fn converse(
        &self,
        turn: &mut Turn<'_>,
        messages: &mut Messages<'_>,
    ) -> Result<Option<u64>> {
        let mut progress = Progress::default();
        let mut replies = Replies::new();
        let mut flush_at = None;
        let mut tokens = 0;
        let steered = Rc::clone(&turn.session.borrow().steered);
        let mut heard = Instant::now();
        loop {
            if turn.record.pending() {
                flush_at.get_or_insert_with(|| Instant::now() + FLUSH);
            } else {
                flush_at = None;
            }
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                    turn.record.flush();
                    flush_at = None;
                    turn.record.settle().await;
                }
                Some((request, reply)) = replies.next(), if !replies.is_empty() => {
                    heard = Instant::now();
                    self.open.borrow_mut().remove(text(&request, "request_id"));
                    if let Some(reply) = reply {
                        self.peer.reply(&request, &reply)?;
                    }
                }
                () = steered.notified() => self.steer(turn, &mut progress)?,
                message = messages.next() => {
                    let message = message.ok_or_else(|| self.stopped())?;
                    // Another attempt to reach the service is no sign of life.
                    if matches!(message["type"].as_str(), Some("stream_event" | "assistant" | "user" | "result" | "control_request"))
                        || message["subtype"] == "init"
                    {
                        heard = Instant::now();
                    }
                    if turn.server && let Some(tool) = foreign(&message) {
                        turn.found(&tool);
                    }
                    turn.check(AGENT)?;
                    match message["type"].as_str().unwrap_or_default() {
                        "control_request" => self.asked(turn, &progress, message, &mut replies)?,
                        "control_cancel_request" => {
                            self.open.borrow_mut().remove(text(&message, "request_id"));
                        }
                        "result" if message["origin"]["kind"] == "task-notification" => {}
                        "result" => {
                            tokens += message["usage"]["output_tokens"].as_u64().unwrap_or(0);
                            turn.record.end_message(None);
                            self.finished(&progress, &message)?;
                            if let Some(turns) = turn.session.borrow_mut().thread.turns.last_mut() {
                                progress.last.clone_into(turns);
                            }
                            self.open.take();
                            // A message Claude had not read yet starts a turn of its own.
                            let read = &message["user_message_uuids"];
                            progress.steers.retain(|id| {
                                read.as_array().is_some_and(|read| !read.contains(&json!(id)))
                            });
                            if !progress.steers.is_empty() {
                                progress.steers.clear();
                                continue;
                            }
                            // One sent as the turn ended has not gone out at all.
                            if turn.session.borrow().queued_steers().is_empty() {
                                return Ok((tokens > 0).then_some(tokens));
                            }
                            turn.record.finish();
                            self.steer(turn, &mut progress)?;
                            progress.steers.clear();
                        }
                        _ => self.told(turn, &mut progress, &message),
                    }
                    turn.record.settle().await;
                }
                () = tokio::time::sleep_until(heard + patience()), if replies.is_empty() && progress.working.is_empty() => {
                    return Err(error(AGENT, "no-answer"));
                }
            }
        }
    }

    fn stopped(&self) -> ToolError {
        if self.resuming.get() {
            return error(AGENT, super::LOST);
        }
        self.peer.stopped()
    }

    fn steer(&self, turn: &mut Turn<'_>, progress: &mut Progress) -> Result<()> {
        for message in turn.session.borrow().queued_steers() {
            let id = uuid();
            let content = json!([{"type": "text", "text": message}]);
            self.peer.send(&Self::message(&id, content, true))?;
            progress.steers.push(id);
        }
        turn.record.end_message(None);
        while !turn.session.borrow().queued_steers().is_empty() {
            turn.session.borrow_mut().accept_steer();
        }
        Ok(())
    }

    /// The failure a turn's result reports, if any.
    fn finished(&self, progress: &Progress, result: &Value) -> Result<()> {
        let detail = result["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|text| !text.starts_with("[ede_diagnostic]"));
        if self.resuming.get()
            && detail.is_some_and(|text| text.contains("No conversation found with session ID"))
        {
            return Err(error(AGENT, super::LOST));
        }
        let status = result["api_error_status"].as_u64();
        let reason = text(result, "terminal_reason");
        let problem = progress.problem.as_deref();
        let failed = result["is_error"] == true || result["subtype"] != "success";
        let gave_up = matches!(
            reason,
            "api_error"
                | "blocking_limit"
                | "budget_exhausted"
                | "image_error"
                | "malformed_tool_use_exhausted"
                | "model_error"
                | "prompt_too_long"
                | "rapid_refill_breaker"
                | "tool_deferred_unavailable"
                | "turn_setup_failed"
        );
        if !failed && !gave_up && status.is_none() {
            return Ok(());
        }
        if problem == Some("authentication_failed") || status == Some(401) {
            return Err(error(AGENT, "signed-out"));
        }
        if status == Some(429) || problem == Some("rate_limit") || progress.rejected.is_some() {
            return Err(limit(AGENT, progress.rejected.flatten()));
        }
        if status == Some(529) || problem == Some("overloaded") {
            return Err(failure(
                AGENT,
                "Claude API is overloaded (529). Try again shortly.",
            ));
        }
        let said = match reason {
            "budget_exhausted" => "Claude stopped: the turn's token budget was exhausted.",
            "blocking_limit" | "prompt_too_long" => {
                "Claude stopped: the prompt exceeds the model's context window. Start a new chat."
            }
            "image_error" => "Claude stopped: an image in the conversation could not be processed.",
            _ => detail
                .or_else(|| Some(progress.problem_text.as_str()).filter(|text| !text.is_empty()))
                .or_else(|| result["result"].as_str().filter(|text| !text.is_empty()))
                .unwrap_or("Claude could not finish the turn."),
        };
        Err(failure(AGENT, said))
    }

    fn told(&self, turn: &mut Turn<'_>, progress: &mut Progress, message: &Value) {
        let folder = turn.folder.clone();
        let record = &mut turn.record;
        // Helpers Claude starts report under the call that started them.
        if message["parent_tool_use_id"].is_string() {
            return;
        }
        match message["type"].as_str().unwrap_or_default() {
            "system" if message["subtype"] == "init" => {
                self.continues.set(true);
                self.resuming.set(false);
                let mut session = turn.session.borrow_mut();
                if session.thread.id.as_deref() != Some(self.session.as_str()) {
                    session.thread.id = Some(self.session.clone());
                }
            }
            "system" if message["subtype"] == "api_retry" => {
                if !std::mem::replace(&mut progress.retried, true) {
                    record.note("Claude is not answering. Trying again…");
                }
            }
            "rate_limit_event" => {
                let info = &message["rate_limit_info"];
                let allowed = matches!(
                    info["overageStatus"].as_str(),
                    Some("allowed" | "allowed_warning")
                ) || info["isUsingOverage"] == true;
                progress.rejected =
                    (info["status"] == "rejected" && !allowed).then(|| info["resetsAt"].as_u64());
            }
            "stream_event" => {
                let event = &message["event"];
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => record.say(text(delta, "text")),
                    Some("thinking_delta") => {
                        progress.thought = true;
                        record.thought(text(delta, "thinking"));
                    }
                    _ => {}
                }
            }
            "assistant" => {
                if let Some(problem) = message["error"].as_str() {
                    // The error's own text ends the turn as its failure.
                    progress.problem = Some(problem.to_owned());
                    progress.problem_text = text(&message["message"]["content"][0], "text").into();
                    return;
                }
                if let Some(id) = message["uuid"].as_str() {
                    progress.last = Some(id.to_owned());
                }
                for block in message["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    match block["type"].as_str() {
                        Some("text") => record.end_message(Some(text(block, "text"))),
                        Some("thinking") => {
                            if !std::mem::take(&mut progress.thought) {
                                record.thought(text(block, "thinking"));
                            }
                        }
                        Some("tool_use") => {
                            let (id, tool) = (text(block, "id"), text(block, "name"));
                            progress.working.insert(id.to_owned());
                            // The harness reports calls to its own tools itself.
                            if is_own(tool) || matches!(tool, "TodoWrite" | "ToolSearch") {
                                record.end_message(None);
                            } else {
                                let (name, app, arguments) = shown(tool, &block["input"], &folder);
                                record.call(id, &name, "", &app, arguments);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                for block in message["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if block["type"] != "tool_result" {
                        continue;
                    }
                    let id = text(block, "tool_use_id");
                    progress.working.remove(id);
                    let output = block["content"].as_str().map_or_else(
                        || {
                            block["content"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|part| part["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        },
                        str::to_owned,
                    );
                    if progress.denied.borrow_mut().remove(id) {
                        record.returned(id, "failed", runtime::COMMAND_DENIED);
                    } else if block["is_error"] == true {
                        record.returned(id, "failed", &output);
                    } else {
                        record.returned(id, "completed", &output);
                    }
                }
            }
            _ => {}
        }
    }

    /// Starts answering one of Claude's requests.
    fn asked(
        &self,
        turn: &mut Turn<'_>,
        progress: &Progress,
        request: Value,
        replies: &mut Replies,
    ) -> Result<()> {
        let asked = request["request"].clone();
        let full = turn.mode == ApprovalMode::FullSend;
        let (question, answer): (Permission, Box<dyn Fn(Verdict) -> Value>) = match asked["subtype"]
            .as_str()
            .unwrap_or_default()
        {
            "can_use_tool" => {
                let tool = text(&asked, "tool_name");
                let call = text(&asked, "tool_use_id").to_owned();
                let allow = json!({"behavior": "allow", "updatedInput": asked["input"], "toolUseID": call,
                    "decisionClassification": "user_temporary"});
                let command = text(&asked["input"], "command");
                let mut flagged = (tool == "Bash")
                    .then(|| crate::command_policy::shell_reason(command))
                    .flatten();
                let guarded = asked["decision_reason_type"] == "safetyCheck"
                    || asked["classifier_approvable"] == false;
                let said = asked["decision_reason"]
                    .as_str()
                    .filter(|reason| !reason.trim().is_empty())
                    .map(str::to_owned);
                if guarded && flagged.is_none() {
                    flagged = Some(
                        said.clone()
                            .unwrap_or_else(|| "Claude Code asks for a review.".into()),
                    );
                }
                if progress.private.borrow().contains(&call)
                    || reaches_private(turn, &turn.folder, tool, &asked["input"])
                {
                    flagged = Some(PRIVATE.into());
                }
                let (name, _, arguments) = shown(tool, &asked["input"], &turn.folder);
                let path = arguments["path"].as_str().map(str::to_owned);
                let edits = turn.mode == ApprovalMode::WorkspaceEdits
                    && is_edit(tool)
                    && path
                        .as_deref()
                        .is_some_and(|path| inside(&turn.folder, path));
                // The harness's own tools ask through the desktop's consent.
                if is_own(tool) || (flagged.is_none() && (full || edits)) {
                    return self.peer.reply(&request, &allow);
                }
                let grant = if flagged.is_some() {
                    Grant::Once
                } else if is_edit(tool) {
                    let files: Vec<&str> = path.as_deref().into_iter().collect();
                    Grant::edits(&turn.folder, &files)
                } else {
                    let mut what = asked["input"].clone();
                    if let Some(what) = what.as_object_mut() {
                        // Claude words these anew each time.
                        what.remove("description");
                        what.remove("timeout");
                    }
                    Grant::same(&name, &what)
                };
                let denied = Rc::clone(&progress.denied);
                let question = Permission {
                    call: call.clone(),
                    tool: name,
                    target: path.or_else(|| arguments["url"].as_str().map(str::to_owned)),
                    arguments,
                    reason: flagged.or(said),
                    grant,
                };
                (
                    question,
                    Box::new(move |verdict| {
                        if verdict == Verdict::Deny {
                            denied.borrow_mut().insert(call.clone());
                            json!({"behavior": "deny", "message": DECLINED, "toolUseID": call,
                                "decisionClassification": "user_reject"})
                        } else {
                            allow.clone()
                        }
                    }),
                )
            }
            "hook_callback" => {
                let call = &asked["input"];
                let place = call["cwd"]
                    .as_str()
                    .map_or(turn.folder.as_path(), Path::new);
                let reply =
                    if reaches_private(turn, place, text(call, "tool_name"), &call["tool_input"]) {
                        progress
                            .private
                            .borrow_mut()
                            .insert(text(call, "tool_use_id").to_owned());
                        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                        "permissionDecision": "ask", "permissionDecisionReason": PRIVATE}})
                    } else {
                        json!({})
                    };
                return self.peer.reply(&request, &reply);
            }
            "elicitation" => {
                let form =
                    json!({"mode": asked["mode"], "requestedSchema": asked["requested_schema"]});
                let plain = super::codex::elicitation(&form, Verdict::Once);
                if plain["action"] != "accept" {
                    return self.peer.reply(&request, &plain);
                }
                let server = text(&asked, "mcp_server_name");
                let question = Permission {
                    call: format!("mcp-{server}"),
                    tool: "connected_tool".into(),
                    arguments: json!({"server": server}),
                    reason: Some(text(&asked, "message").to_owned()),
                    target: None,
                    grant: Grant::Once,
                };
                (
                    question,
                    Box::new(move |verdict| super::codex::elicitation(&form, verdict)),
                )
            }
            _ => return self.peer.refuse(&request, "Not supported by this client."),
        };
        if turn.server {
            // Only the chat's own tools are for this place.
            return self.peer.reply(&request, &answer(Verdict::Deny));
        }
        let (withdraw, withdrawn) = oneshot::channel();
        self.open.borrow_mut().insert(
            text(&request, "request_id").to_owned(),
            (request.clone(), withdraw),
        );
        let session = Shared::clone(turn.session);
        turn.record.end_message(None);
        replies.push(Box::pin(async move {
            tokio::select! {
                verdict = permission(&session, question) => (request, Some(answer(verdict))),
                _ = withdrawn => (request, None),
            }
        }));
        Ok(())
    }

    /// Lets a stopped turn write its transcript. The program always ends then,
    /// and the next message continues the conversation in a new one.
    pub(super) async fn interrupt(&mut self) -> bool {
        // Claude ends the turn once its open requests have an answer.
        for (request, _) in self.open.take().into_values() {
            let asked = &request["request"];
            let reply = if asked["subtype"] == "elicitation" {
                json!({"action": "cancel"})
            } else {
                json!({"behavior": "deny", "message": "User cancelled tool execution.", "interrupt": true,
                    "toolUseID": asked["tool_use_id"], "decisionClassification": "user_reject"})
            };
            let _ = self.peer.reply(&request, &reply);
        }
        if !self.running {
            return false;
        }
        let Ok(mut messages) = self.peer.listen() else {
            return false;
        };
        let settled = async {
            let _ = self
                .peer
                .ask("interrupt", json!({}), Some(Duration::from_secs(10)))
                .await;
            while let Some(message) = messages.next().await {
                match message["type"].as_str() {
                    Some("control_request") => {
                        let _ = self.peer.refuse(&message, "The turn was stopped.");
                    }
                    Some("result") => break,
                    _ => {}
                }
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(10), settled).await;
        false
    }
}
