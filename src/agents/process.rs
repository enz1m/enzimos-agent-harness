// SPDX-License-Identifier: MIT
//! A vendor's own program, run in its own user scope and spoken to in JSON lines.
use super::AgentId;
use crate::{Result, ToolError, fail, runtime};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{OwnedSemaphorePermit, mpsc, oneshot, watch},
};

/// One message from the program. Whole command outputs and patches arrive in one line.
const MAX_LINE: u64 = 16 * 1024 * 1024;
/// How much of a program's last error output is kept.
const TAIL: usize = 4096;
/// Messages held for an idle chat before the program is stopped.
const MAX_WAITING: usize = 20_000;
/// Memory for messages nobody has taken yet, to and from one program. Text that
/// is read as it arrives never comes near it.
const MAX_HELD: usize = 64 * 1024 * 1024;
const SERVICE: &str = "enzimos-agent-harness.service";

/// Where the vendors' installers put their programs.
pub(super) fn user_bin() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/bin"))
}

/// The program on the user's `PATH`, else in the installers' folder.
pub(super) fn find(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain(user_bin())
        .map(|dir| dir.join(name))
        .find(|path| {
            path.is_absolute()
                && std::fs::metadata(path)
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// The control group of a process in the user's own hierarchy.
pub(super) fn cgroup(pid: i32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(|path| path.trim_end_matches(" (deleted)").to_owned())
}

/// The process tree of one vendor program. Dropping it ends every process in it.
#[derive(Default)]
pub(super) struct Tree {
    group: Cell<Option<i32>>,
    unit: Option<String>,
    scope: RefCell<Option<String>>,
    /// A program in a unit of its own, which ends with its connection.
    line: RefCell<Option<(std::os::unix::net::UnixStream, OwnedSemaphorePermit)>>,
    closed: watch::Sender<bool>,
}

/// How long a unit may take to end after its connection was closed.
const CLOSING: Duration = Duration::from_secs(15);
/// Between the end of a unit's connection and room for the next one.
const SETTLING: Duration = Duration::from_millis(300);

impl Tree {
    /// A program reached over `line`. The next connection waits for `turn`.
    pub(super) fn connected(
        line: std::os::unix::net::UnixStream,
        turn: OwnedSemaphorePermit,
    ) -> Self {
        let tree = Self::default();
        tree.line.replace(Some((line, turn)));
        tree
    }

    /// The turn of a connection that no program answered.
    pub(super) fn give_back(&self) -> Option<OwnedSemaphorePermit> {
        self.line.take().map(|(_, turn)| turn)
    }

    /// Turns true when the program was told to end or has ended.
    pub(super) fn closed(&self) -> watch::Receiver<bool> {
        self.closed.subscribe()
    }

    /// The program's scope once systemd has moved it there.
    pub(super) fn scope(&self) -> Option<String> {
        let unit = self.unit.as_deref()?;
        if self.scope.borrow().is_none()
            && let Some(path) = self.group.get().and_then(cgroup)
            && path.ends_with(&format!("/{unit}"))
        {
            self.scope.replace(Some(path));
        }
        self.scope.borrow().clone()
    }

    #[allow(unsafe_code, reason = "Linux syscall ABI (kill).")]
    pub(super) fn kill(&self) {
        self.closed.send_replace(true);
        if let Some((line, turn)) = self.line.take() {
            let _ = line.shutdown(std::net::Shutdown::Write);
            // The unit has ended once it closes its side.
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    if let Ok(mut rest) = tokio::net::UnixStream::from_std(line) {
                        let mut nothing = tokio::io::sink();
                        let ended = tokio::io::copy(&mut rest, &mut nothing);
                        let _ = tokio::time::timeout(CLOSING, ended).await;
                    }
                    tokio::time::sleep(SETTLING).await;
                    drop(turn);
                });
            }
        }
        // Commands the agent left behind can have their own process groups.
        if let Some(scope) = self.scope() {
            let _ = std::fs::write(format!("/sys/fs/cgroup{scope}/cgroup.kill"), "1");
        }
        if let Some(group) = self.group.take() {
            // SAFETY: kill takes plain integers; the group is the one setsid created.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.kill();
    }
}

/// How a vendor program is started and reached.
pub(super) trait Runner {
    /// Starts the program for a conversation.
    async fn start(&self, agent: AgentId) -> Result<Running>;
    /// Runs the program to its end and returns its exit code and output.
    async fn output(&self, limit: Duration) -> Result<(Option<i32>, String)>;
}

/// A started program and its streams.
pub(super) struct Running {
    pub(super) input: Box<dyn AsyncWrite + Unpin>,
    pub(super) output: Box<dyn AsyncRead + Unpin>,
    pub(super) errors: Box<dyn AsyncRead + Unpin>,
    pub(super) tree: Tree,
    /// Holds the program and waits for its end.
    pub(super) end: Pin<Box<dyn Future<Output = ()>>>,
}

/// A vendor program to start on this computer.
pub(super) struct Launch {
    pub(super) program: PathBuf,
    pub(super) arguments: Vec<String>,
    pub(super) environment: Vec<(&'static str, String)>,
    pub(super) removed: Vec<String>,
    pub(super) folder: PathBuf,
}

impl Launch {
    pub(super) fn new(program: impl Into<PathBuf>, arguments: &[&str]) -> Self {
        Self {
            program: program.into(),
            arguments: arguments.iter().map(|&a| a.to_owned()).collect(),
            environment: Vec::new(),
            removed: Vec::new(),
            folder: std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from),
        }
    }

    /// Starts the program outside the harness's own resource limits. It ends with
    /// the harness and gains no privileges.
    #[allow(unsafe_code, reason = "Fork-child setup must run before exec.")]
    fn spawn(
        &self,
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> std::io::Result<(tokio::process::Child, Tree)> {
        let scoped = Path::new("/usr/bin/systemd-run").exists()
            && std::env::var_os("XDG_RUNTIME_DIR")
                .is_some_and(|dir| Path::new(&dir).join("bus").exists());
        let unit = scoped.then(|| format!("enzimos-agent-{}.scope", runtime::token()));
        let mut command = if let Some(unit) = &unit {
            let mut scope = tokio::process::Command::new("/usr/bin/systemd-run");
            scope.args([
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--description=Assistant agent",
                "--expand-environment=no",
                "--property=TimeoutStopSec=5",
            ]);
            scope.arg(format!("--unit={unit}"));
            let own = i32::try_from(std::process::id()).ok().and_then(cgroup);
            if own.is_some_and(|path| path.ends_with(SERVICE)) {
                scope.arg(format!("--property=BindsTo={SERVICE}"));
                scope.arg(format!("--property=After={SERVICE}"));
            }
            scope.arg("--").arg(&self.program);
            scope
        } else {
            tokio::process::Command::new(&self.program)
        };
        command
            .args(&self.arguments)
            .current_dir(&self.folder)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true);
        for name in &self.removed {
            command.env_remove(name);
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(path) = std::env::join_paths(std::env::split_paths(&path).chain(user_bin())) {
            command.env("PATH", path);
        }
        command.envs(self.environment.iter().map(|(k, v)| (k, v)));
        // SAFETY: the closure runs in the forked child before exec and only makes
        // async-signal-safe system calls.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::umask(0o022);
                libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
                libc::setrlimit(
                    libc::RLIMIT_CORE,
                    &libc::rlimit {
                        rlim_cur: 0,
                        rlim_max: 0,
                    },
                );
                Ok(())
            });
        }
        let child = command.spawn()?;
        let tree = Tree {
            group: Cell::new(child.id().and_then(|pid| i32::try_from(pid).ok())),
            unit,
            scope: RefCell::default(),
            line: RefCell::default(),
            closed: watch::Sender::default(),
        };
        Ok((child, tree))
    }
}

