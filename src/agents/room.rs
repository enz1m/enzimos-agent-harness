// SPDX-License-Identifier: MIT
//! On a server a vendor program runs in a unit of its own, which holds nothing but
//! the program and its account. The harness connects to that unit's socket, says in
//! one line what it needs, and then speaks to the program as if it had started it.
use super::{
    AgentId, error,
    process::{Runner, Running, Tree},
};
use crate::{Result, ToolError};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::{Semaphore, watch},
};

/// The program's MCP client in its unit. It connects to the bridge socket bound there.
pub(super) const HELPER: &str = "/usr/lib/enzimos-server/agent-start";
const MAX_ANSWER: u64 = 4096;
const ANSWER: Duration = Duration::from_secs(60);
/// Longer than an earlier connection may take to end.
const TURN: Duration = Duration::from_secs(20);
/// How long a unit may still be ending after an earlier harness has left it.
const LEAVING: Duration = Duration::from_secs(6);
const AGAIN: Duration = Duration::from_millis(300);
/// The user a number of another namespace shows as.
const NOBODY: u32 = 65534;

/// Where a vendor program is.
pub(super) enum Place {
    /// On this computer, at this path.
    Here(PathBuf),
    /// In a unit of its own.
    Room(Rc<Room>),
}

impl Place {
    pub(super) fn room(&self) -> Option<&Rc<Room>> {
        match self {
            Self::Here(_) => None,
            Self::Room(room) => Some(room),
        }
    }
}

/// One program's unit, as the root-owned configuration names it.
pub(super) struct Room {
    pub(super) agent: AgentId,
    socket: PathBuf,
    /// Where the unit's program finds the chat's tools.
    pub(super) bridge: PathBuf,
    /// The unit's own user.
    pub(super) uid: u32,
    /// The versions known to keep to the chat's tools.
    versions: Vec<String>,
    /// The unit takes one connection at a time.
    one: Arc<Semaphore>,
    /// Turns true when the last connection was closed.
    closed: RefCell<Option<watch::Receiver<bool>>>,
    version: RefCell<Option<String>>,
    folder: RefCell<PathBuf>,
    /// The account as it was last read, for when a chat holds the connection.
    pub(super) seen: RefCell<Option<Value>>,
    pub(super) door: RefCell<Option<Rc<super::bridge::Door>>>,
}

impl Room {
    /// The units the configuration names. One with a mistake is left out.
    pub(super) fn all(config: &Value) -> HashMap<AgentId, Rc<Self>> {
        AgentId::ALL
            .into_iter()
            .filter_map(|agent| {
                let row = &config["agents"][agent.id()];
                if row.is_null() {
                    return None;
                }
                let room = Self::named(agent, row);
                if room.is_none() {
                    eprintln!("agent harness: invalid configuration of {}", agent.id());
                }
                Some((agent, Rc::new(room?)))
            })
            .collect()
    }

