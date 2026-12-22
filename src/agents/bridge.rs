// SPDX-License-Identifier: MIT
//! The desktop's tools for an agent program, as an MCP server on its standard streams.
//!
//! The program starts `enzimos-agent-harness --mcp-bridge SOCKET`, which only
//! carries lines to this process. Calls run here, where the desktop broker knows
//! the Assistant, and pass the same consent as any other chat's.
use super::process::{Tree, cgroup};
use crate::{
    Result, ToolError,
    mcp::{Mcp, PROTOCOL, listed},
    runtime::{self, Session, Shared},
    screenshot::Access,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::Notify,
};

const MAX_LINE: u64 = 1024 * 1024;
/// The program's name for this server.
pub(super) const NAME: &str = "enzimos";
const TOKEN: &str = "ENZIMOS_AGENT_BRIDGE";

/// How the program starts the server.
#[derive(Clone)]
pub(super) struct Server {
    pub(super) command: String,
    pub(super) arguments: Vec<String>,
    pub(super) environment: (String, String),
}

struct Active {
    mcp: Rc<Mcp>,
    tools: Vec<Value>,
    model: String,
    desktop: Option<String>,
}

struct State {
    session: Weak<RefCell<Session>>,
    active: RefCell<Option<Active>>,
    ended: Notify,
    token: String,
    tree: Weak<Tree>,
}

pub(super) struct Bridge {
    path: PathBuf,
    state: Rc<State>,
    accept: tokio::task::AbortHandle,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.end_turn();
        self.accept.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The chat's tools for a program that has its own files, shell and web tools.
fn tools(session: &Shared, mcp: &Mcp) -> (Vec<Value>, Option<String>) {
    let mut tools = mcp.listing();
    let s = session.borrow();
    let wanted = [
        ("screenshot", s.screenshots != Access::Off),
        ("add_extension", s.extensions.is_some()),
    ];
    let mut own = runtime::tools_schema(s.screenshots, false);
    own.retain(|tool| wanted.contains(&(tool["function"]["name"].as_str().unwrap_or(""), true)));
    let desktop = s
        .desktop
        .as_ref()
        .filter(|control| control.active && !control.commands.is_closed())
        .map(|control| control.generation.clone());
    if desktop.is_some() {
        own.extend(crate::desktop::schemas());
    }
    tools.extend(own.iter().map(|tool| {
        let function = &tool["function"];
        listed(function, function["name"] == "screenshot")
    }));
    for tool in &mut tools {
        // Claude Code hides a server's tools behind a search. The user's own servers
        // can be large, so only the desktop's tools stay in view.
        if !tool["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("mcp_"))
        {
            tool["_meta"] = json!({"anthropic/alwaysLoad": true});
        }
    }
    (tools, desktop)
}

impl Bridge {
    pub(super) fn open(session: &Shared, folder: PathBuf, tree: &Rc<Tree>) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let unavailable = |_| ToolError("desktop tools unavailable".into());
        let path = folder.join(format!("agent-{}.sock", super::cut(&runtime::token(), 12)));
        let listener = UnixListener::bind(&path).map_err(unavailable)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(unavailable)?;
        let state = Rc::new(State {
            session: Rc::downgrade(session),
            active: RefCell::default(),
            ended: Notify::new(),
            token: runtime::token(),
            tree: Rc::downgrade(tree),
        });
        let shared = Rc::clone(&state);
        let accept = tokio::task::spawn_local(async move {
            let mut clients = tokio::task::JoinSet::new();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                // Settled clients are cleared here, and a program needs only a few.
                while clients.try_join_next().is_some() {}
                if clients.len() < 8 && shared.admits(&stream) {
                    clients.spawn_local(serve(Rc::clone(&shared), stream));
                }
            }
        })
        .abort_handle();
        Ok(Self {
            path,
            state,
            accept,
        })
    }

    pub(super) fn server(&self) -> Server {
        Server {
            command: std::env::current_exe()
                .unwrap_or_else(|_| "/usr/bin/enzimos-agent-harness".into())
                .to_string_lossy()
                .into_owned(),
            arguments: vec![
                "--mcp-bridge".into(),
                self.path.to_string_lossy().into_owned(),
            ],
            environment: (TOKEN.into(), self.state.token.clone()),
        }
    }

    /// Whether the program knows the chat's tools as they are now. Not every program
    /// reads the list again while it runs.
    pub(super) fn fits(&self, session: &Shared, mcp: &Mcp) -> bool {
        let active = self.state.active.borrow();
        active
            .as_ref()
            .is_none_or(|active| active.tools == tools(session, mcp).0)
    }

    pub(super) fn begin_turn(&self, session: &Shared, mcp: &Rc<Mcp>, model: &str) {
        let (tools, desktop) = tools(session, mcp);
        self.state.active.replace(Some(Active {
            mcp: Rc::clone(mcp),
            tools,
            model: model.to_owned(),
            desktop,
        }));
    }

    /// Ends running calls; the list stays for a program that asks between turns.
    pub(super) fn end_turn(&self) {
        self.state.ended.notify_waiters();
        if let Some(active) = self.state.active.borrow_mut().as_mut() {
            active.model.clear();
        }
    }
}