impl Runner for Launch {
    async fn start(&self, agent: AgentId) -> Result<Running> {
        let unavailable = || super::error(agent, "stopped");
        let (mut child, tree) = self
            .spawn(Stdio::piped(), Stdio::piped(), Stdio::piped())
            .map_err(|_| super::error(agent, "not-installed"))?;
        Ok(Running {
            input: Box::new(child.stdin.take().ok_or_else(unavailable)?),
            output: Box::new(child.stdout.take().ok_or_else(unavailable)?),
            errors: Box::new(child.stderr.take().ok_or_else(unavailable)?),
            tree,
            end: Box::pin(async move {
                let _ = child.wait().await;
            }),
        })
    }

    async fn output(&self, limit: Duration) -> Result<(Option<i32>, String)> {
        let unavailable = || ToolError("agent program unavailable".into());
        let (mut child, tree) = self
            .spawn(Stdio::null(), Stdio::piped(), Stdio::null())
            .map_err(|_| unavailable())?;
        let mut stdout = child.stdout.take().ok_or_else(unavailable)?;
        let work = async {
            let mut text = Vec::new();
            let mut chunk = vec![0; 16 * 1024];
            while let Ok(n) = stdout.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                // Keep reading so the program never blocks on a full pipe.
                let room = (1024 * 1024_usize).saturating_sub(text.len());
                text.extend_from_slice(&chunk[..n.min(room)]);
            }
            (child.wait().await.ok(), text)
        };
        let (status, text) = tokio::time::timeout(limit, work)
            .await
            .map_err(|_| ToolError("agent program timed out".into()))?;
        drop(tree);
        Ok((
            status.and_then(|status| status.code()),
            String::from_utf8_lossy(&text).into_owned(),
        ))
    }
}

