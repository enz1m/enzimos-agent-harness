// SPDX-License-Identifier: MIT
//! Codex through `codex app-server`, the interface OpenAI documents for other
//! products. Behaviour follows T3 Code's Codex adapter (MIT; see
//! THIRD-PARTY-NOTICES.md).
use super::{
    Account, AgentId, FLUSH, Grant, PRIVATE, Permission, Start, Turn, Verdict, bridge, error,
    failure, limit, patience, permission,
    process::{Dialect, Launch, Messages, Peer},
    room::{self, Place},
};
use crate::{
    Result, ToolError,
    runtime::{self, ApprovalMode, Shared},
};
use futures_util::{StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

const AGENT: AgentId = AgentId::Codex;
const ANSWER: Duration = Duration::from_secs(120);
const PROFILE: &str = "enzimos";
const TOOL_SECONDS: u64 = 60 * 60;

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

async fn connect(place: &Place) -> Result<Peer> {
    let peer = match place {
        Place::Here(program) => {
            let launch = Launch::new(program, &["app-server"]);
            Peer::start(AGENT, &launch, Dialect::Rpc).await?
        }
        Place::Room(room) => {
            Peer::start(AGENT, &room.errand(room::plain("chat")), Dialect::Rpc).await?
        }
    };
    peer.request(
        "initialize",
        json!({
            "clientInfo": {"name": "enzimos_assistant", "title": "enzimOS Assistant", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true, "optOutNotificationMethods": ["turn/diff/updated"]},
        }),
        Duration::from_secs(30),
    )
    .await?;
    peer.send(&json!({"jsonrpc": "2.0", "method": "initialized"}))?;
    Ok(peer)
}

/// Whether Codex has an account, or a provider of the user's own that needs none.
fn signed_in(read: &Value) -> bool {
    read["account"].is_object() || read["requiresOpenaiAuth"] == false
}

fn window(kind: &str, window: &Value, monthly: bool) -> Option<Value> {
    let used = window["usedPercent"].as_f64()?;
    let minutes = window["windowDurationMins"]
        .as_u64()
        .unwrap_or(match (kind, monthly) {
            ("primary", true) => 30 * 24 * 60,
            ("primary", false) => 5 * 60,
            _ => 7 * 24 * 60,
        });
    Some(
        json!({"minutes": minutes, "used": used.clamp(0.0, 100.0), "resets": window["resetsAt"].as_u64()}),
    )
}

/// The plan's own windows; limits of single models are left out.
fn windows(limits: &Value) -> Vec<Value> {
    let main = &limits["rateLimitsByLimitId"]["codex"];
    let snapshot = if main.is_object() {
        main
    } else {
        &limits["rateLimits"]
    };
    if snapshot["limitId"].as_str().is_some_and(|id| id != "codex") {
        return Vec::new();
    }
    let monthly = matches!(snapshot["planType"].as_str(), Some("free" | "go"));
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|kind| window(kind, &snapshot[kind], monthly))
        .collect()
}

