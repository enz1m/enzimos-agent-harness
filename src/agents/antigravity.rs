// SPDX-License-Identifier: MIT
//! Antigravity through `agy acp`, its Agent Client Protocol server. Behaviour
//! follows T3 Code's Antigravity adapter (MIT; see THIRD-PARTY-NOTICES.md).
use super::{
    Account, AgentId, FLUSH, Grant, PRIVATE, Permission, Start, Turn, Verdict, bridge, error,
    failure, inside, limit, named_paths, permission,
    process::{Dialect, Launch, Messages, Opener, Peer, Runner},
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
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use tokio::time::Instant;

const AGENT: AgentId = AgentId::Antigravity;
const ANSWER: Duration = Duration::from_secs(60);
/// Without an update, an open tool or an open question for this long, a turn has failed.
const SILENCE: Duration = Duration::from_secs(15 * 60);
/// How long a turn waits for a command that runs on after the agent's reply.
const COMMAND: Duration = Duration::from_secs(30 * 60);
/// How long the agent may take to comment on such a command once it has ended.
const COMMENT: Duration = Duration::from_secs(60);
const OUTSIDE: &str = "Reads outside this chat's folder.";
const MAX_IMAGES: usize = 30 * 1024 * 1024;
const MAX_MODELS: usize = 24;
const CERTIFICATES: [&str; 4] = [
    "/etc/ssl/certs/ca-bundle.crt",
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/cert.pem",
];
const REMOVED: [&str; 14] = [
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ACP_ENABLE_OAUTH",
    "BROWSER",
    "CLOUDSDK_CORE_PROJECT",
    "GCLOUD_PROJECT",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "DISPLAY",
    "WAYLAND_DISPLAY",
];

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// The first of `keys` that holds a word.
fn first<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|key| value[key].as_str())
        .find(|text| !text.trim().is_empty())
}

/// The home Antigravity keeps this account in, apart from the user's terminal.
fn home(state: &Path) -> Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let home = state.join("antigravity");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home.join(".gemini"))
        .map_err(|_| failure(AGENT, "The account's folder cannot be written."))?;
    Ok(home)
}

/// The program with this account. It gets no display: it would open a browser
/// by itself where the user is signed out.
fn launch(program: &Path, home: &Path, arguments: &[&str]) -> Launch {
    let mut launch = Launch::new(program, arguments);
    launch.removed = REMOVED.map(str::to_owned).to_vec();
    launch.environment = vec![
        (
            "GEMINI_HOME",
            home.join(".gemini").to_string_lossy().into_owned(),
        ),
        ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1".into()),
        ("AGY_ACP_FORCE_FILE_STORAGE", "1".into()),
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "true".into()),
        ("PYTHONUNBUFFERED", "1".into()),
    ];
    // Its bundled Python can look for certificates where this system has none.
    if ["SSL_CERT_FILE", "SSL_CERT_DIR"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
        && let Some(bundle) = CERTIFICATES.iter().find(|path| Path::new(path).exists())
    {
        launch
            .environment
            .push(("SSL_CERT_FILE", (*bundle).to_owned()));
    }
    launch
}

fn server(program: &Path, home: &Path) -> Launch {
    let profile = home.join(".gemini");
    launch(
        program,
        home,
        &[
            "acp",
            "--gemini-dir",
            &profile.to_string_lossy(),
            "--app-data-dir",
            // `agy usage` finds the sign-in only in this folder of its home.
            "antigravity-cli",
        ],
    )
}

/// The failure behind a refused request.
fn refused(error: &Value) -> ToolError {
    let said = text(error, "message");
    if error["code"] == -32000 || said.starts_with("No browser is available here") {
        return super::error(AGENT, "signed-out");
    }
    problem(said).unwrap_or_else(|| {
        failure(
            AGENT,
            if said.is_empty() {
                "Antigravity refused the request."
            } else {
                said
            },
        )
    })
}

async fn request(peer: &Peer, method: &str, params: Value) -> Result<Value> {
    peer.ask(method, params, Some(ANSWER))
        .await?
        .map_err(|e| refused(&e))
}

async fn hello(peer: &Peer) -> Result<Value> {
    request(
        peer,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
            "clientInfo": {"name": "enzimos", "title": "enzimOS", "version": env!("CARGO_PKG_VERSION")},
        }),
    )
    .await
}

const SIGN_IN: &str = "authenticate";

fn google() -> Value {
    json!({"methodId": "oauth-personal"})
}

/// Starts the program signed in; `signed-out` when there is no sign-in to use.
async fn connect(runner: &impl Runner) -> Result<(Peer, Value)> {
    let peer = Peer::start(AGENT, runner, Dialect::Rpc).await?;
    let ready = hello(&peer).await?;
    request(&peer, SIGN_IN, google()).await?;
    Ok((peer, ready))
}

async fn open(place: &Place, state: &Path) -> Result<(Peer, Value)> {
    match place {
        Place::Here(program) => connect(&server(program, &home(state)?)).await,
        Place::Room(room) => connect(&room.errand(room::plain("chat"))).await,
    }
}

/// The plan's windows. Gemini and the other companies' models are metered apart.
fn windows(usage: &Value) -> Vec<Value> {
    let mut rows = Vec::new();
    for group in usage["command"]["data"]["groups"]
        .as_array()
        .into_iter()
        .flatten()
    {
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            let minutes = match text(bucket, "window") {
                "5h" => 5 * 60,
                "weekly" => 7 * 24 * 60,
                _ => continue,
            };
            let Some(left) = bucket["remaining_fraction"].as_f64() else {
                continue;
            };
            // A window that has not started resets at the epoch.
            let resets = chrono::DateTime::parse_from_rfc3339(text(bucket, "reset_time"))
                .ok()
                .map(|at| at.timestamp())
                .filter(|at| *at > 0);
            let id = text(bucket, "id");
            let name = text(group, "name");
            let models = if id.starts_with("gemini-") || name.to_lowercase().starts_with("gemini") {
                None
            } else if id.starts_with("3p-") {
                Some("Claude and GPT")
            } else {
                Some(name).filter(|name| !name.is_empty())
            };
            rows.push(
                json!({"minutes": minutes, "used": ((1.0 - left) * 100.0).clamp(0.0, 100.0),
                "resets": resets, "models": models}),
            );
        }
    }
    rows
}