/// How a program frames its answers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    /// JSON-RPC, with or without its version member.
    Rpc,
    /// Claude Code's `control_request` and `control_response` messages.
    Control,
}

/// About how much memory a line of JSON takes once it is parsed. Small values in
/// objects and lists take far more than their text.
pub(super) fn weight(line: &[u8]) -> usize {
    let (mut quoted, mut escaped, mut total) = (false, false, line.len());
    for byte in line {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
        } else {
            total += match byte {
                b'"' => {
                    quoted = true;
                    0
                }
                b'{' => 640,
                b'[' => 128,
                b',' => 64,
                _ => 0,
            };
        }
    }
    total
}

/// Reads past the rest of a line; false when the program has ended.
async fn skip_line(stdout: &mut (impl AsyncBufReadExt + Unpin)) -> bool {
    loop {
        let (used, over) = match stdout.fill_buf().await {
            Ok([]) | Err(_) => return false,
            Ok(bytes) => match bytes.iter().position(|&b| b == b'\n') {
                Some(at) => (at + 1, true),
                None => (bytes.len(), false),
            },
        };
        stdout.consume(used);
        if over {
            return true;
        }
    }
}

/// The last line of a program's error output, without colours or anything that
/// could be a credential.
fn last_words(text: &str) -> String {
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let mut words = Vec::new();
    for word in line.split_whitespace() {
        let plain: String = word.chars().filter(|c| !c.is_control()).collect();
        let secret = plain.len() > 200
            || plain
                .split(|c: char| !(c.is_ascii_alphanumeric() || "-_.+/=".contains(c)))
                .any(|part| {
                    part.len() >= 20
                        && part.bytes().any(|b| b.is_ascii_digit())
                        && !part.starts_with('/')
                })
            || plain.contains('?') && plain.contains("://");
        words.push(if secret { "…".to_owned() } else { plain });
    }
    words.join(" ").chars().take(300).collect()
}