    fn named(agent: AgentId, row: &Value) -> Option<Self> {
        let path = |key: &str| row[key].as_str().filter(|p| p.starts_with('/'));
        let uid = u32::try_from(row["uid"].as_u64()?).ok()?;
        // The tests have no second user.
        let own = !cfg!(test) && uid == crate::uid();
        if uid == 0 || uid == NOBODY || own {
            return None;
        }
        let versions = row["versions"].as_array()?.iter();
        Some(Self {
            agent,
            socket: path("socket")?.into(),
            bridge: path("bridge")?.into(),
            uid,
            versions: versions
                .map(|version| version.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
            one: Arc::new(Semaphore::new(1)),
            closed: RefCell::default(),
            version: RefCell::default(),
            folder: RefCell::default(),
            seen: RefCell::default(),
            door: RefCell::default(),
        })
    }

    /// Whether a connection to the program is open. One that is ending is soon gone.
    pub(super) fn taken(&self) -> bool {
        self.closed
            .borrow()
            .as_ref()
            .is_some_and(|closed| closed.has_changed().is_ok() && !*closed.borrow())
    }

    pub(super) fn version(&self) -> Option<String> {
        self.version.borrow().clone()
    }

    /// The program's working folder in its unit. It means nothing outside.
    pub(super) fn folder(&self) -> PathBuf {
        self.folder.borrow().clone()
    }

    pub(super) fn errand(self: &Rc<Self>, line: Value) -> Errand {
        Errand {
            room: Rc::clone(self),
            line,
        }
    }

    /// Takes in the unit's one answer line.
    fn admit(&self, answer: &Value) -> Result<()> {
        let agent = self.agent;
        if answer["v"] != 1 || answer["ready"] != true {
            return Err(match answer["error"].as_str() {
                Some("not-installed") => error(agent, "not-installed"),
                Some("room") => error(agent, "room"),
                _ => error(agent, "does-not-start"),
            });
        }
        let version = answer["version"]
            .as_str()
            .filter(|version| {
                (1..=32).contains(&version.len())
                    && version
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
            })
            .ok_or_else(|| error(agent, "does-not-start"))?;
        let folder = answer["folder"]
            .as_str()
            .filter(|folder| {
                folder.starts_with('/') && folder.len() <= 256 && !folder.contains(char::is_control)
            })
            .ok_or_else(|| error(agent, "does-not-start"))?;
        self.version.replace(Some(version.to_owned()));
        self.folder.replace(folder.into());
        // Which built-in tools can be switched off changes from version to version.
        if !self.versions.iter().any(|tested| tested == version) {
            return Err(ToolError(format!(
                "agent-untested:{}:{version}",
                agent.id()
            )));
        }
        Ok(())
    }
}

/// One connection's purpose.
pub(super) struct Errand {
    room: Rc<Room>,
    line: Value,
}

impl Runner for Errand {
    async fn start(&self, agent: AgentId) -> Result<Running> {
        let broken = |_| error(agent, "does-not-start");
        let turn = Arc::clone(&self.room.one).acquire_owned();
        let turn = tokio::time::timeout(TURN, turn)
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .ok_or_else(|| error(agent, "in-use"))?;
        let until = tokio::time::Instant::now() + LEAVING;
        let mut turn = Some(turn);
        let (tree, input, output, line) = loop {
            let stream = UnixStream::connect(&self.room.socket)
                .await
                .map_err(broken)?
                .into_std()
                .map_err(broken)?;
            let tree = Tree::connected(
                stream.try_clone().map_err(broken)?,
                turn.take().ok_or_else(|| error(agent, "in-use"))?,
            );
            self.room.closed.replace(Some(tree.closed()));
            let (output, mut input) = UnixStream::from_std(stream).map_err(broken)?.into_split();
            let mut output = BufReader::new(output);
            let mut line = Vec::new();
            let greeting = async {
                input
                    .write_all(format!("{}\n", self.line).as_bytes())
                    .await?;
                (&mut output)
                    .take(MAX_ANSWER)
                    .read_until(b'\n', &mut line)
                    .await
            };
            let read = tokio::time::timeout(ANSWER, greeting)
                .await
                .map_err(|_| error(agent, "does-not-start"))?;
            // systemd drops a connection unanswered while the unit's last one is open.
            if line.is_empty() && tokio::time::Instant::now() < until {
                turn = tree.give_back();
                tokio::time::sleep(AGAIN).await;
                continue;
            }
            read.map_err(broken)?;
            break (tree, input, output, line);
        };
        // A connection that closes without a whole answer has none to give.
        let answer = Some(&line)
            .filter(|line| line.ends_with(b"\n"))
            .and_then(|line| serde_json::from_slice::<Value>(line).ok())
            .ok_or_else(|| error(agent, "does-not-start"))?;
        self.room.admit(&answer)?;
        Ok(Running {
            input: Box::new(input),
            output: Box::new(output),
            // The unit discards the program's error output, which can hold chat text.
            errors: Box::new(tokio::io::empty()),
            tree,
            end: Box::pin(std::future::ready(())),
        })
    }

    async fn output(&self, limit: Duration) -> Result<(Option<i32>, String)> {
        let running = self.start(self.room.agent).await?;
        let mut text = Vec::new();
        let read = running.output.take(1024 * 1024);
        tokio::pin!(read);
        tokio::time::timeout(limit, read.read_to_end(&mut text))
            .await
            .map_err(|_| ToolError("agent program timed out".into()))?
            .map_err(|_| ToolError("agent program unavailable".into()))?;
        Ok((Some(0), String::from_utf8_lossy(&text).into_owned()))
    }
}

/// The first line of a connection that needs nothing but its purpose.
pub(super) fn plain(purpose: &str) -> Value {
    json!({"v": 1, "do": purpose})
}

/// Whether a socket or nothing is at `path`; anything else is not the harness's.
pub(super) fn clear(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    match std::fs::symlink_metadata(path) {
        Ok(found) => found.file_type().is_socket() && std::fs::remove_file(path).is_ok(),
        Err(_) => true,
    }
}