impl State {
    /// Only a process of this chat's program may use its tools.
    fn admits(&self, stream: &UnixStream) -> bool {
        let Ok(peer) = stream.peer_cred() else {
            return false;
        };
        let Some(tree) = self.tree.upgrade() else {
            return false;
        };
        peer.uid() == crate::uid()
            && tree.scope().is_none_or(|scope| {
                peer.pid()
                    .and_then(cgroup)
                    .is_some_and(|group| group == scope || group.starts_with(&format!("{scope}/")))
            })
    }

    async fn call(&self, params: &Value) -> Value {
        let refused =
            |text: &str| json!({"content": [{"type": "text", "text": text}], "isError": true});
        let name = params["name"].as_str().unwrap_or_default();
        let active = self
            .active
            .borrow()
            .as_ref()
            .filter(|active| !active.model.is_empty())
            .map(|active| {
                (
                    Rc::clone(&active.mcp),
                    active.model.clone(),
                    active.desktop.clone(),
                    active.tools.iter().any(|tool| tool["name"] == name),
                )
            });
        let (Some((mcp, model, desktop, offered)), Some(session)) =
            (active, self.session.upgrade())
        else {
            return refused("These tools work only while a message is being answered.");
        };
        // The chat's own file and command tools are for the other models.
        if !offered {
            return refused("Unknown tool.");
        }
        let arguments = match &params["arguments"] {
            Value::Null => json!({}),
            other => other.clone(),
        };
        let id = runtime::token();
        let mut image = None;
        let result = tokio::select! {
            biased;
            () = self.ended.notified() => return refused("The user stopped this turn."),
            result = runtime::invoke(
                &session, &id, name, arguments.clone(), Some(&mcp), &mut image, &model,
                (desktop.as_deref(), None),
            ) => result,
        };
        let (status, text) = match &result {
            Ok(Value::String(text)) => ("completed", text.clone()),
            Ok(value) => ("completed", value.to_string()),
            Err(error) => ("failed", runtime::model_error(error).to_owned()),
        };
        runtime::keep_call(
            &mut session.borrow_mut(),
            &id,
            name,
            &arguments,
            status,
            &text,
        );
        let text = super::cut(&text, runtime::RESULT_LIMIT);
        let mut content = vec![json!({"type": "text", "text": text})];
        if let Some(data) = image
            .as_ref()
            .and_then(|message| message["content"][1]["image_url"]["url"].as_str())
            .and_then(|url| url.strip_prefix("data:"))
            && let Some((kind, data)) = data.split_once(";base64,")
        {
            content.push(json!({"type": "image", "mimeType": kind, "data": data}));
        }
        json!({"content": content, "isError": result.is_err()})
    }
}

async fn serve(state: Rc<State>, stream: UnixStream) {
    let (input, mut output) = stream.into_split();
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    // The first line proves the client was started with this chat's settings.
    if read(&mut input, &mut line)
        .await
        .is_none_or(|first| first["token"] != state.token)
    {
        return;
    }
    let (sender, mut replies) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = async {
        while let Some(reply) = replies.recv().await {
            let mut raw = reply.to_string().into_bytes();
            raw.push(b'\n');
            if output.write_all(&raw).await.is_err() {
                return;
            }
        }
    };
    let reader = async {
        let mut calls = tokio::task::JoinSet::new();
        while let Some(message) = read(&mut input, &mut line).await {
            let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() else {
                continue;
            };
            let result = match message["method"].as_str() {
                Some("initialize") => {
                    let version = message["params"]["protocolVersion"]
                        .as_str()
                        .unwrap_or(PROTOCOL);
                    json!({"protocolVersion": version, "capabilities": {"tools": {}},
                        "serverInfo": {"name": NAME, "title": "enzimOS desktop", "version": env!("CARGO_PKG_VERSION")}})
                }
                Some("ping") => json!({}),
                Some("tools/list") => {
                    let tools = state
                        .active
                        .borrow()
                        .as_ref()
                        .map(|active| active.tools.clone());
                    json!({"tools": tools.unwrap_or_default()})
                }
                Some("tools/call") => {
                    let (state, sender) = (Rc::clone(&state), sender.clone());
                    let params = message["params"].clone();
                    calls.spawn_local(async move {
                        let result = state.call(&params).await;
                        let _ = sender.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
                    });
                    while calls.try_join_next().is_some() {}
                    continue;
                }
                _ => {
                    let _ = sender.send(json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32601, "message": "Method not found"}}));
                    continue;
                }
            };
            let _ = sender.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
    };
    tokio::select! {
        () = writer => {}
        () = reader => {}
    }
}

async fn read(
    input: &mut (impl tokio::io::AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
) -> Option<Value> {
    line.clear();
    let n = input.take(MAX_LINE).read_until(b'\n', line).await.ok()?;
    (n > 0 && line.ends_with(b"\n"))
        .then(|| serde_json::from_slice(line).ok())
        .flatten()
}

/// Carries an agent program's MCP messages to the harness and back.
///
/// # Errors
/// Returns an error when the harness no longer serves the chat.
pub async fn relay(path: &Path) -> std::io::Result<()> {
    let stream = UnixStream::connect(path).await?;
    let (mut input, mut output) = stream.into_split();
    let token = std::env::var(TOKEN).unwrap_or_default();
    output
        .write_all(format!("{}\n", json!({"token": token})).as_bytes())
        .await?;
    let (mut stdin, mut stdout) = (tokio::io::stdin(), tokio::io::stdout());
    tokio::select! {
        done = tokio::io::copy(&mut stdin, &mut output) => done.map(|_| ()),
        done = tokio::io::copy(&mut input, &mut stdout) => done.map(|_| ()),
    }
}