type Answer = std::result::Result<Value, Value>;
type Waiting = Rc<RefCell<HashMap<String, oneshot::Sender<Answer>>>>;
/// Sees each of the program's own messages as it arrives; true ends the program.
type Watch = Box<dyn FnMut(&Value) -> bool>;

/// A running program: requests to it, and everything it sends by itself.
pub(super) struct Peer {
    agent: AgentId,
    dialect: Dialect,
    out: mpsc::UnboundedSender<Vec<u8>>,
    waiting: Waiting,
    incoming: RefCell<Option<mpsc::UnboundedReceiver<(usize, Value)>>>,
    /// The weight of the messages waiting in both directions.
    held: Rc<Cell<usize>>,
    watch: Rc<RefCell<Option<Watch>>>,
    ended: Rc<Cell<bool>>,
    /// The program's own last words, for a failure it does not report otherwise.
    said: Rc<RefCell<Vec<u8>>>,
    next: Cell<u64>,
    tree: Rc<Tree>,
    tasks: Vec<tokio::task::AbortHandle>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.tree.kill();
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn flooded(agent: AgentId) {
    eprintln!(
        "agent harness: {} was stopped: more of its messages were waiting than can be held",
        agent.id()
    );
}

fn answer(dialect: Dialect, message: &Value) -> Option<(String, Answer)> {
    match dialect {
        Dialect::Rpc => {
            let id = message.get("id").filter(|id| !id.is_null())?;
            if message.get("method").is_some() {
                return None;
            }
            let result = match message.get("error") {
                Some(error) if !error.is_null() => Err(error.clone()),
                _ => Ok(message["result"].clone()),
            };
            Some((id.to_string(), result))
        }
        Dialect::Control => {
            let response =
                (message["type"] == "control_response").then_some(&message["response"])?;
            let id = response["request_id"].as_str()?.to_owned();
            Some((
                id,
                if response["subtype"] == "success" {
                    Ok(response["response"].clone())
                } else {
                    Err(json!({"message": response["error"]}))
                },
            ))
        }
    }
}

impl Peer {
    pub(super) async fn start(
        agent: AgentId,
        runner: &impl Runner,
        dialect: Dialect,
    ) -> Result<Self> {
        let Running {
            input: mut stdin,
            output,
            errors: mut stderr,
            tree,
            end,
        } = runner.start(agent).await?;
        let mut stdout = BufReader::new(output);
        let said = Rc::new(RefCell::new(Vec::new()));
        let tail = Rc::clone(&said);
        let mut listener = tokio::task::spawn_local(async move {
            let mut chunk = vec![0; TAIL];
            while let Ok(n @ 1..) = stderr.read(&mut chunk).await {
                let mut tail = tail.borrow_mut();
                tail.extend_from_slice(chunk.get(..n).unwrap_or_default());
                let extra = tail.len().saturating_sub(TAIL);
                tail.drain(..extra);
            }
        });
        let listening = listener.abort_handle();
        let (out, mut lines) = mpsc::unbounded_channel::<Vec<u8>>();
        let (sender, incoming) = mpsc::unbounded_channel();
        let waiting = Waiting::default();
        let tree = Rc::new(tree);
        let ended = Rc::new(Cell::new(false));
        let held = Rc::new(Cell::new(0_usize));
        let watch = Rc::new(RefCell::new(None::<Watch>));
        // A task of its own, so a cancelled request never leaves half a line.
        let sent = Rc::clone(&held);
        let writer = tokio::task::spawn_local(async move {
            while let Some(line) = lines.recv().await {
                if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
                sent.set(sent.get().saturating_sub(line.len()));
            }
        });
        let (answers, scope, over) = (Rc::clone(&waiting), Rc::clone(&tree), Rc::clone(&ended));
        let (load, watching) = (Rc::clone(&held), Rc::clone(&watch));
        let reader = tokio::task::spawn_local(async move {
            let mut line = Vec::new();
            loop {
                line.clear();
                let read = (&mut stdout)
                    .take(MAX_LINE)
                    .read_until(b'\n', &mut line)
                    .await;
                if !matches!(read, Ok(n) if n > 0) {
                    break;
                }
                if !line.ends_with(b"\n") && line.len() as u64 >= MAX_LINE {
                    // One oversized result is left out; the program goes on.
                    if !skip_line(&mut stdout).await {
                        break;
                    }
                    continue;
                }
                let size = weight(&line);
                if load.get().saturating_add(size) > MAX_HELD {
                    flooded(agent);
                    break;
                }
                let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                // Remember the scope while the program is alive to name it.
                let _ = scope.scope();
                if let Some((id, result)) = answer(dialect, &message) {
                    if let Some(sender) = answers.borrow_mut().remove(&id) {
                        let _ = sender.send(result);
                    }
                } else {
                    let ends = watching
                        .borrow_mut()
                        .as_mut()
                        .is_some_and(|watch| watch(&message));
                    if ends || sender.send((size, message)).is_err() {
                        break;
                    }
                    load.set(load.get() + size);
                }
            }
            scope.kill();
            let _ = tokio::time::timeout(Duration::from_millis(500), &mut listener).await;
            // Dropping the senders ends every request and the message stream.
            over.set(true);
            answers.borrow_mut().clear();
            end.await;
        });
        Ok(Self {
            agent,
            dialect,
            out,
            waiting,
            incoming: RefCell::new(Some(incoming)),
            held,
            watch,
            ended,
            said,
            next: Cell::new(0),
            tree,
            tasks: vec![writer.abort_handle(), reader.abort_handle(), listening],
        })
    }