pub(super) async fn account(place: &Place, state: &Path) -> Result<Account> {
    match open(place, state).await {
        Ok(_) => {}
        Err(e) if e == error(AGENT, "signed-out") => return Ok(Account::default()),
        Err(e) => return Err(e),
    }
    let limit = Duration::from_secs(20);
    let usage = match place {
        Place::Here(program) => {
            let home = home(state)?;
            let mut usage = launch(program, &home, &["usage", "--json"]);
            usage
                .environment
                .push(("HOME", home.to_string_lossy().into_owned()));
            usage.folder.clone_from(&home);
            usage.output(limit).await
        }
        Place::Room(room) => room.errand(room::plain("usage")).output(limit).await,
    };
    let limits = usage
        .ok()
        .and_then(|(_, output)| serde_json::from_str::<Value>(output.trim()).ok())
        .filter(|usage| usage["status"] == "SUCCESS")
        .map(|usage| windows(&usage))
        .unwrap_or_default();
    Ok(Account {
        signed_in: true,
        limits,
        ..Account::default()
    })
}

/// A session's setting with its choices, which can come in groups.
struct Choice<'a> {
    id: &'a str,
    current: &'a str,
    values: Vec<(&'a str, &'a str)>,
}

fn choice<'a>(options: &'a Value, wanted: impl Fn(&Value) -> bool) -> Option<Choice<'a>> {
    let option = options.as_array()?.iter().find(|option| wanted(option))?;
    let mut values = Vec::new();
    for entry in option["options"].as_array().into_iter().flatten() {
        let one = std::slice::from_ref(entry);
        for value in entry["options"].as_array().map_or(one, Vec::as_slice) {
            if let Some(id) = value["value"].as_str() {
                values.push((id, value["name"].as_str().unwrap_or(id)));
            }
        }
    }
    Some(Choice {
        id: option["id"].as_str()?,
        current: text(option, "currentValue"),
        values,
    })
}

fn model_choice(options: &Value) -> Option<Choice<'_>> {
    choice(options, |option| option["id"] == "model")
}

fn effort_choice(options: &Value) -> Option<Choice<'_>> {
    choice(options, |option| option["category"] == "thought_level")
}

/// Changes one of the session's settings and returns them all.
async fn configure(peer: &Peer, session: &str, id: &str, value: &str) -> Result<Option<Value>> {
    let mut answer = request(
        peer,
        "session/set_config_option",
        json!({"sessionId": session, "configId": id, "value": value}),
    )
    .await?;
    Ok(Some(answer["configOptions"].take()).filter(Value::is_array))
}

pub(super) async fn models(place: &Place, state: &Path) -> Result<Vec<Value>> {
    let (peer, _) = open(place, state).await?;
    let folder = match place {
        Place::Here(_) => home(state)?,
        Place::Room(room) => room.folder(),
    };
    let mut opened = request(
        &peer,
        "session/new",
        json!({"cwd": folder, "mcpServers": []}),
    )
    .await?;
    let session = text(&opened, "sessionId").to_owned();
    let mut options = opened["configOptions"].take();
    let (default, listed) = model_choice(&options).map_or_else(Default::default, |models| {
        let listed: Vec<_> = models
            .values
            .iter()
            .take(MAX_MODELS)
            .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
            .collect();
        (models.current.to_owned(), listed)
    });
    let mut rows = Vec::new();
    for (id, name) in listed {
        // Each model has thinking levels of its own.
        if model_choice(&options).is_some_and(|models| models.current != id)
            && let Ok(Some(new)) = configure(&peer, &session, "model", &id).await
        {
            options = new;
        }
        let known = model_choice(&options).is_some_and(|models| models.current == id);
        let effort = effort_choice(&options).filter(|_| known);
        let levels: Vec<_> = effort
            .iter()
            .flat_map(|effort| effort.values.iter().map(|(level, _)| *level))
            .collect();
        rows.push(json!({"id": id, "name": name, "default": id == default,
            "supported_reasoning_levels": levels,
            "default_reasoning_level": effort.as_ref().map(|effort| effort.current), "images": true}));
    }
    let _ = peer
        .ask(
            "session/close",
            json!({"sessionId": session}),
            Some(Duration::from_secs(5)),
        )
        .await;
    Ok(rows)
}

/// The program's own page on this computer, or Google's with a way back to it.
fn sign_in_page(link: &str) -> Option<String> {
    let page = url::Url::parse(link.trim()).ok()?;
    let local = |url: &url::Url| {
        url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    };
    let known = local(&page) && page.path() == "/onboarding"
        || page.scheme() == "https"
            && page.host_str() == Some("accounts.google.com")
            && page.port().is_none()
            && page.path() == "/o/oauth2/v2/auth"
            && page
                .query_pairs()
                .find(|(name, _)| name == "redirect_uri")
                .and_then(|(_, to)| url::Url::parse(&to).ok())
                .is_some_and(|to| local(&to));
    (known && page.username().is_empty() && page.password().is_none()).then(|| page.into())
}