pub(super) async fn account(place: &Place) -> Result<Account> {
    let peer = connect(place).await?;
    let read = peer
        .request("account/read", json!({"refreshToken": false}), ANSWER)
        .await?;
    let own = |key: &str| read["account"][key].as_str().map(str::to_owned);
    let limits = if read["account"]["type"] == "chatgpt" {
        peer.ask(
            "account/rateLimits/read",
            Value::Null,
            Some(Duration::from_secs(20)),
        )
        .await
        .ok()
        .and_then(std::result::Result::ok)
        .map(|limits| windows(&limits))
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(Account {
        signed_in: signed_in(&read),
        email: own("email"),
        plan: own("planType"),
        limits,
    })
}

async fn list_models(peer: &Peer) -> Result<Vec<Value>> {
    let mut models = Vec::new();
    let mut cursor = Value::Null;
    for _ in 0..20 {
        let params = if cursor.is_null() {
            json!({})
        } else {
            json!({"cursor": cursor})
        };
        let page = peer.request("model/list", params, ANSWER).await?;
        models.extend(page["data"].as_array().cloned().unwrap_or_default());
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    models.retain(|model| model["hidden"] != true && model["model"].is_string());
    Ok(models)
}

pub(super) async fn models(place: &Place) -> Result<Vec<Value>> {
    let peer = connect(place).await?;
    let read = peer
        .request("account/read", json!({"refreshToken": false}), ANSWER)
        .await?;
    if !signed_in(&read) {
        return Err(error(AGENT, "signed-out"));
    }
    Ok(list_models(&peer)
        .await?
        .iter()
        .map(|model| {
            let levels = model["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|level| level["reasoningEffort"].as_str())
                .collect::<Vec<_>>();
            let images = model["inputModalities"]
                .as_array()
                .is_none_or(|kinds| kinds.contains(&json!("image")));
            json!({"id": model["model"], "name": model["displayName"], "description": model["description"], "default": model["isDefault"],
                "supported_reasoning_levels": levels, "default_reasoning_level": model["defaultReasoningEffort"], "images": images})
        })
        .collect())
}

/// Signs in through Codex's own browser flow. Codex receives and keeps the result.
pub(super) async fn sign_in(place: &Place, link: impl Fn(&str)) -> Result<()> {
    let unfinished = || {
        failure(
            AGENT,
            "Codex could not finish ChatGPT sign-in. Start again.",
        )
    };
    let peer = connect(place).await?;
    let started = peer
        .request(
            "account/login/start",
            json!({"type": "chatgpt"}),
            Duration::from_secs(30),
        )
        .await?;
    let login = text(&started, "loginId").to_owned();
    let page = url::Url::parse(text(&started, "authUrl"))
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http"))
        .ok_or_else(unfinished)?;
    link(page.as_str());
    let mut messages = peer.listen()?;
    let completed = async {
        while let Some(message) = messages.next().await {
            let params = &message["params"];
            if message["method"] == "account/login/completed"
                && (params["loginId"] == login.as_str() || params["loginId"].is_null())
            {
                return Some(params.clone());
            }
        }
        None
    };
    let Ok(completed) = tokio::time::timeout(Duration::from_secs(300), completed).await else {
        let _ = peer
            .ask(
                "account/login/cancel",
                json!({"loginId": login}),
                Some(Duration::from_secs(5)),
            )
            .await;
        return Err(error(AGENT, "sign-in-timeout"));
    };
    let completed = completed.ok_or_else(unfinished)?;
    if completed["success"] != true {
        return Err(completed["error"]
            .as_str()
            .filter(|error| !error.is_empty())
            .map_or_else(unfinished, |error| failure(AGENT, error)));
    }
    let read = peer
        .request("account/read", json!({"refreshToken": false}), ANSWER)
        .await?;
    if read["account"].is_object() {
        Ok(())
    } else {
        Err(unfinished())
    }
}

pub(super) async fn sign_out(place: &Place) -> Result<()> {
    let peer = connect(place).await?;
    peer.request("account/logout", Value::Null, Duration::from_secs(30))
        .await?;
    Ok(())
}

/// Codex's approval policy and sandbox for each of the panel's modes.
fn policy(mode: ApprovalMode) -> (Value, Value) {
    match mode {
        ApprovalMode::Ask => (json!("untrusted"), json!({"type": "readOnly"})),
        ApprovalMode::WorkspaceEdits => (json!("on-request"), json!({"type": "workspaceWrite"})),
        // Codex still asks, so that a flagged command reaches the user.
        ApprovalMode::FullSend => (json!("untrusted"), json!({"type": "dangerFullAccess"})),
    }
}

/// The name of an error's kind, which Codex sends as a string or an object key.
fn error_kind(info: &Value) -> &str {
    info.as_str()
        .or_else(|| {
            info.as_object()
                .and_then(|o| o.keys().next())
                .map(String::as_str)
        })
        .unwrap_or_default()
}

fn is_limit(info: &Value) -> bool {
    matches!(error_kind(info), "usageLimitExceeded" | "rateLimitExceeded")
        || info["responseTooManyFailedAttempts"]["httpStatusCode"] == 429
}

fn is_signed_out(info: &Value) -> bool {
    error_kind(info) == "unauthorized"
        || info
            .as_object()
            .is_some_and(|o| o.values().any(|detail| detail["httpStatusCode"] == 401))
}

/// When the exhausted windows open again.
fn resets(windows: &[Value]) -> Option<u64> {
    windows
        .iter()
        .filter(|window| window["used"].as_f64().is_some_and(|used| used >= 100.0))
        .filter_map(|window| window["resets"].as_u64())
        .max()
}

/// The answer to a tool server's question, when a plain yes or no can give one.
pub(super) fn elicitation(params: &Value, verdict: Verdict) -> Value {
    if verdict == Verdict::Deny {
        return json!({"action": "decline"});
    }
    // Answers this panel cannot collect. `decline` would read as the user's refusal.
    let cancelled = json!({"action": "cancel"});
    if params["mode"] == "url" {
        return cancelled;
    }
    let session = verdict == Verdict::Session;
    let remembers = |name: &str| {
        let name = name.to_lowercase();
        ["session", "always", "permanent", "forever", "persist"]
            .iter()
            .any(|word| name.contains(word))
    };
    let form = &params["requestedSchema"];
    let mut content = serde_json::Map::new();
    for (key, field) in form["properties"].as_object().into_iter().flatten() {
        let choices = field["oneOf"]
            .as_array()
            .map(|options| {
                options
                    .iter()
                    .map(|option| &option["const"])
                    .collect::<Vec<_>>()
            })
            .or_else(|| {
                field["enum"]
                    .as_array()
                    .map(|options| options.iter().collect())
            })
            .unwrap_or_default();
        let choice = choices.into_iter().find(|choice| {
            let choice = choice.as_str().unwrap_or_default().trim().to_lowercase();
            if session {
                choice.contains("session")
            } else {
                matches!(
                    choice.as_str(),
                    "once"
                        | "accept"
                        | "approve"
                        | "allow"
                        | "allow_once"
                        | "allow once"
                        | "accept_once"
                        | "approve_once"
                        | "allow_this_time"
                )
            }
        });
        if let Some(choice) = choice {
            content.insert(key.clone(), choice.clone());
        } else if field["type"] == "boolean"
            && (remembers(key)
                || remembers(text(field, "title"))
                || remembers(text(field, "description")))
        {
            content.insert(key.clone(), json!(false));
        } else if !field["default"].is_null() {
            content.insert(key.clone(), field["default"].clone());
        }
    }
    if form["required"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|key| key.as_str().is_some_and(|key| !content.contains_key(key)))
    {
        return cancelled;
    }
    let mut answer = json!({"action": "accept"});
    if session {
        answer["_meta"] = json!({"persist": "session"});
    }
    if form.is_object() {
        answer["content"] = Value::Object(content);
    }
    answer
}

fn offers_session(params: &Value) -> bool {
    let persist = &params["_meta"]["persist"];
    let named = |value: &Value| {
        value
            .as_str()
            .is_some_and(|value| value.contains("session"))
    };
    named(persist)
        || persist
            .as_array()
            .is_some_and(|values| values.iter().any(named))
}

/// What a permission request covers, one line for each path or network access.
fn permission_lines(permissions: &Value) -> String {
    let files = &permissions["fileSystem"];
    let mut lines = Vec::new();
    for access in ["read", "write"] {
        for path in files[access].as_array().into_iter().flatten() {
            lines.push(format!("{access} {}", path.as_str().unwrap_or_default()));
        }
    }
    for entry in files["entries"].as_array().into_iter().flatten() {
        let path = &entry["path"];
        let label = match path["type"].as_str() {
            Some("path") => text(path, "path").to_owned(),
            Some("glob_pattern") => text(path, "pattern").to_owned(),
            _ => match path["value"]["kind"].as_str() {
                Some("root") => "/ (entire filesystem)".to_owned(),
                Some("slash_tmp") => "/tmp".to_owned(),
                Some("tmpdir") => "temporary directory".to_owned(),
                Some("minimal") => "minimal system paths".to_owned(),
                Some("project_roots") => {
                    format!("project roots {}", text(&path["value"], "subpath"))
                }
                _ => format!(
                    "{} {}",
                    text(&path["value"], "path"),
                    text(&path["value"], "subpath")
                ),
            },
        };
        lines.push(format!("{} {}", text(entry, "access"), label.trim()));
    }
    if permissions["network"]["enabled"] == true {
        lines.push("network".to_owned());
    }
    lines.sort();
    lines.dedup();
    lines.join("\n")
}

/// The places a request for more access covers.
fn permission_paths(permissions: &Value) -> Vec<&str> {
    let files = &permissions["fileSystem"];
    let listed = ["read", "write"]
        .into_iter()
        .flat_map(|access| files[access].as_array().into_iter().flatten())
        .filter_map(Value::as_str);
    let entries = files["entries"].as_array().into_iter().flatten();
    listed
        .chain(
            entries
                .filter(|entry| !matches!(text(entry, "access"), "deny" | "none"))
                .filter_map(|entry| {
                    let path = &entry["path"];
                    let special = &path["value"];
                    path["path"]
                        .as_str()
                        .or_else(|| path["pattern"].as_str())
                        .or_else(|| (special["kind"] == "root").then_some("/"))
                        .or_else(|| special["path"].as_str())
                        .or_else(|| special["subpath"].as_str())
                }),
        )
        .collect()
}

/// How the panel names a patch: the tool, its arguments and the paths it touches.
fn patch(changes: &Value) -> (&'static str, Value, String) {
    let changes = changes.as_array().map(Vec::as_slice).unwrap_or_default();
    let line = |change: &Value| {
        let kind = change["kind"]["type"]
            .as_str()
            .or_else(|| change["kind"].as_str());
        let moved = change["kind"]["move_path"]
            .as_str()
            .map_or_else(String::new, |to| format!(" -> {to}"));
        format!(
            "{} {}{moved}",
            kind.unwrap_or("update"),
            text(change, "path")
        )
    };
    let paths = changes.iter().map(line).collect::<Vec<_>>().join("\n");
    match changes {
        [change] => {
            let tool = if paths.starts_with("delete ") {
                "delete_file"
            } else {
                "file_write"
            };
            (
                tool,
                json!({"path": change["path"], "diff": change["diff"]}),
                paths,
            )
        }
        _ => {
            let diff = changes
                .iter()
                .map(|change| text(change, "diff"))
                .collect::<Vec<_>>()
                .join("\n");
            ("edit_files", json!({"files": paths, "diff": diff}), paths)
        }
    }
}

/// The tool behind an item, when it is neither the chat's own nor one of those that
/// cannot be switched off and do nothing without them.
fn foreign(item: &Value, own_thread: bool) -> Option<String> {
    let kind = item["type"].as_str()?;
    if !own_thread {
        return Some("helper_agent".into());
    }
    let (server, tool) = (text(item, "server"), text(item, "tool"));
    match kind {
        "agentMessage" | "contextCompaction" | "plan" | "reasoning" | "userMessage" => None,
        // The sandbox and the refused request leave a patch without effect.
        "fileChange" => None,
        "mcpToolCall" if server == bridge::NAME => None,
        "mcpToolCall"
            if server == "codex"
                && matches!(
                    tool,
                    "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource"
                ) =>
        {
            None
        }
        "mcpToolCall" => Some(format!("{server}/{tool}")),
        "dynamicToolCall" => Some(tool.to_owned()),
        other => Some(other.to_owned()),
    }
}

#[derive(Default)]
struct Active {
    thread: String,
    turn: Option<String>,
}

type Reply = (Value, Option<Value>);
type Replies = FuturesUnordered<LocalBoxFuture<'static, Reply>>;

pub(super) struct Codex {
    pub(super) peer: Peer,
    /// Whether it runs without a sandbox.
    full: bool,
    /// The conversation this process has loaded.
    thread: RefCell<Option<String>>,
    /// Every conversation this process was asked to open.
    opened: Rc<RefCell<HashSet<String>>>,
    active: RefCell<Option<Active>>,
    /// Permission requests Codex is waiting on, with a way to withdraw each card.
    open: RefCell<HashMap<String, (Value, oneshot::Sender<()>)>>,
    efforts: RefCell<HashMap<String, String>>,
    limits: RefCell<Vec<Value>>,
    checked: Cell<bool>,
    /// Whether the last turn failed because the model had no capacity.
    overloaded: Cell<bool>,
}

const CAPACITY_RETRIES: u32 = 5;
const CAPACITY_PAUSE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 2_000 });

/// What one Codex turn has shown so far.
#[derive(Default)]
struct Progress {
    patches: HashMap<String, Value>,
    thoughts: HashSet<String>,
    tokens: u64,
    /// The conversation's output tokens before this turn.
    before: Option<u64>,
    retried: bool,
    problem: Option<Value>,
    /// Tool calls that have not ended.
    working: HashSet<String>,
}

impl Codex {
    pub(super) async fn start(place: &Place, turn: &Turn<'_>) -> Result<Self> {
        Ok(Self {
            full: turn.mode == ApprovalMode::FullSend,
            peer: connect(place).await?,
            thread: RefCell::default(),
            opened: Rc::default(),
            active: RefCell::default(),
            open: RefCell::default(),
            efforts: RefCell::default(),
            limits: RefCell::default(),
            checked: Cell::new(false),
            overloaded: Cell::new(false),
        })
    }

    /// Finds a tool that is not the chat's own in what Codex reports.
    pub(super) fn watch(&self) -> impl FnMut(&Value) -> Option<String> + 'static {
        let opened = Rc::clone(&self.opened);
        move |message| {
            let params = &message["params"];
            let own = params["threadId"]
                .as_str()
                .is_some_and(|thread| opened.borrow().contains(thread));
            text(message, "method")
                .starts_with("item/")
                .then(|| foreign(&params["item"], own))?
        }
    }

    /// Codex forgets the protected paths once a turn ran without a sandbox.
    pub(super) fn fits(&self, turn: &Turn<'_>) -> bool {
        self.full == (turn.mode == ApprovalMode::FullSend)
    }

    async fn check(&self) -> Result<()> {
        if self.checked.get() {
            return Ok(());
        }
        let read = self
            .peer
            .request("account/read", json!({"refreshToken": false}), ANSWER)
            .await?;
        if !signed_in(&read) {
            return Err(error(AGENT, "signed-out"));
        }
        for model in list_models(&self.peer).await? {
            if let Some(level) = model["defaultReasoningEffort"].as_str() {
                self.efforts
                    .borrow_mut()
                    .insert(text(&model, "model").to_owned(), level.to_owned());
            }
        }
        self.checked.set(true);
        Ok(())
    }

    /// Opens the conversation this turn continues and adds the chat so far when it is new.
    async fn open_thread(&self, turn: &mut Turn<'_>, effort: Option<&str>) -> Result<String> {
        if let Start::Resume(id) = &turn.start
            && self.thread.borrow().as_ref() == Some(id)
        {
            return Ok(id.clone());
        }
        let mut config = json!({
            // The panel has no place for a plan.
            "tools.update_plan.enabled": false,
            "mcp_optional_startup_grace_ms": 10_000,
            "features.concurrent_reasoning_summaries": true,
        });
        if let Some(effort) = effort {
            config["model_reasoning_effort"] = json!(effort);
        }
        if turn.server {
            // The other built-in tools are switched off where the program starts.
            config["web_search"] = json!("disabled");
            config["agents.enabled"] = json!(false);
            config["project_doc_max_bytes"] = json!(0);
        } else if !self.full {
            // Reading needs no approval inside Codex's sandbox.
            let denied: serde_json::Map<_, _> = turn
                .private
                .0
                .iter()
                .filter_map(|path| Some((path.to_str()?.to_owned(), json!("deny"))))
                .collect();
            config["default_permissions"] = json!(PROFILE);
            config["permissions"] =
                json!({(PROFILE): {"extends": ":workspace", "filesystem": denied}});
        }
        if let Some(server) = &turn.tools {
            let (key, value) = &server.environment;
            config[format!("mcp_servers.{}", bridge::NAME)] = json!({
                "command": server.command, "args": server.arguments, "env": {(key): value},
                "tool_timeout_sec": TOOL_SECONDS,
                // Codex would hide these tools behind a search or its scripts.
                "omit_tools_from": ["code_mode", "deferred"],
            });
        }
        let (approval, _) = policy(turn.mode);
        let mut common = json!({
            "cwd": turn.folder, "model": turn.model, "config": config,
            "approvalPolicy": approval, "approvalsReviewer": "user",
            "developerInstructions": super::instructions(turn),
        });
        if self.full {
            common["sandbox"] = json!("danger-full-access");
        } else if turn.server {
            common["sandbox"] = json!("read-only");
        }
        let existing = match &turn.start {
            Start::Resume(id) => Some(("thread/resume", id, None)),
            Start::Fork(id, last) => Some(("thread/fork", id, Some(last))),
            Start::Fresh => None,
        };
        if let Some((method, id, last)) = existing {
            let mut params = common.clone();
            params["threadId"] = json!(id);
            params["excludeTurns"] = json!(true);
            if let Some(last) = last {
                params["lastTurnId"] = json!(last);
            }
            for _ in 0..5 {
                match self.peer.ask(method, params.clone(), Some(ANSWER)).await? {
                    Ok(opened) => {
                        if let Some(id) = opened["thread"]["id"].as_str() {
                            return Ok(id.to_owned());
                        }
                        break;
                    }
                    Err(refusal) if text(&refusal, "message").contains("archived") => {
                        self.peer
                            .request("thread/unarchive", json!({"threadId": id}), ANSWER)
                            .await?;
                    }
                    Err(refusal) if text(&refusal, "message").contains("is closing") => {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    // Codex no longer has the conversation; the chat's text continues it.
                    Err(_) => break,
                }
            }
        }
        let opened = self.peer.request("thread/start", common, ANSWER).await?;
        turn.give_history();
        opened["thread"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| failure(AGENT, "Codex did not open a conversation."))
    }

    pub(super) async fn turn(&mut self, turn: &mut Turn<'_>) -> Result<Option<u64>> {
        self.check().await?;
        let effort = turn
            .effort
            .clone()
            .or_else(|| self.efforts.borrow().get(&turn.model).cloned());
        let thread = self.open_thread(turn, effort.as_deref()).await?;
        self.thread.replace(Some(thread.clone()));
        self.opened.borrow_mut().insert(thread.clone());
        turn.session.borrow_mut().thread.id = Some(thread.clone());
        let mut messages = self.peer.listen()?;
        // Requests from before this turn have nobody left to answer them.
        while let Some(stale) = messages.waiting() {
            if stale.get("id").is_some() {
                self.peer.refuse(&stale, "The turn has ended.")?;
            }
        }
        let mut input = vec![json!({"type": "text", "text": turn.text})];
        input.extend(
            turn.images
                .iter()
                .map(|url| json!({"type": "image", "url": url})),
        );
        let (mut tokens, mut attempts) = (0, 0);
        loop {
            let ended = self
                .converse(turn, &mut messages, &thread, input, effort.as_deref())
                .await;
            if ended.is_err() && self.overloaded.take() && attempts < CAPACITY_RETRIES {
                if attempts == 0 {
                    turn.record.note("The model is at capacity. Trying again…");
                    turn.record.settle().await;
                }
                let pause = CAPACITY_PAUSE * 2_u32.pow(attempts);
                tokio::time::sleep(pause.min(Duration::from_secs(30))).await;
                attempts += 1;
                // The conversation has the message already; an empty turn continues it.
                input = Vec::new();
                continue;
            }
            tokens += ended?;
            // A message sent as the turn ended starts the next one.
            let late = turn.session.borrow().queued_steers();
            if late.is_empty() {
                return Ok((tokens > 0).then_some(tokens));
            }
            turn.record.finish();
            turn.session.borrow_mut().take_steers();
            input = vec![json!({"type": "text", "text": late.join("\n\n")})];
        }
    }

    async fn converse(
        &self,
        turn: &mut Turn<'_>,
        messages: &mut Messages<'_>,
        thread: &str,
        input: Vec<Value>,
        effort: Option<&str>,
    ) -> Result<u64> {
        let (approval, sandbox) = policy(turn.mode);
        let mut params = json!({
            "threadId": thread, "input": input, "cwd": turn.folder, "model": turn.model,
            "summary": "auto", "approvalsReviewer": "user",
            "approvalPolicy": approval, "sandboxPolicy": sandbox,
        });
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        self.active.replace(Some(Active {
            thread: thread.to_owned(),
            turn: None,
        }));
        let id = match self.peer.ask("turn/start", params, Some(ANSWER)).await? {
            Ok(started) => started["turn"]["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| failure(AGENT, "Codex did not start the turn."))?,
            Err(refusal) => {
                self.active.replace(None);
                return Err(failure(AGENT, text(&refusal, "message")));
            }
        };
        if let Some(active) = self.active.borrow_mut().as_mut() {
            active.turn = Some(id.clone());
        }
        if let Some(last) = turn.session.borrow_mut().thread.turns.last_mut() {
            *last = Some(id.clone());
        }
        let mut progress = Progress::default();
        let mut replies = Replies::new();
        let mut flush_at = None;
        let steered = std::rc::Rc::clone(&turn.session.borrow().steered);
        let mut heard = Instant::now();
        let ended = loop {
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
                    self.open.borrow_mut().remove(&request["id"].to_string());
                    if let Some(reply) = reply {
                        self.peer.reply(&request, &reply)?;
                    }
                }
                () = steered.notified() => self.steer(turn, thread, &id).await?,
                message = messages.next() => {
                    let message = message.ok_or_else(|| self.peer.stopped())?;
                    // Another attempt to reach the service is no sign of life.
                    let method = text(&message, "method");
                    if ["item/", "turn/", "thread/tokenUsage/"].iter().any(|own| method.starts_with(own)) {
                        heard = Instant::now();
                    }
                    if message.get("id").is_some_and(|id| !id.is_null()) {
                        self.asked(turn, &progress, message, &mut replies)?;
                    } else if let Some(ended) = self.told(turn, &mut progress, thread, &id, &message) {
                        break ended;
                    }
                    turn.record.settle().await;
                }
                () = tokio::time::sleep_until(heard + patience()), if replies.is_empty() && progress.working.is_empty() => {
                    return Err(error(AGENT, "no-answer"));
                }
            }
        };
        self.active.replace(None);
        self.open.take();
        turn.record.finish();
        if let Some(last) = turn.session.borrow_mut().thread.turns.last_mut() {
            *last = Some(id);
        }
        match ended["status"].as_str() {
            Some("failed") => {
                let problem = if ended["error"].is_object() {
                    ended["error"].clone()
                } else {
                    progress.problem.unwrap_or_default()
                };
                Err(self.explain(&problem).await)
            }
            _ => Ok(progress.tokens),
        }
    }

    async fn explain(&self, problem: &Value) -> ToolError {
        let info = &problem["codexErrorInfo"];
        self.overloaded.set(error_kind(info) == "serverOverloaded");
        if is_limit(info) {
            let read = self
                .peer
                .ask(
                    "account/rateLimits/read",
                    Value::Null,
                    Some(Duration::from_secs(10)),
                )
                .await;
            let at = match read {
                Ok(Ok(limits)) => resets(&windows(&limits)),
                _ => None,
            };
            return limit(AGENT, at.or_else(|| resets(&self.limits.borrow())));
        }
        if is_signed_out(info) {
            self.checked.set(false);
            return error(AGENT, "signed-out");
        }
        let message = problem["additionalDetails"]
            .as_str()
            .filter(|details| !details.trim().is_empty())
            .or_else(|| problem["message"].as_str())
            .unwrap_or("Codex could not finish the turn.");
        failure(AGENT, message)
    }

    async fn steer(&self, turn: &mut Turn<'_>, thread: &str, id: &str) -> Result<()> {
        loop {
            let Some(message) = turn.session.borrow().queued_steers().into_iter().next() else {
                return Ok(());
            };
            let params = json!({"threadId": thread, "expectedTurnId": id, "clientUserMessageId": runtime::token(),
                "input": [{"type": "text", "text": message}]});
            if self
                .peer
                .ask("turn/steer", params, Some(Duration::from_secs(30)))
                .await?
                .is_err()
            {
                // The turn is ending; the message starts the next one.
                return Ok(());
            }
            turn.record.end_message(None);
            turn.session.borrow_mut().accept_steer();
        }
    }

    /// Handles one notification; returns the turn when it has ended.
    fn told(
        &self,
        turn: &mut Turn<'_>,
        progress: &mut Progress,
        thread: &str,
        id: &str,
        message: &Value,
    ) -> Option<Value> {
        let method = message["method"].as_str().unwrap_or_default();
        let params = &message["params"];
        match method {
            "account/rateLimits/updated" => {
                let read = windows(params);
                if !read.is_empty() {
                    self.limits.replace(read);
                }
                return None;
            }
            "serverRequest/resolved" => {
                // Codex answered or dropped the request itself.
                let request = params["requestId"].to_string();
                self.open.borrow_mut().remove(&request);
                return None;
            }
            _ => {}
        }
        // Helpers Codex starts have threads of their own.
        if params["threadId"].as_str().is_some_and(|own| own != thread) {
            return None;
        }
        let item = &params["item"];
        let record = &mut turn.record;
        let delta = text(params, "delta");
        let item_id = text(params, "itemId");
        match method {
            "item/agentMessage/delta" => record.say(delta),
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                progress.thoughts.insert(item_id.to_owned());
                record.thought(delta);
            }
            "item/reasoning/summaryPartAdded" if progress.thoughts.contains(item_id) => {
                record.thought("\n\n");
            }
            "item/commandExecution/outputDelta" => record.output(item_id, delta),
            "item/started" => {
                let kind = text(item, "type");
                if !matches!(
                    kind,
                    "agentMessage" | "reasoning" | "userMessage" | "contextCompaction"
                ) {
                    progress.working.insert(text(item, "id").to_owned());
                }
                Self::began(record, progress, item);
            }
            "item/completed" => {
                progress.working.remove(text(item, "id"));
                Self::ended(record, progress, item);
            }
            "thread/tokenUsage/updated" => {
                let of = |part: &str| params["tokenUsage"][part]["outputTokens"].as_u64();
                if let (Some(total), Some(last)) = (of("total"), of("last")) {
                    let before = progress.before.get_or_insert(total.saturating_sub(last));
                    progress.tokens = total.saturating_sub(*before);
                }
            }
            "error" => {
                if params["willRetry"] == true {
                    if !std::mem::replace(&mut progress.retried, true) {
                        record.note(text(&params["error"], "message"));
                    }
                } else {
                    progress.problem = Some(params["error"].clone());
                }
            }
            "turn/completed" if params["turn"]["id"] == id => return Some(params["turn"].clone()),
            _ => {}
        }
        None
    }

    fn began(record: &mut super::Record, progress: &mut Progress, item: &Value) {
        let id = text(item, "id");
        match item["type"].as_str().unwrap_or_default() {
            "commandExecution" => {
                // The shell wrapper around a single command only hides it.
                let command = match item["commandActions"].as_array().map(Vec::as_slice) {
                    Some([only]) if only["command"].is_string() => &only["command"],
                    _ => &item["command"],
                };
                record.call(
                    id,
                    "bash",
                    "",
                    "",
                    json!({"command": command, "folder": item["cwd"]}),
                );
            }
            "fileChange" => {
                let (tool, arguments, _) = patch(&item["changes"]);
                progress
                    .patches
                    .insert(id.to_owned(), item["changes"].clone());
                record.call(id, tool, "", "", arguments);
            }
            // The harness reports calls to its own tools itself.
            "mcpToolCall" if item["server"] == bridge::NAME => record.end_message(None),
            "mcpToolCall" => {
                let (server, tool) = (text(item, "server"), text(item, "tool"));
                let name = format!("mcp_{server}_{tool}");
                record.call(id, &name, "", server, item["arguments"].clone());
            }
            "dynamicToolCall" => {
                record.call(id, text(item, "tool"), "", "", item["arguments"].clone());
            }
            "webSearch" => record.call(id, "web_search", "", "", json!({"query": item["query"]})),
            "collabAgentToolCall" => {
                record.call(
                    id,
                    "helper_agent",
                    "",
                    "",
                    json!({"prompt": item["prompt"]}),
                );
            }
            _ => {}
        }
    }

    fn ended(record: &mut super::Record, progress: &mut Progress, item: &Value) {
        let id = text(item, "id");
        let kind = item["type"].as_str().unwrap_or_default();
        match kind {
            "agentMessage" => record.end_message(Some(text(item, "text"))),
            "reasoning" => {
                if !progress.thoughts.contains(id) {
                    let summary = item["summary"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    record.thought(&summary);
                }
                record.end_thought();
            }
            _ => {
                // A quick item can end without a start of its own.
                Self::began(record, progress, item);
                let output = match kind {
                    "commandExecution" => item["aggregatedOutput"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    "mcpToolCall" => item["error"]["message"].as_str().map_or_else(
                        || {
                            item["result"]["content"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|part| part["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        },
                        str::to_owned,
                    ),
                    _ => String::new(),
                };
                let (status, output) = match item["status"].as_str() {
                    Some("declined") => ("failed", runtime::COMMAND_DENIED.to_owned()),
                    Some("failed") => ("failed", output),
                    _ => ("completed", output),
                };
                record.returned(id, status, &output);
            }
        }
    }

    /// Starts answering one of Codex's requests.
    fn asked(
        &self,
        turn: &mut Turn<'_>,
        progress: &Progress,
        request: Value,
        replies: &mut Replies,
    ) -> Result<()> {
        let method = request["method"].as_str().unwrap_or_default().to_owned();
        let params = request["params"].clone();
        let full = turn.mode == ApprovalMode::FullSend;
        let reason = params["reason"]
            .as_str()
            .filter(|reason| !reason.trim().is_empty())
            .map(str::to_owned);
        let call = text(&params, "itemId").to_owned();
        let decision = |verdict: Verdict| {
            json!({"decision": match verdict {
                Verdict::Deny => "decline",
                Verdict::Once | Verdict::Session => "accept",
            }})
        };
        let (question, answer): (Permission, Box<dyn Fn(Verdict) -> Value>) = match method.as_str()
        {
            "item/commandExecution/requestApproval" => {
                let command = text(&params, "command");
                let network = &params["networkApprovalContext"];
                let place = params["cwd"]
                    .as_str()
                    .map_or(turn.folder.as_path(), Path::new);
                let flagged = if turn.private.reached_by(place, command) {
                    Some(PRIVATE.to_owned())
                } else {
                    crate::command_policy::shell_reason(command)
                };
                if full && !network.is_object() && flagged.is_none() {
                    return self.peer.reply(&request, &decision(Verdict::Once));
                }
                let question = if network.is_object() {
                    let host = format!("{} {}", text(network, "protocol"), text(network, "host"));
                    Permission {
                        call,
                        tool: "network_access".into(),
                        arguments: json!({"command": command}),
                        reason,
                        target: Some(host),
                        grant: Grant::same(
                            "network",
                            &json!([network["protocol"], network["host"], network["port"]]),
                        ),
                    }
                } else {
                    Permission {
                        call,
                        tool: "bash".into(),
                        arguments: json!({"command": command, "folder": params["cwd"]}),
                        // A dangerous command asks each time.
                        grant: if flagged.is_some() {
                            Grant::Once
                        } else {
                            Grant::same("bash", &json!([command, params["cwd"]]))
                        },
                        reason: flagged.or(reason),
                        target: None,
                    }
                };
                (question, Box::new(decision))
            }
            "item/fileChange/requestApproval" => {
                let changes = progress.patches.get(&call).cloned().unwrap_or_default();
                let (tool, mut arguments, mut paths) = patch(&changes);
                if let Some(root) = params["grantRoot"].as_str() {
                    arguments["folder"] = json!(root);
                    if !paths.is_empty() {
                        paths.push('\n');
                    }
                    paths.push_str("write ");
                    paths.push_str(root);
                }
                let files: Vec<&str> = changes
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|change| {
                        let moved = change["kind"]["move_path"].as_str();
                        [Some(text(change, "path")), moved]
                    })
                    .flatten()
                    .collect();
                let private = files
                    .iter()
                    .any(|path| turn.private.holds(&turn.folder, path, false));
                if full && !private {
                    return self.peer.reply(&request, &decision(Verdict::Once));
                }
                // Leave to write in a whole folder is more than the card's files.
                let grant = if private || params["grantRoot"].is_string() {
                    Grant::Once
                } else {
                    Grant::edits(&turn.folder, &files)
                };
                let question = Permission {
                    call,
                    tool: tool.into(),
                    arguments,
                    reason: if private {
                        Some(PRIVATE.into())
                    } else {
                        reason
                    },
                    target: (!paths.is_empty()).then_some(paths),
                    grant,
                };
                (question, Box::new(decision))
            }
            "item/permissions/requestApproval" => {
                let permissions = params["permissions"].clone();
                let private = permission_paths(&permissions)
                    .iter()
                    .any(|path| turn.private.holds(&turn.folder, path, true));
                let question = Permission {
                    call,
                    tool: "extra_access".into(),
                    arguments: Value::Null,
                    reason: if private {
                        Some(PRIVATE.into())
                    } else {
                        reason
                    },
                    target: Some(permission_lines(&permissions)),
                    grant: if private { Grant::Once } else { Grant::Offered },
                };
                (
                    question,
                    Box::new(move |verdict| match verdict {
                        Verdict::Deny => json!({"permissions": {}, "scope": "turn"}),
                        Verdict::Once => json!({"permissions": permissions, "scope": "turn"}),
                        Verdict::Session => json!({"permissions": permissions, "scope": "session"}),
                    }),
                )
            }
            "mcpServer/elicitation/request" => {
                let plain = elicitation(&params, Verdict::Once);
                let own = params["serverName"] == bridge::NAME;
                // The harness's own tools ask through the desktop's consent.
                // Full access covers a server's tools; its own questions are the user's.
                let tool = params["_meta"]["codex_approval_kind"] == "mcp_tool_call";
                if plain["action"] != "accept" || own || (full && tool) {
                    return self.peer.reply(&request, &plain);
                }
                let server = text(&params, "serverName");
                let question = Permission {
                    call: format!("mcp-{server}"),
                    tool: "connected_tool".into(),
                    arguments: json!({"server": server, "request": params["_meta"]["tool_params"]}),
                    reason: Some(text(&params, "message").to_owned()),
                    target: params["_meta"]["tool_name"].as_str().map(str::to_owned),
                    grant: if offers_session(&params) {
                        Grant::Offered
                    } else {
                        Grant::Once
                    },
                };
                (
                    question,
                    Box::new(move |verdict| elicitation(&params, verdict)),
                )
            }
            "item/tool/requestUserInput" => {
                // The panel has no form; the instructions ask for plain questions.
                let answers = params["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|question| question["id"].as_str())
                    .map(|id| (id.to_owned(), json!({"answers": ["Ask this in your reply and end the turn; the user will answer there."]})))
                    .collect::<serde_json::Map<_, _>>();
                return self.peer.reply(&request, &json!({"answers": answers}));
            }
            _ => return self.peer.refuse(&request, "Not supported by this client."),
        };
        if turn.server {
            // Only the chat's own tools are for this place.
            return self.peer.reply(&request, &answer(Verdict::Deny));
        }
        let (withdraw, withdrawn) = oneshot::channel();
        self.open
            .borrow_mut()
            .insert(request["id"].to_string(), (request.clone(), withdraw));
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

    /// Stops the running turn as the user's Stop does; false when Codex has to end.
    pub(super) async fn interrupt(&mut self) -> bool {
        for (request, _) in self.open.take().into_values() {
            let reply = match request["method"].as_str() {
                Some("mcpServer/elicitation/request") => json!({"action": "cancel"}),
                Some("item/permissions/requestApproval") => {
                    json!({"permissions": {}, "scope": "turn"})
                }
                _ => json!({"decision": "cancel"}),
            };
            let _ = self.peer.reply(&request, &reply);
        }
        let Some(Active {
            thread,
            turn: Some(turn),
        }) = self.active.take()
        else {
            // Nothing says whether the turn began.
            return false;
        };
        let Ok(mut messages) = self.peer.listen() else {
            return false;
        };
        let settled = async {
            let asked = self
                .peer
                .ask(
                    "turn/interrupt",
                    json!({"threadId": thread, "turnId": turn}),
                    Some(Duration::from_secs(10)),
                )
                .await;
            if !matches!(asked, Ok(Ok(_))) {
                return false;
            }
            while let Some(message) = messages.next().await {
                if message.get("id").is_some_and(|id| !id.is_null()) {
                    let _ = self.peer.refuse(&message, "The turn was stopped.");
                } else if message["method"] == "turn/completed"
                    && message["params"]["turn"]["id"] == turn
                {
                    return true;
                }
            }
            false
        };
        tokio::time::timeout(Duration::from_secs(10), settled)
            .await
            .unwrap_or(false)
    }
}