    pub(super) fn tree(&self) -> &Rc<Tree> {
        &self.tree
    }

    /// Lets `watch` see every message from now on, also while nobody listens.
    pub(super) fn watch(&self, watch: impl FnMut(&Value) -> bool + 'static) {
        self.watch.replace(Some(Box::new(watch)));
    }

    /// The failure of a program that ended by itself, with its last words.
    pub(super) fn stopped(&self) -> ToolError {
        let said = last_words(&String::from_utf8_lossy(&self.said.borrow()));
        if said.is_empty() {
            return super::error(self.agent, "stopped");
        }
        ToolError(format!("agent-stopped:{}:{said}", self.agent.id()))
    }

    pub(super) fn send(&self, message: &Value) -> Result<()> {
        let mut raw = message.to_string().into_bytes();
        raw.push(b'\n');
        let held = self.held.get().saturating_add(raw.len());
        if held > MAX_HELD {
            // The program does not read what it is sent.
            flooded(self.agent);
            self.tree.kill();
            return Err(self.stopped());
        }
        self.out.send(raw).map_err(|_| self.stopped())?;
        self.held.set(held);
        Ok(())
    }

    /// Sends a request; the outer error is a stopped program, the inner one its refusal.
    pub(super) async fn ask(
        &self,
        method: &str,
        params: Value,
        limit: Option<Duration>,
    ) -> Result<Answer> {
        let number = self.next.get() + 1;
        self.next.set(number);
        let (id, message) = match self.dialect {
            Dialect::Rpc => (
                number.to_string(),
                json!({"jsonrpc": "2.0", "id": number, "method": method, "params": params}),
            ),
            Dialect::Control => {
                let id = format!("enzimos-{number}");
                let mut request = params;
                request["subtype"] = json!(method);
                let message =
                    json!({"type": "control_request", "request_id": id, "request": request});
                (id, message)
            }
        };
        if self.ended.get() {
            return Err(self.stopped());
        }
        let (sender, receiver) = oneshot::channel();
        self.waiting.borrow_mut().insert(id.clone(), sender);
        self.send(&message)?;
        let stopped = || self.stopped();
        let Some(limit) = limit else {
            return receiver.await.map_err(|_| stopped());
        };
        match tokio::time::timeout(limit, receiver).await {
            Ok(result) => result.map_err(|_| stopped()),
            Err(_) => {
                self.waiting.borrow_mut().remove(&id);
                Err(super::error(self.agent, "no-answer"))
            }
        }
    }