/// Signs in through the program's own browser flow. A stand-in for the desktop's
/// opener records the page; the program receives and keeps the result.
pub(super) async fn sign_in(
    place: &Place,
    state: &Path,
    folder: &Path,
    link: impl Fn(&str),
) -> Result<()> {
    let unfinished = || {
        failure(
            AGENT,
            "Antigravity could not finish sign-in. Start sign-in again.",
        )
    };
    let Place::Here(program) = place else {
        return Err(unfinished());
    };
    let home = home(state)?;
    let scratch = Opener::new(folder, "xdg-open").ok_or_else(unfinished)?;
    let mut launch = server(program, &home);
    launch
        .removed
        .retain(|name| !matches!(name.as_str(), "DISPLAY" | "WAYLAND_DISPLAY"));
    if ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        // The program only checks that there is one.
        launch.environment.push(("DISPLAY", ":0".into()));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(scratch.folder().to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .map_err(|_| unfinished())?;
    launch
        .environment
        .push(("PATH", path.to_string_lossy().into_owned()));
    let peer = Peer::start(AGENT, &launch, Dialect::Rpc).await?;
    hello(&peer).await?;
    let wait = peer.ask(SIGN_IN, google(), Some(Duration::from_secs(300)));
    tokio::pin!(wait);
    let mut shown = false;
    let answer = loop {
        tokio::select! {
            answer = &mut wait => break answer,
            () = tokio::time::sleep(Duration::from_millis(200)), if !shown => {
                if let Some(page) = scratch.page() {
                    link(&sign_in_page(&page).ok_or_else(unfinished)?);
                    shown = true;
                }
            }
        }
    };
    match answer {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(failure(AGENT, text(&e, "message"))),
        Err(e) if e == error(AGENT, "no-answer") => Err(error(AGENT, "sign-in-timeout")),
        Err(e) => Err(e),
    }
}

pub(super) async fn sign_out(place: &Place, state: &Path) -> Result<()> {
    let peer = match place {
        Place::Here(program) => {
            Peer::start(AGENT, &server(program, &home(state)?), Dialect::Rpc).await?
        }
        Place::Room(room) => {
            Peer::start(AGENT, &room.errand(room::plain("chat")), Dialect::Rpc).await?
        }
    };
    hello(&peer).await?;
    request(&peer, "logout", json!({})).await?;
    match request(&peer, SIGN_IN, google()).await {
        Err(e) if e == error(AGENT, "signed-out") => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(failure(AGENT, "Antigravity did not sign out.")),
    }
}

/// Seconds in a duration such as `1h4m42.5s`, rounded up.
fn seconds(text: &str) -> Option<u64> {
    let mut rest = text;
    let mut total = 0.0;
    loop {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let (amount, after) = rest.split_at(digits);
        let Ok(amount) = amount.parse::<f64>() else {
            break;
        };
        let unit = [
            ("ms", 0.001),
            ("us", 0.0),
            ("µs", 0.0),
            ("ns", 0.0),
            ("h", 3600.0),
            ("m", 60.0),
            ("s", 1.0),
        ];
        let (left, factor) = unit
            .into_iter()
            .find_map(|(name, factor)| Some((after.strip_prefix(name)?, factor)))?;
        total += amount * factor;
        rest = left;
    }
    (total > 0.0).then_some(total.ceil() as u64)
}

/// The value after `key` in a JSON body or a Go map.
fn detail<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let rest = text.split_once(key)?.1;
    let rest = rest.trim_start_matches(['"', ' ', ':']);
    rest.split(|c: char| c.is_whitespace() || "],}\"".contains(c))
        .next()
        .filter(|value| !value.is_empty())
}

/// When the used-up limit starts again.
fn resets(text: &str) -> Option<u64> {
    if let Some(at) = detail(text, "quotaResetTimeStamp")
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
    {
        return u64::try_from(at.timestamp()).ok();
    }
    let wait = ["quotaResetDelay", "retryDelay", "Resets in "]
        .iter()
        .find_map(|key| seconds(detail(text, key)?))?;
    u64::try_from(chrono::Utc::now().timestamp())
        .ok()?
        .checked_add(wait)
}

const NETWORK: &str = "There was a network issue connecting to the server";