    /// A request whose refusal ends the operation with the program's own message.
    pub(super) async fn request(
        &self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value> {
        self.ask(method, params, Some(limit))
            .await?
            .map_err(|e| super::failure(self.agent, e["message"].as_str().unwrap_or(method)))
    }

    /// The stream of the program's own messages. One turn holds it at a time.
    pub(super) fn listen(&self) -> Result<Messages<'_>> {
        let receiver = self
            .incoming
            .borrow_mut()
            .take()
            .ok_or_else(|| self.stopped())?;
        Ok(Messages {
            peer: self,
            receiver: Some(receiver),
        })
    }

    /// Whether an idle program still runs and has not flooded its message queue.
    pub(super) fn healthy(&self) -> bool {
        !self.ended.get()
            && self
                .incoming
                .borrow()
                .as_ref()
                .is_some_and(|queue| !queue.is_closed() && queue.len() < MAX_WAITING)
    }

    /// Whether the program still owes an answer.
    pub(super) fn asking(&self) -> bool {
        !self.ended.get() && !self.waiting.borrow().is_empty()
    }

    pub(super) fn reply(&self, request: &Value, result: &Value) -> Result<()> {
        self.send(&match self.dialect {
            Dialect::Rpc => json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
            Dialect::Control => json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": request["request_id"], "response": result}}),
        })
    }

    pub(super) fn refuse(&self, request: &Value, message: &str) -> Result<()> {
        self.send(&match self.dialect {
            Dialect::Rpc => json!({"jsonrpc": "2.0", "id": request["id"],
                "error": {"code": -32601, "message": message}}),
            Dialect::Control => json!({"type": "control_response", "response": {
                "subtype": "error", "request_id": request["request_id"], "error": message}}),
        })
    }
}

/// Gives the message stream back to its program when a turn ends.
pub(super) struct Messages<'a> {
    peer: &'a Peer,
    receiver: Option<mpsc::UnboundedReceiver<(usize, Value)>>,
}

impl Messages<'_> {
    pub(super) async fn next(&mut self) -> Option<Value> {
        let message = self.receiver.as_mut()?.recv().await?;
        Some(self.taken(message))
    }

    pub(super) fn waiting(&mut self) -> Option<Value> {
        let message = self.receiver.as_mut()?.try_recv().ok()?;
        Some(self.taken(message))
    }

    fn taken(&self, (size, message): (usize, Value)) -> Value {
        let held = &self.peer.held;
        held.set(held.get().saturating_sub(size));
        message
    }
}

impl Drop for Messages<'_> {
    fn drop(&mut self) {
        *self.peer.incoming.borrow_mut() = self.receiver.take();
    }
}

/// A stand-in for the browser that records the page a program opens.
pub(super) struct Opener {
    folder: PathBuf,
    name: &'static str,
}

impl Opener {
    pub(super) fn new(parent: &Path, name: &'static str) -> Option<Self> {
        use std::{
            io::Write,
            os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        };
        let folder = parent.join(format!("sign-in-{}", runtime::token()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&folder)
            .ok()?;
        let opener = Self { folder, name };
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(opener.program())
            .and_then(|mut file| {
                file.write_all(b"#!/bin/sh\numask 077\nprintf '%s\\n' \"$1\" > \"${0%/*}/part\" && mv \"${0%/*}/part\" \"${0%/*}/page\"\n")
            })
            .ok()?;
        Some(opener)
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(super) fn program(&self) -> PathBuf {
        self.folder.join(self.name)
    }

    pub(super) fn page(&self) -> Option<String> {
        std::fs::read_to_string(self.folder.join("page")).ok()
    }
}

impl Drop for Opener {
    fn drop(&mut self) {
        for name in [self.name, "part", "page"] {
            let _ = std::fs::remove_file(self.folder.join(name));
        }
        let _ = std::fs::remove_dir(&self.folder);
    }
}

/// Whether `program` is the copy the vendor's own installer keeps for this user.
/// Its updater must not touch any other copy.
pub(super) fn own_copy(agent: AgentId, program: &Path, home: &Path) -> bool {
    let link = home.join(".local/bin").join(agent.program());
    let (Ok(real), Ok(home)) = (link.canonicalize(), home.canonicalize()) else {
        return false;
    };
    program == link
        && match agent {
            AgentId::Codex => real.starts_with(home.join(".codex/packages/standalone")),
            AgentId::Claude => real.starts_with(home.join(".local/share/claude/versions")),
            AgentId::Antigravity => real == home.join(".local/bin").join(agent.program()),
        }
}

/// Runs a vendor's own installer or updater for this user.
pub(super) async fn set_up(agent: AgentId, failed: &str, script: &str) -> Result<()> {
    let launch = Launch::new("/bin/sh", &["-c", &format!("{{ {script}; }} 2>&1")]);
    let (code, said) = launch
        .output(Duration::from_secs(15 * 60))
        .await
        .map_err(|_| super::error(agent, failed))?;
    if code != Some(0) {
        return fail(&format!(
            "agent-{failed}:{}:{}",
            agent.id(),
            last_words(&said)
        ));
    }
    Ok(())
}

/// The version the vendor publishes for this computer.
pub(super) async fn latest(agent: AgentId) -> Option<String> {
    let arm = cfg!(target_arch = "aarch64");
    let page = match agent {
        AgentId::Codex => "https://releases.openai.com/codex/channels/latest",
        AgentId::Claude => "https://downloads.claude.ai/claude-code-releases/latest",
        AgentId::Antigravity if arm => {
            "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_arm64.json"
        }
        AgentId::Antigravity => {
            "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json"
        }
    };
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?
        .get(page)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mut text = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        text.extend_from_slice(&chunk);
        if text.len() > 1024 * 1024 {
            return None;
        }
    }
    let text = String::from_utf8(text).ok()?;
    let version = match agent {
        AgentId::Claude => text,
        AgentId::Codex => serde_json::from_str::<Value>(&text).ok()?["tag_name"]
            .as_str()?
            .strip_prefix("rust-v")?
            .to_owned(),
        AgentId::Antigravity => serde_json::from_str::<Value>(&text).ok()?["version"]
            .as_str()?
            .to_owned(),
    };
    let version = version.trim();
    // Only plain releases: no preview is offered as an update.
    (version.split('.').count() == 3 && version.split('.').all(|part| part.parse::<u64>().is_ok()))
        .then(|| version.to_owned())
}

/// The three numbers of a version.
pub(super) fn numbers(version: &str) -> [u64; 3] {
    let mut parts = version.split(|c: char| !c.is_ascii_digit());
    let mut part = || parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    [part(), part(), part()]
}

/// Whether a `--version` answer is older than `oldest`.
pub(super) fn outdated(version: &str, oldest: [u64; 3]) -> bool {
    numbers(version) < oldest
}

/// The installed program's version, from its `--version` output.
pub(super) async fn version(program: &Path) -> Option<String> {
    let (code, text) = Launch::new(program, &["--version"])
        .output(Duration::from_secs(30))
        .await
        .ok()?;
    if code != Some(0) {
        return None;
    }
    text.split(|c: char| !(c.is_ascii_alphanumeric() || ".-+".contains(c)))
        .map(|word| word.trim_start_matches('v'))
        .find(|word| {
            let mut parts = word.split('.');
            parts.clone().count() >= 3
                && parts
                    .by_ref()
                    .take(2)
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_owned)
}