/// The parts of `Error 429, Message: …, Status: …` or `STATUS (code 429): …`.
fn reported(text: &str) -> Option<(&str, &str, &str)> {
    let number = |text: &str| text.len() == 3 && text.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = text.strip_prefix("Error ")
        && let Some((code, rest)) = rest.split_once(", Message: ")
        && number(code)
    {
        let (message, status) = rest.split_once(", Status: ").unwrap_or((rest, ""));
        let status = status.split([',', '\n']).next().unwrap_or_default();
        return Some((code, message.trim(), status.trim()));
    }
    let (status, rest) = text.split_once(" (code ")?;
    let (code, message) = rest.split_once("): ")?;
    (number(code)
        && !status.is_empty()
        && status.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
    .then(|| (code, message.lines().next().unwrap_or_default(), status))
}

/// The failure a reply reports as its text. Antigravity ends such a turn normally.
fn problem(text: &str) -> Option<ToolError> {
    let text = text.trim();
    if text.starts_with(NETWORK) {
        return Some(failure(
            AGENT,
            "There was a network issue connecting to Antigravity. Try again.",
        ));
    }
    let (code, message, status) = reported(text)?;
    Some(
        if text.contains("QUOTA_EXHAUSTED") || code == "429" || status == "RESOURCE_EXHAUSTED" {
            limit(AGENT, resets(text))
        } else if text.contains("VALIDATION_REQUIRED") {
            failure(AGENT, "Verify your Google account, then try again.")
        } else if code == "401" || status == "UNAUTHENTICATED" {
            error(AGENT, "signed-out")
        } else {
            failure(AGENT, message)
        },
    )
}

/// Whether a message that starts with `text` can still turn out to be an error.
fn suspicious(text: &str) -> bool {
    let text = text.trim_start();
    let starts = |whole: &str| whole.starts_with(text) || text.starts_with(whole);
    if text.is_empty() || starts(NETWORK) || reported(text).is_some() {
        return true;
    }
    if let Some(rest) = text.strip_prefix("Error ") {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let after = rest.split_at(digits).1;
        return if digits == 3 {
            ", Message: ".starts_with(after) || after.starts_with(", Message: ")
        } else {
            digits < 3 && after.is_empty()
        };
    }
    let status = text
        .bytes()
        .take_while(|b| b.is_ascii_uppercase() || *b == b'_')
        .count();
    let after = text.split_at(status).1;
    "Error ".starts_with(text)
        || status > 3 && (" (code ".starts_with(after) || after.starts_with(" (code "))
}

/// One of the agent's tool calls, from everything reported about it.
#[derive(Default)]
struct Tool {
    fields: Value,
    shown: bool,
    streamed: usize,
}

const COMMAND_KEYS: [&str; 4] = ["CommandLine", "command_line", "commandLine", "command"];
const OUTPUT_COMMAND_KEYS: [&str; 2] = ["commandLine", "command_line"];
const FOLDER_KEYS: [&str; 5] = [
    "Cwd",
    "WorkingDirectory",
    "working_dir",
    "workingDir",
    "cwd",
];
const PATH_KEYS: [&str; 12] = [
    "TargetFile",
    "target_file",
    "AbsolutePath",
    "absolute_path",
    "Path",
    "File",
    "DirectoryPath",
    "SearchPath",
    "SearchDirectory",
    "path",
    "filePath",
    "file_path",
];
const TRUNCATED: &str = "[Command truncated]";

impl Tool {
    fn merge(&mut self, update: &Value) {
        if !self.fields.is_object() {
            self.fields = json!({});
        }
        for (key, value) in update.as_object().into_iter().flatten() {
            // A later, emptier report does not take back what is known.
            let empty = match value {
                Value::Null => true,
                Value::Object(fields) => fields.is_empty(),
                _ => false,
            };
            if !empty {
                self.fields[key] = value.clone();
            }
        }
    }

    fn kind(&self) -> &str {
        match text(&self.fields, "kind") {
            "" if self.command().is_some() => "execute",
            kind => kind,
        }
    }

    fn title(&self) -> &str {
        let title = text(&self.fields, "title").trim();
        let title = title.strip_suffix('?').unwrap_or(title);
        ["Run ", "Running ", "MCP Tool "]
            .iter()
            .find_map(|start| title.strip_prefix(start))
            .unwrap_or(title)
    }

    fn command(&self) -> Option<&str> {
        first(&self.fields["rawInput"], &COMMAND_KEYS)
            .or_else(|| first(&self.fields["rawOutput"], &OUTPUT_COMMAND_KEYS))
    }

    fn done(&self) -> bool {
        matches!(text(&self.fields, "status"), "completed" | "failed")
    }

    /// Whether this calls one of the harness's own tools, which ask by themselves.
    fn is_own(&self) -> bool {
        let input = &self.fields["rawInput"];
        let title = text(&self.fields, "title").trim();
        if title.starts_with("MCP Tool ") {
            return input["ServerName"] == bridge::NAME && input["ToolName"] == self.title();
        }
        first(input, &COMMAND_KEYS).is_none()
            && title.starts_with("Run")
            && self
                .title()
                .strip_prefix("mcp_")
                .and_then(|rest| rest.strip_prefix(bridge::NAME))
                .and_then(|rest| rest.strip_prefix('_'))
                .is_some_and(|tool| {
                    !tool.is_empty() && tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
    }

    /// The parts of a report that say which tool is called.
    fn named_by(update: &Value) -> Value {
        let mut input = serde_json::Map::new();
        for key in ["ServerName", "ToolName"].iter().chain(&COMMAND_KEYS) {
            if let Some(value) = update["rawInput"].get(key) {
                input.insert((*key).to_owned(), value.clone());
            }
        }
        json!({"name": update["name"], "title": update["title"], "rawInput": input})
    }

    /// The call's tool, when it is neither the chat's own nor one of those that cannot
    /// be switched off and do nothing without them.
    fn foreign(&self) -> Option<&str> {
        let name = match text(&self.fields, "name") {
            "" => self.title(),
            name => name,
        };
        let known = matches!(
            name,
            "list_resources" | "read_resource" | "manage_task" | "update_steps"
        );
        let named = name
            .strip_prefix("mcp_")
            .and_then(|rest| rest.strip_prefix(bridge::NAME))
            .is_some_and(|rest| rest.starts_with('_'));
        (!known && !(named && self.is_own())).then_some(name)
    }

    /// The files the call names, or none when a part of it names no file.
    fn paths(&self) -> Option<Vec<&str>> {
        let mut paths = Vec::new();
        for place in self.fields["locations"].as_array().into_iter().flatten() {
            paths.push(place["path"].as_str()?);
        }
        for part in self.fields["content"].as_array().into_iter().flatten() {
            match text(part, "type") {
                "content" | "terminal" => {}
                "diff" if part["changes"].is_null() => paths.push(part["path"].as_str()?),
                "diff" => {
                    paths.extend(part["path"].as_str());
                    for change in part["changes"].as_array()? {
                        paths.push(change["path"].as_str()?);
                        match text(change, "operation") {
                            "move" => paths.push(change["oldPath"].as_str()?),
                            "add" | "delete" | "modify" | "copy" => {}
                            _ => return None,
                        }
                    }
                }
                _ => return None,
            }
        }
        for key in PATH_KEYS {
            match &self.fields["rawInput"][key] {
                Value::Null => {}
                value => paths.push(value.as_str()?),
            }
        }
        paths.sort_unstable();
        paths.dedup();
        (!paths.is_empty() && paths.iter().all(|path| !path.trim().is_empty())).then_some(paths)
    }

    /// How the panel names the call, and what it shows of the arguments.
    fn shown(&self, folder: &Path) -> (String, Value) {
        let input = &self.fields["rawInput"];
        let path = first(input, &PATH_KEYS)
            .or_else(|| self.fields["locations"][0]["path"].as_str())
            .or_else(|| self.fields["content"][0]["path"].as_str());
        let (name, arguments) = match self.kind() {
            "execute" => {
                let place =
                    first(input, &FOLDER_KEYS).map_or_else(|| json!(folder), |at| json!(at));
                ("bash", json!({"command": self.command(), "folder": place}))
            }
            "read" => ("file_read", json!({"path": path})),
            "edit" => {
                let mut diffs = self.fields["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "diff");
                let diff = diffs.next().unwrap_or(&Value::Null);
                let more: Vec<_> = diffs.collect();
                let mut arguments =
                    json!({"path": path, "old_text": diff["oldText"], "new_text": diff["newText"]});
                if diff.is_null() {
                    arguments = json!({"path": path, "change": input});
                }
                if !more.is_empty() {
                    arguments["more_changes"] = json!(more);
                }
                ("file_write", arguments)
            }
            "delete" => ("file_delete", json!({"path": path})),
            "move" => ("file_rename", input.clone()),
            "search" => ("search_files", input.clone()),
            "fetch" => ("web_fetch", input.clone()),
            _ => {
                let mut name: String = self
                    .title()
                    .chars()
                    .take(64)
                    .map(|c| {
                        if c.is_alphanumeric() {
                            c.to_ascii_lowercase()
                        } else {
                            '_'
                        }
                    })
                    .collect();
                if name.is_empty() {
                    name.push_str("tool");
                }
                return (name, input.clone());
            }
        };
        (name.to_owned(), arguments)
    }

    fn output(&self) -> String {
        let raw = &self.fields["rawOutput"];
        if let Some(text) = first(raw, &["combinedOutput", "combined_output"]) {
            return text.to_owned();
        }
        let said: Vec<_> = self.fields["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["content"]["text"].as_str())
            .collect();
        if said.is_empty() {
            return raw.as_str().unwrap_or_default().to_owned();
        }
        said.join("\n")
    }

    /// A command that ended with an error is reported as completed.
    fn failed(&self) -> bool {
        let raw = &self.fields["rawOutput"];
        self.fields["status"] == "failed"
            || self.kind() == "execute"
                && raw["exitCode"]
                    .as_i64()
                    .or_else(|| raw["exit_code"].as_i64())
                    .is_some_and(|code| code != 0)
    }

    /// Whether the agent waits for this call after its reply has ended.
    fn outlives(&self) -> bool {
        if self.done() || self.fields["rawInput"]["IsDaemon"] == true {
            return false;
        }
        match self.title() {
            "schedule" => false,
            "start_subagent" | "invoke_subagent" => true,
            _ => self.kind() == "execute",
        }
    }
}

type Reply = (Value, Value);
type Replies = FuturesUnordered<LocalBoxFuture<'static, Reply>>;
type Prompts<'a> = FuturesUnordered<LocalBoxFuture<'a, Result<std::result::Result<Value, Value>>>>;

pub(super) struct Antigravity {
    pub(super) peer: Peer,
    /// What the program said about itself.
    about: Value,
    folder: PathBuf,
    /// Empty until the conversation is open.
    session: String,
    /// The same, for the watch over its messages.
    opened: Rc<RefCell<String>>,
    options: RefCell<Value>,
    running: Cell<bool>,
    /// Permission requests the agent is waiting on.
    open: RefCell<HashMap<String, Value>>,
}

/// What one turn has shown so far.
#[derive(Default)]
struct Progress {
    tools: HashMap<String, Tool>,
    denied: Rc<RefCell<HashSet<String>>>,
    /// The start of a message that could still be an error.
    held: String,
    /// The agent closed a reply since its last tool ended.
    closed: bool,
    /// The agent wrote some of an answer.
    said: bool,
}

/// Whether a helper the agent of `own` started made this call.
fn is_helpers(id: &str, own: &str) -> bool {
    id.split_once(':').is_some_and(|(session, _)| {
        session.len() == 36 && session.bytes().filter(|b| *b == b'-').count() == 4 && session != own
    })
}

fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

impl Antigravity {
    pub(super) async fn start(place: &Place, state: &Path, turn: &Turn<'_>) -> Result<Self> {
        let (peer, about) = match place {
            Place::Here(program) => {
                let mut launch = server(program, &home(state)?);
                launch.folder.clone_from(&turn.folder);
                connect(&launch).await?
            }
            Place::Room(_) => open(place, state).await?,
        };
        Ok(Self {
            peer,
            about,
            folder: turn.folder.clone(),
            session: String::new(),
            opened: Rc::default(),
            options: RefCell::default(),
            running: Cell::new(false),
            open: RefCell::default(),
        })
    }

    /// Finds a tool that is not the chat's own in what Antigravity reports.
    pub(super) fn watch(&self) -> impl FnMut(&Value) -> Option<String> + 'static {
        let opened = Rc::clone(&self.opened);
        let mut tools = HashMap::<String, Tool>::new();
        move |message| {
            let params = &message["params"];
            let session = opened.borrow();
            if params["sessionId"] != session.as_str() {
                return None;
            }
            let (update, asked) = match text(message, "method") {
                "session/update" => (&params["update"], false),
                "session/request_permission" => (&params["toolCall"], true),
                _ => return None,
            };
            let id = text(update, "toolCallId");
            let calls = matches!(
                text(update, "sessionUpdate"),
                "tool_call" | "tool_call_update"
            );
            if id.is_empty() || !(calls || asked && !id.starts_with("interaction_")) {
                return None;
            }
            if is_helpers(id, &session) {
                return Some("helper_agent".into());
            }
            let tool = tools.entry(id.to_owned()).or_default();
            tool.merge(&Tool::named_by(update));
            tool.foreign().map(str::to_owned)
        }
    }

    pub(super) fn fits(&self, turn: &Turn<'_>) -> bool {
        self.folder == turn.folder
            && matches!(&turn.start, Start::Resume(id) if *id == self.session)
    }

    /// Opens the chat's conversation.
    async fn prepare(&mut self, turn: &mut Turn<'_>) -> Result<()> {
        if !self.session.is_empty() {
            return Ok(());
        }
        let mut meta = json!({});
        let extra = &self.about["agentCapabilities"]["_meta"]["antigravity"];
        if extra["systemPrompt"]["append"] == true {
            meta["systemPrompt"] = json!({"append": super::instructions(turn)});
        }
        if turn.server {
            // The lazy form needs a tool that is switched off there.
            meta["forceAllToolsEager"] = json!(true);
        }
        let version = text(&self.about["agentInfo"], "version");
        let mut servers = Vec::new();
        if let Some(server) = &turn.tools {
            let (name, value) = &server.environment;
            servers.push(json!({"name": bridge::NAME, "command": server.command,
                "args": server.arguments, "env": [{"name": name, "value": value}]}));
            if !super::process::outdated(version, [1, 5, 26]) {
                meta["eagerMcpServers"] = json!([bridge::NAME]);
            }
        }
        let mut params =
            json!({"cwd": turn.folder, "mcpServers": servers, "_meta": {"antigravity": meta}});
        let mut opened = if let Start::Resume(id) = &turn.start {
            params["sessionId"] = json!(id);
            let answer = self
                .peer
                .ask("session/resume", params, Some(ANSWER))
                .await?
                .map_err(|e| match refused(&e) {
                    e if e == error(AGENT, "signed-out") => e,
                    _ => error(AGENT, super::LOST),
                })?;
            self.session.clone_from(id);
            answer
        } else {
            let answer = request(&self.peer, "session/new", params).await?;
            text(&answer, "sessionId").clone_into(&mut self.session);
            if self.session.is_empty() {
                return Err(failure(AGENT, "Antigravity did not open a conversation."));
            }
            turn.give_history();
            answer
        };
        self.opened.replace(self.session.clone());
        self.options.replace(opened["configOptions"].take());
        // Any other mode acts before the panel's own rules are asked.
        if !matches!(
            opened["modes"]["currentModeId"].as_str(),
            None | Some("default")
        ) {
            request(
                &self.peer,
                "session/set_mode",
                json!({"sessionId": self.session, "modeId": "default"}),
            )
            .await?;
        }
        Ok(())
    }

    async fn set(&self, id: &str, value: &str) -> Result<()> {
        if let Some(options) = configure(&self.peer, &self.session, id, value).await? {
            self.options.replace(options);
        }
        Ok(())
    }

    /// Selects the turn's model and thinking level.
    async fn choose(&self, turn: &Turn<'_>) -> Result<()> {
        let change = {
            let options = self.options.borrow();
            let models = model_choice(&options);
            let models = models.as_ref();
            if models.is_none_or(|models| models.values.iter().all(|(id, _)| *id != turn.model)) {
                return Err(failure(
                    AGENT,
                    &format!(
                        "Antigravity model '{}' is unavailable for this Google account. Select an available model.",
                        turn.model
                    ),
                ));
            }
            models.is_some_and(|models| models.current != turn.model)
        };
        if change {
            self.set("model", &turn.model).await?;
        }
        let level = turn.effort.as_deref().or_else(|| {
            turn.known
                .as_ref()
                .and_then(|known| known["default_reasoning_level"].as_str())
        });
        let change = {
            let options = self.options.borrow();
            effort_choice(&options)
                .zip(level)
                .and_then(|(effort, level)| {
                    (effort.current != level && effort.values.iter().any(|(id, _)| *id == level))
                        .then(|| (effort.id.to_owned(), level.to_owned()))
                })
        };
        if let Some((id, level)) = change {
            self.set(&id, &level).await?;
        }
        Ok(())
    }

    /// Sends a message; it steers a prompt that is still running.
    fn prompt(
        &self,
        content: Vec<Value>,
    ) -> LocalBoxFuture<'_, Result<std::result::Result<Value, Value>>> {
        Box::pin(self.peer.ask(
            "session/prompt",
            json!({"sessionId": self.session, "prompt": content}),
            None,
        ))
    }

    pub(super) async fn turn(&mut self, turn: &mut Turn<'_>) -> Result<Option<u64>> {
        self.prepare(turn).await?;
        self.choose(turn).await?;
        let mut messages = self.peer.listen()?;
        // Requests from before this turn have nobody left to answer them.
        while let Some(stale) = messages.waiting() {
            self.withdraw(&stale)?;
        }
        let mut content = vec![json!({"type": "text", "text": turn.text})];
        let mut size = 0;
        for (kind, data) in turn
            .images
            .iter()
            .filter_map(|url| url.strip_prefix("data:")?.split_once(";base64,"))
        {
            size += data.len() / 4 * 3;
            if size > MAX_IMAGES {
                return Err(failure(
                    AGENT,
                    "The pictures are too large for one message.",
                ));
            }
            content.push(json!({"type": "image", "data": data, "mimeType": kind}));
        }
        self.running.set(true);
        turn.session.borrow_mut().thread.id = Some(self.session.clone());
        let outcome = self.converse(turn, &mut messages, content).await;
        self.running.set(false);
        outcome
    }

    fn withdraw(&self, message: &Value) -> Result<()> {
        if message["id"].is_null() {
            return Ok(());
        }
        if message["method"] == "session/request_permission" {
            return self.peer.reply(message, &cancelled());
        }
        self.peer.refuse(message, "Not supported by this client.")
    }

    async fn converse(
        &self,
        turn: &mut Turn<'_>,
        messages: &mut Messages<'_>,
        content: Vec<Value>,
    ) -> Result<Option<u64>> {
        let mut progress = Progress::default();
        let mut replies = Replies::new();
        let mut prompts = Prompts::new();
        prompts.push(self.prompt(content));
        let mut flush_at = None;
        let mut tokens = 0;
        let mut heard = Instant::now();
        let mut replied = None;
        let steered = Rc::clone(&turn.session.borrow().steered);
        loop {
            if turn.record.pending() {
                flush_at.get_or_insert_with(|| Instant::now() + FLUSH);
            } else {
                flush_at = None;
            }
            let working = progress.tools.values().any(Tool::outlives);
            if prompts.is_empty() && replies.is_empty() && !working && progress.closed {
                self.end(turn, &mut progress)?;
                // A message sent as the turn ended has not gone out yet.
                if !turn.session.borrow().queued_steers().is_empty() {
                    self.steer(turn, &mut progress, &prompts)?;
                    replied = None;
                    continue;
                }
                self.rest(&progress);
                return Ok((tokens > 0).then_some(tokens));
            }
            let deadline = match replied {
                Some(at) if working => Some(at + COMMAND),
                Some(_) => Some(heard + COMMENT),
                None if progress.tools.values().any(|tool| !tool.done()) => None,
                None => Some(heard + SILENCE),
            }
            .filter(|_| replies.is_empty());
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                    turn.record.flush();
                    flush_at = None;
                    turn.record.settle().await;
                }
                Some((request, reply)) = replies.next(), if !replies.is_empty() => {
                    self.open.borrow_mut().remove(&request["id"].to_string());
                    self.peer.reply(&request, &reply)?;
                    heard = Instant::now();
                }
                () = steered.notified() => {
                    self.steer(turn, &mut progress, &prompts)?;
                    replied = None;
                    heard = Instant::now();
                }
                message = messages.next() => {
                    let message = message.ok_or_else(|| self.peer.stopped())?;
                    heard = Instant::now();
                    match text(&message, "method") {
                        "session/update" => self.told(turn, &mut progress, &message["params"]),
                        "session/request_permission" => {
                            self.asked(turn, &mut progress, message, &mut replies)?;
                        }
                        _ => self.withdraw(&message)?,
                    }
                    turn.record.settle().await;
                }
                // Every update sent before the answer has been read by now.
                Some(answer) = prompts.next(), if !prompts.is_empty() => {
                    let answer = answer?.map_err(|e| refused(&e))?;
                    heard = Instant::now();
                    tokens += answer["usage"]["outputTokens"].as_u64().unwrap_or(0);
                    if answer["stopReason"] == "refusal" {
                        self.end(turn, &mut progress)?;
                        // Without a word of its own, a refusal means a used-up limit.
                        return Err(if progress.said {
                            failure(AGENT, "Antigravity declined to answer this message.")
                        } else {
                            limit(AGENT, None)
                        });
                    }
                    if prompts.is_empty() {
                        self.end(turn, &mut progress)?;
                        replied = Some(Instant::now());
                        // A command the agent waits for brings another reply.
                        progress.closed = !progress.tools.values().any(Tool::outlives);
                    }
                }
                () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    if replied.is_none() {
                        return Err(error(AGENT, "no-answer"));
                    }
                    self.end(turn, &mut progress)?;
                    self.rest(&progress);
                    return Ok((tokens > 0).then_some(tokens));
                }
            }
        }
    }

    /// Google's terms cover chats a person drives, so nothing may wake the agent
    /// once its turn has ended.
    fn rest(&self, progress: &Progress) {
        if progress
            .tools
            .values()
            .any(|tool| !tool.done() && (tool.title() == "schedule" || tool.outlives()))
        {
            self.peer.tree().kill();
        }
    }

    /// Ends the current message, which can be a failure instead.
    #[allow(clippy::unused_self, reason = "Reads as the program's own step.")]
    fn end(&self, turn: &mut Turn<'_>, progress: &mut Progress) -> Result<()> {
        if let Some(problem) = problem(&progress.held) {
            progress.held.clear();
            return Err(problem);
        }
        release(turn, progress);
        turn.record.end_message(None);
        Ok(())
    }

    fn steer<'a>(
        &'a self,
        turn: &mut Turn<'_>,
        progress: &mut Progress,
        prompts: &Prompts<'a>,
    ) -> Result<()> {
        release(turn, progress);
        turn.record.end_message(None);
        progress.closed = false;
        for message in turn.session.borrow().queued_steers() {
            prompts.push(self.prompt(vec![json!({"type": "text", "text": message})]));
        }
        while !turn.session.borrow().queued_steers().is_empty() {
            turn.session.borrow_mut().accept_steer();
        }
        Ok(())
    }

    fn told(&self, turn: &mut Turn<'_>, progress: &mut Progress, params: &Value) {
        if params["sessionId"] != self.session.as_str() {
            return;
        }
        let update = &params["update"];
        match text(update, "sessionUpdate") {
            "agent_message_chunk" => {
                let part = text(&update["content"], "text");
                // An error can also follow text the user has already seen.
                if !progress.held.is_empty()
                    || turn.record.message.is_empty() && suspicious(part)
                    || problem(part).is_some()
                {
                    progress.held.push_str(part);
                    if !suspicious(&progress.held) {
                        release(turn, progress);
                    }
                } else {
                    progress.said |= !part.trim().is_empty();
                    turn.record.say(part);
                }
            }
            "agent_thought_chunk" => {
                release(turn, progress);
                turn.record.thought(text(&update["content"], "text"));
            }
            "tool_call" | "tool_call_update" => {
                release(turn, progress);
                self.called(turn, progress, update);
            }
            "usage_update" => progress.closed = true,
            "config_option_update" if update["configOptions"].is_array() => {
                self.options.replace(update["configOptions"].clone());
            }
            _ => {}
        }
    }

    fn called(&self, turn: &mut Turn<'_>, progress: &mut Progress, update: &Value) {
        let id = text(update, "toolCallId");
        if id.is_empty() {
            return;
        }
        progress.closed = false;
        let tool = progress.tools.entry(id.to_owned()).or_default();
        tool.merge(update);
        if is_helpers(id, &self.session) || tool.is_own() || tool.title() == "update_steps" {
            // The harness reports calls to its own tools itself.
            turn.record.end_message(None);
            return;
        }
        let status = text(&tool.fields, "status");
        let ready = !matches!(status, "" | "pending") || tool.fields["rawInput"].is_object();
        if ready && !tool.shown {
            tool.shown = true;
            let (name, arguments) = tool.shown(&turn.folder);
            turn.record.call(id, &name, "", "", arguments);
        }
        if !tool.shown {
            return;
        }
        let output = tool.output();
        if tool.done() {
            if progress.denied.borrow_mut().remove(id) {
                turn.record.returned(id, "failed", runtime::COMMAND_DENIED);
            } else {
                let status = if tool.failed() { "failed" } else { "completed" };
                turn.record.returned(id, status, &output);
            }
        } else if tool.kind() == "execute"
            && let Some(new) = output.get(tool.streamed..)
        {
            // Each report repeats the output so far.
            turn.record.output(id, new);
            tool.streamed = output.len();
        }
    }

    /// Starts answering one of the agent's permission requests.
    fn asked(
        &self,
        turn: &mut Turn<'_>,
        progress: &mut Progress,
        request: Value,
        replies: &mut Replies,
    ) -> Result<()> {
        let params = &request["params"];
        let call = &params["toolCall"];
        let id = text(call, "toolCallId").to_owned();
        let option = |kind: &str| {
            params["options"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|option| option["kind"] == kind)
                .and_then(|option| option["optionId"].as_str())
                .map(|id| json!({"outcome": {"outcome": "selected", "optionId": id}}))
        };
        // A question of the agent's own shares this request, but its choices are not permissions.
        if params["sessionId"] != self.session.as_str() || id.starts_with("interaction_") {
            return self.peer.reply(&request, &cancelled());
        }
        let deny = option("reject_once").unwrap_or_else(cancelled);
        let Some(allow) = option("allow_once") else {
            return self.peer.reply(&request, &deny);
        };
        release(turn, progress);
        self.called(turn, progress, call);
        let Some(tool) = progress.tools.get_mut(&id) else {
            return self.peer.reply(&request, &cancelled());
        };
        // Only the chat's own tools are for a server, under every name the call has.
        let refused = turn.server && (is_helpers(&id, &self.session) || tool.foreign().is_some());
        if tool.is_own() && !refused {
            return self.peer.reply(&request, &allow);
        }
        if turn.server {
            return self.peer.reply(&request, &deny);
        }
        let (name, arguments) = tool.shown(&turn.folder);
        if !tool.shown && !is_helpers(&id, &self.session) {
            tool.shown = true;
            turn.record.call(&id, &name, "", "", arguments.clone());
        }
        let kind = tool.kind();
        let reads = matches!(kind, "read" | "search");
        let mut named = named_paths(&tool.fields["rawInput"]);
        let paths = tool.paths();
        named.extend(paths.iter().flatten());
        if kind == "search" && named.is_empty() {
            named.push(".");
        }
        let mut flagged = None;
        let grant = match kind {
            "execute" => match tool
                .command()
                .filter(|command| !command.contains(TRUNCATED))
            {
                Some(command) => {
                    flagged = crate::command_policy::shell_reason(command);
                    Grant::same(&name, &arguments)
                }
                None => {
                    flagged = Some("Antigravity did not send the whole command.".into());
                    Grant::Once
                }
            },
            "edit" | "delete" | "move" => {
                Grant::edits(&turn.folder, &tool.paths().unwrap_or_default())
            }
            _ => Grant::same(
                &name,
                &json!({"title": tool.title(), "input": tool.fields["rawInput"]}),
            ),
        };
        let place = first(&tool.fields["rawInput"], &FOLDER_KEYS).unwrap_or(".");
        let private = tool.command().is_some_and(|command| {
            super::real(&turn.folder, place)
                .is_none_or(|place| turn.private.reached_by(&place, command))
        }) || kind != "execute"
            && named
                .iter()
                .any(|path| turn.private.holds(&turn.folder, path, kind == "search"));
        if private {
            flagged = Some(PRIVATE.into());
        } else if kind == "read" && named.is_empty() {
            flagged = Some("Antigravity did not say which file it reads.".into());
        }
        let within = reads
            && paths.is_some()
            && named.iter().all(|path| {
                super::real(&turn.folder, path)
                    .zip(turn.folder.canonicalize().ok())
                    .is_some_and(|(path, folder)| path.starts_with(folder))
            });
        let allowed = match turn.mode {
            _ if flagged.is_some() => false,
            _ if kind == "think" && tool.command().is_none() => true,
            _ if within => true,
            ApprovalMode::FullSend => true,
            ApprovalMode::WorkspaceEdits => {
                matches!(kind, "edit" | "delete" | "move")
                    && tool
                        .paths()
                        .is_some_and(|paths| paths.iter().all(|path| inside(&turn.folder, path)))
            }
            ApprovalMode::Ask => false,
        };
        if allowed {
            return self.peer.reply(&request, &allow);
        }
        let question = Permission {
            call: id.clone(),
            tool: name,
            target: arguments["path"]
                .as_str()
                .or_else(|| first(&arguments, &PATH_KEYS))
                .or_else(|| first(&arguments, &["Url", "url", "Query", "query"]))
                .map(str::to_owned),
            arguments,
            grant: if flagged.is_some() {
                Grant::Once
            } else {
                grant
            },
            reason: flagged.or_else(|| reads.then(|| OUTSIDE.into())),
        };
        self.open
            .borrow_mut()
            .insert(request["id"].to_string(), request.clone());
        let session = Shared::clone(turn.session);
        let denied = Rc::clone(&progress.denied);
        turn.record.end_message(None);
        replies.push(Box::pin(async move {
            if permission(&session, question).await == Verdict::Deny {
                denied.borrow_mut().insert(id);
                (request, deny)
            } else {
                (request, allow)
            }
        }));
        Ok(())
    }

    /// Lets a stopped turn write its conversation. The program always ends then,
    /// and the next message continues the conversation in a new one.
    pub(super) async fn interrupt(&mut self) -> bool {
        for request in self.open.take().into_values() {
            let _ = self.peer.reply(&request, &cancelled());
        }
        if !self.running.get() {
            return false;
        }
        let Ok(mut messages) = self.peer.listen() else {
            return false;
        };
        let _ = self
            .peer
            .send(&json!({"jsonrpc": "2.0", "method": "session/cancel",
            "params": {"sessionId": self.session}}));
        let settled = async {
            while self.peer.asking() {
                tokio::select! {
                    message = messages.next() => match message {
                        Some(message) => {
                            let _ = self.withdraw(&message);
                        }
                        None => break,
                    },
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(10), settled).await;
        false
    }
}

/// Shows the text that was held back.
fn release(turn: &mut Turn<'_>, progress: &mut Progress) {
    if !progress.held.is_empty() {
        progress.said = true;
        turn.record.say(&std::mem::take(&mut progress.held));
    }
}
