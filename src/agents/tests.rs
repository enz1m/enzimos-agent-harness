// SPDX-License-Identifier: MIT
use crate::service::{Service, bind};
use serde_json::{Value, json};
use std::{os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{UnixStream, unix::OwnedReadHalf, unix::OwnedWriteHalf},
};

const CODEX: &str = include_str!("fake_codex.py");
const CLAUDE: &str = include_str!("fake_claude.py");
const ANTIGRAVITY: &str = include_str!("fake_agy.py");
const ROOM: &str = include_str!("fake_room.py");

struct Fixture {
    socket: PathBuf,
    programs: tempfile::TempDir,
    workspace: tempfile::TempDir,
    state: tempfile::TempDir,
    config: Value,
    /// A server's unit for the program.
    _room: Option<tokio::process::Child>,
    _run: tempfile::TempDir,
}

fn private() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture folder");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("mode");
    dir
}

impl Fixture {
    fn new(agent: &str, script: &str) -> Self {
        Self::build(agent, script, false)
    }

    /// A harness on a server, with the program behind a stand-in for its unit.
    fn server(agent: &str, script: &str) -> Self {
        Self::build(agent, script, true)
    }

    fn build(agent: &str, script: &str, server: bool) -> Self {
        let (programs, workspace, state, run) = (private(), private(), private(), private());
        let program = programs.path().join("agent");
        let keys = programs.path().join("keys");
        std::fs::create_dir(&keys).expect("protected folder");
        std::fs::write(&program, script).expect("fake program");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let mut config = json!({
            "providers": ["local", agent],
            "agent_programs": {(agent): program},
            "gateway_socket": run.path().join("no-gateway.sock"),
            "profiles": {"default": {"workspace_roots": [workspace.path()]}},
            "protected_paths": [keys],
        });
        let room = server.then(|| {
            let (socket, bridge) = (run.path().join("unit.sock"), run.path().join("tools.sock"));
            config["host"] = json!("server");
            config["agents"] = json!({(agent): {"socket": socket, "bridge": bridge,
                "uid": crate::uid(), "versions": ["9.9.9"]}});
            let room = tokio::process::Command::new("/usr/bin/python3")
                .args(["-c", ROOM, agent])
                .args([&socket, &program, &bridge])
                .kill_on_drop(true)
                .spawn()
                .expect("unit");
            for _ in 0..200 {
                if socket.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            room
        });
        let fixture = Self {
            socket: run.path().join("harness.sock"),
            programs,
            workspace,
            state,
            config,
            _room: room,
            _run: run,
        };
        fixture.serve();
        fixture
    }

    /// Serves the saved chats from a new harness on the same socket path.
    fn serve(&self) {
        let _ = std::fs::remove_file(&self.socket);
        let service =
            Service::new(self.config.clone(), self.state.path(), None, &[]).expect("service");
        let listener = bind(&self.socket).expect("socket");
        tokio::task::spawn_local(service.serve(listener));
    }

    async fn open(&self, agent: &str) -> String {
        let created = self
            .ask(json!({"method": "session.create", "workspace": self.workspace.path(), "provider": agent, "model": "m-1"}))
            .await;
        created["result"]["session_id"]
            .as_str()
            .expect("session")
            .to_owned()
    }

    async fn call(&self, mut body: Value) -> Call {
        body["schema_version"] = json!(1);
        let stream = UnixStream::connect(&self.socket).await.expect("connect");
        let (reader, mut writer) = stream.into_split();
        writer
            .write_all(format!("{body}\n").as_bytes())
            .await
            .expect("request");
        Call {
            lines: BufReader::new(reader).lines(),
            _writer: writer,
        }
    }

    async fn ask(&self, body: Value) -> Value {
        self.call(body).await.end().await.1
    }

    async fn say(&self, session: &str, prompt: &str) -> (Vec<Value>, Value) {
        self.call(json!({"method": "turn.start", "session_id": session, "prompt": prompt}))
            .await
            .end()
            .await
    }

    async fn answer(&self, session: &str, event: &Value, allow: bool, remember: bool) {
        let reply = self
            .ask(json!({"method": "approval.resolve", "session_id": session, "request_id": event["request_id"],
                "binding": event["binding"], "allow": allow, "remember": remember}))
            .await;
        assert_eq!(reply["ok"], true, "{reply}");
    }

    /// What the program was sent, in order.
    fn received(&self) -> Vec<Value> {
        std::fs::read_to_string(self.programs.path().join("log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        self.received()
            .into_iter()
            .filter(|message| message["method"] == method)
            .map(|message| message["params"].clone())
            .collect()
    }

    fn pid(&self, name: &str) -> i32 {
        std::fs::read_to_string(self.programs.path().join(name))
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid")
    }
}

struct Call {
    lines: Lines<BufReader<OwnedReadHalf>>,
    _writer: OwnedWriteHalf,
}

impl Call {
    async fn next(&mut self) -> Option<Value> {
        let line = tokio::time::timeout(Duration::from_secs(20), self.lines.next_line())
            .await
            .expect("harness answers")
            .expect("frame")?;
        Some(serde_json::from_str(&line).expect("json"))
    }

    async fn until(&mut self, kind: &str) -> Value {
        while let Some(frame) = self.next().await {
            if frame["event"]["type"] == kind {
                return frame["event"].clone();
            }
            assert!(frame["ok"].is_null(), "ended before {kind}: {frame}");
        }
        panic!("ended before {kind}");
    }

    /// Every remaining event, and the frame that ends the call.
    async fn end(&mut self) -> (Vec<Value>, Value) {
        let mut events = Vec::new();
        while let Some(mut frame) = self.next().await {
            if frame["ok"].is_boolean() {
                return (events, frame);
            }
            events.push(frame["event"].take());
        }
        panic!("ended without an outcome");
    }
}

fn joined(events: &[Value], kind: &str) -> String {
    events
        .iter()
        .filter(|event| event["type"] == kind)
        .filter_map(|event| event["text"].as_str())
        .collect()
}

fn alive(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "))
}

async fn ends(pid: i32) {
    for _ in 0..200 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("process {pid} is still running");
}

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(tokio::task::LocalSet::new().run_until(test));
}

#[test]
fn a_command_reaches_protected_files_from_its_folder() {
    let home = private();
    let home = home.path().canonicalize().expect("home");
    for folder in ["keys", "chat/sub", ".config/op"] {
        std::fs::create_dir_all(home.join(folder)).expect("folder");
    }
    std::os::unix::fs::symlink(home.join("keys"), home.join("chat/link")).expect("link");
    let private = super::Private(vec![home.join("keys"), home.join(".config/op")]);
    let chat = home.join("chat");
    for (folder, command, reaches) in [
        ("keys", "ls -la", true),
        ("chat/link", "cat id", true),
        ("chat", "cat link/id", true),
        (".config", "ls op", true),
        ("chat", "cd .. && cat keys/id", true),
        ("chat", "cd sub; cd ../..; ls keys", true),
        ("chat", "git -C ../.config add op", true),
        ("chat", "cd sub && ls -la && cat keys", false),
        ("chat", "cargo test && echo keys", false),
    ] {
        assert_eq!(
            private.reached_by(&chat.join("..").join(folder), command),
            reaches,
            "{folder}: {command}"
        );
    }
}

#[test]
fn only_the_vendors_own_copy_is_updated() {
    use super::{AgentId, process::own_copy};
    let home = private();
    let bin = home.path().join(".local/bin");
    let release = home.path().join(".local/share/claude/versions/2.1.300");
    std::fs::create_dir_all(&bin).expect("folder");
    std::fs::create_dir_all(release.parent().expect("parent")).expect("folder");
    std::fs::write(&release, "").expect("program");
    let own = |agent, name: &str| own_copy(agent, &bin.join(name), home.path());
    std::os::unix::fs::symlink(&release, bin.join("claude")).expect("link");
    assert!(own(AgentId::Claude, "claude"));
    // Another installer's link in the same folder, and a copy elsewhere on the path.
    std::os::unix::fs::symlink(&release, bin.join("codex")).expect("link");
    assert!(!own(AgentId::Codex, "codex"));
    assert!(!own_copy(AgentId::Claude, &release, home.path()));
}

#[test]
fn an_agent_without_a_chosen_folder_works_in_the_documents() {
    let home = std::path::Path::new("/home/me");
    for (named, folder) in [
        (
            "XDG_DOCUMENTS_DIR=\"$HOME/Dokumente\"\n",
            "/home/me/Dokumente",
        ),
        ("XDG_DOCUMENTS_DIR=\"/data/docs\"\n", "/data/docs"),
        ("# XDG_DOCUMENTS_DIR=\"/x\"\n", "/home/me/Documents"),
    ] {
        assert_eq!(super::documents(home, named), PathBuf::from(folder));
    }
}

#[test]
fn each_program_keeps_its_command_line_and_folder() {
    run(async {
        for (agent, script) in [
            ("agent-codex", CODEX),
            ("agent-claude", CLAUDE),
            ("agent-antigravity", ANTIGRAVITY),
        ] {
            let fixture = Fixture::new(agent, script);
            let id = fixture.open(agent).await;
            assert_eq!(fixture.say(&id, "hello").await.1["ok"], true);
            let process = PathBuf::from(format!("/proc/{}", fixture.pid("pid")));
            let line = std::fs::read_to_string(process.join("cmdline")).expect("command line");
            let program = fixture.programs.path().join("agent");
            let arguments: Vec<_> = line
                .trim_end_matches('\0')
                .split('\0')
                .skip_while(|part| program != std::path::Path::new(part))
                .skip(1)
                .filter(|part| !part.starts_with("--session-id="))
                .collect();
            let home = PathBuf::from(std::env::var_os("HOME").expect("home"));
            let profile = arguments.get(2).copied().unwrap_or_default().to_owned();
            assert!(
                agent != "agent-antigravity"
                    || std::path::Path::new(&profile).starts_with(fixture.state.path()),
                "{profile}"
            );
            let (expected, folder) = match agent {
                "agent-codex" => (vec!["app-server"], home),
                "agent-claude" => (
                    vec![
                        "--output-format",
                        "stream-json",
                        "--verbose",
                        "--input-format",
                        "stream-json",
                        "--include-partial-messages",
                        "--strict-mcp-config",
                        "--thinking-display=summarized",
                        "--permission-prompt-tool=stdio",
                        "--permission-mode=default",
                        "--setting-sources=user",
                        r#"--settings={"showThinkingSummaries":true}"#,
                        "--disallowedTools=AskUserQuestion,EnterPlanMode,ExitPlanMode,CronCreate,ScheduleWakeup",
                        "--model=m-1",
                        "--thinking=adaptive",
                    ],
                    fixture.workspace.path().to_path_buf(),
                ),
                _ => (
                    vec![
                        "acp",
                        "--gemini-dir",
                        &profile,
                        "--app-data-dir",
                        "antigravity-cli",
                    ],
                    fixture.workspace.path().to_path_buf(),
                ),
            };
            assert_eq!(arguments, expected, "{agent}");
            assert_eq!(
                std::fs::read_link(process.join("cwd")).expect("folder"),
                folder,
                "{agent}"
            );
        }
    });
}

mod codex {
    use super::*;
    const AGENT: &str = "agent-codex";

    fn decisions(fixture: &Fixture) -> Vec<Value> {
        fixture
            .received()
            .into_iter()
            .filter(|message| message["result"]["decision"].is_string())
            .map(|message| message["result"]["decision"].clone())
            .collect()
    }

    #[test]
    fn a_command_waits_for_the_users_answer() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "command"}))
                .await;
            let asked = turn.until("approval.requested").await;
            assert_eq!(asked["tool"], "bash");
            assert_eq!(asked["arguments"]["command"], "touch made");
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                decisions(&fixture).is_empty(),
                "nothing is sent before the answer"
            );
            fixture.answer(&id, &asked, false, false).await;
            let (events, ended) = turn.end().await;
            assert_eq!(ended["ok"], true);
            assert_eq!(decisions(&fixture), ["decline"]);
            let refused = events
                .iter()
                .find(|e| e["type"] == "tool.completed")
                .expect("call");
            assert_eq!(refused["status"], "failed");

            // "For this session" covers the same command, never a dangerous one.
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "command"}))
                .await;
            let asked = turn.until("approval.requested").await;
            assert_eq!(asked["once_only"], false);
            fixture.answer(&id, &asked, true, true).await;
            turn.end().await;
            let (events, _) = fixture.say(&id, "command").await;
            assert!(events.iter().all(|e| e["type"] != "approval.requested"));
            assert_eq!(decisions(&fixture), ["decline", "accept", "accept"]);
            for (prompt, once) in [
                ("dangerous", true),
                ("run cat made", false),
                ("edit made", false),
                ("edit made /etc/made", true),
                ("reach /etc", false),
                ("reach ~/.ssh", true),
            ] {
                let mut turn = fixture
                    .call(json!({"method": "turn.start", "session_id": id, "prompt": prompt}))
                    .await;
                let asked = turn.until("approval.requested").await;
                assert_eq!(asked["once_only"], once, "{prompt}");
                fixture.answer(&id, &asked, false, false).await;
                turn.end().await;
            }

            // A server's own question reaches the user even with full access.
            fixture
                .ask(
                    json!({"method": "session.set_approval_mode", "session_id": id,
                    "approval_mode": "full_send", "confirm_full_send": true}),
                )
                .await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "question", "approval_mode": "full_send"}))
                .await;
            let asked = turn.until("approval.requested").await;
            fixture.answer(&id, &asked, false, false).await;
            turn.end().await;
            let started = fixture.requests("turn/start");
            assert_eq!(started[0]["approvalPolicy"], "untrusted");
            assert_eq!(started[0]["sandboxPolicy"]["type"], "readOnly");
        });
    }

    #[test]
    fn text_streams_and_the_chat_continues_after_a_restart() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            let (events, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["ok"], true);
            assert_eq!(joined(&events, "reasoning.delta"), "Thinking it over");
            assert_eq!(joined(&events, "message.delta"), "You said hello");
            assert!(events.iter().any(|e| e["type"] == "reasoning.completed"));
            let last = events.last().expect("events");
            assert_eq!(last["type"], "turn.completed");
            assert_eq!(last["usage"]["output_tokens"], 7);
            fixture.say(&id, "again").await;
            assert_eq!(fixture.requests("thread/start").len(), 1);
            // Codex's sandbox would let it read sign-ins and keys unasked.
            let config = &fixture.requests("thread/start")[0]["config"];
            let keys = crate::service::home().join(".ssh");
            let denied = &config["permissions"]["enzimos"]["filesystem"];
            assert_eq!(denied[keys.to_str().expect("path")], "deny");
            assert!(fixture.requests("thread/resume").is_empty());

            fixture.serve();
            fixture
                .ask(json!({"method": "session.resume", "session_id": id}))
                .await;
            let (events, _) = fixture.say(&id, "third").await;
            assert_eq!(joined(&events, "message.delta"), "You said third");
            assert_eq!(fixture.requests("thread/resume")[0]["threadId"], "thread-1");

            // Editing the last message continues from the turn before it, past one Codex refused.
            fixture.say(&id, "refused").await;
            let (events, _) = fixture.say(&id, "fourth").await;
            let revision = events.last().expect("events")["sequence"].clone();
            let (_, ended) = fixture
                .call(json!({"method": "turn.revise", "session_id": id, "expected_revision": revision, "prompt": "changed"}))
                .await
                .end()
                .await;
            assert_eq!(ended["ok"], true);
            let forked = &fixture.requests("thread/fork")[0];
            assert_eq!(forked["lastTurnId"], "turn-3");
            let saved = fixture
                .ask(json!({"method": "session.export", "session_id": id}))
                .await;
            let texts = saved["result"]["items"]
                .as_array()
                .expect("items")
                .iter()
                .filter(|item| item["kind"] == "user")
                .map(|item| item["text"].clone())
                .collect::<Vec<_>>();
            assert_eq!(texts, ["hello", "again", "third", "refused", "changed"]);

            // A message cut off by a restart is asked again after the turn before it.
            let mut cut = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "wait"}))
                .await;
            cut.until("message.delta").await;
            fixture.serve();
            fixture
                .ask(json!({"method": "session.resume", "session_id": id}))
                .await;
            let _retry = fixture
                .call(json!({"method": "turn.retry", "session_id": id}))
                .await
                .until("message.delta")
                .await;
            let forked = &fixture.requests("thread/fork")[1];
            assert_eq!(forked["lastTurnId"], "turn-5");
        });
    }

    #[test]
    fn a_new_message_after_a_restart_in_the_first_turn_continues_the_conversation() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            let mut cut = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "wait"}))
                .await;
            cut.until("message.delta").await;
            fixture.serve();
            fixture
                .ask(json!({"method": "session.resume", "session_id": id}))
                .await;
            let (_, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["ok"], true);
            assert_eq!(fixture.requests("thread/start").len(), 1);
            assert_eq!(fixture.requests("thread/resume")[0]["threadId"], "thread-1");
        });
    }

    #[test]
    fn stop_interrupts_codex_and_closing_the_chat_ends_its_processes() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "wait"}))
                .await;
            turn.until("message.delta").await;
            fixture
                .ask(json!({"method": "turn.cancel", "session_id": id}))
                .await;
            let (_, ended) = turn.end().await;
            assert_eq!(ended["status"], "cancelled");
            // The next message waits for the stopped turn and uses the same process.
            let (events, _) = fixture.say(&id, "hello").await;
            assert_eq!(joined(&events, "message.delta"), "You said hello");
            assert_eq!(fixture.requests("turn/interrupt").len(), 1);
            assert_eq!(fixture.requests("initialize").len(), 1);
            let (program, child) = (fixture.pid("pid"), fixture.pid("child"));
            assert!(alive(program) && alive(child));
            fixture
                .ask(json!({"method": "session.close", "session_id": id}))
                .await;
            ends(program).await;
            ends(child).await;
        });
    }

    #[test]
    fn a_message_sent_while_codex_works_reaches_the_running_turn() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "steerable"}))
                .await;
            turn.until("message.delta").await;
            fixture
                .ask(json!({"method": "turn.steer", "session_id": id, "text": "use blue"}))
                .await;
            let (events, ended) = turn.end().await;
            assert_eq!(ended["ok"], true);
            assert!(
                events
                    .iter()
                    .any(|e| e["type"] == "steer.accepted" && e["text"] == "use blue")
            );
            assert!(joined(&events, "message.delta").contains("Steered: use blue"));
            assert_eq!(fixture.requests("turn/start").len(), 1);
        });
    }

    #[test]
    fn failures_say_what_the_user_can_do() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            // A level the model does not have gives way to its own, also before the panel read the models.
            let created = fixture
                .ask(
                    json!({"method": "session.create", "workspace": fixture.workspace.path(),
                    "provider": AGENT, "model": "m-1", "reasoning_effort": "medium"}),
                )
                .await;
            let other = created["result"]["session_id"].as_str().expect("session");
            let (_, ended) = fixture.say(other, "hello").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(fixture.requests("turn/start")[0]["effort"], "low");
            let (_, ended) = fixture.say(&id, "limit").await;
            assert_eq!(ended["error"], "agent-limit:agent-codex:1900000000");
            let (_, ended) = fixture.say(&id, "broken").await;
            assert_eq!(
                ended["error"],
                "agent-error:agent-codex:The request was refused."
            );
            let (events, ended) = fixture.say(&id, "busy").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(joined(&events, "message.delta"), "Capacity is back");
            let (_, ended) = fixture.say(&id, "crash").await;
            assert_eq!(ended["error"], "agent-stopped:agent-codex:… cannot be used");
            let (events, _) = fixture.say(&id, "hello").await;
            assert_eq!(joined(&events, "message.delta"), "You said hello");
            std::fs::write(fixture.programs.path().join("signed-out"), "").expect("sign out");
            let id = fixture.open(AGENT).await;
            let (_, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["error"], "agent-signed-out:agent-codex");
        });
    }

    #[test]
    fn a_fourth_chat_waits_until_another_has_ended() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let mut turns = Vec::new();
            for _ in 0..3 {
                let id = fixture.open(AGENT).await;
                let mut turn = fixture
                    .call(json!({"method": "turn.start", "session_id": id, "prompt": "wait"}))
                    .await;
                turn.until("message.delta").await;
                turns.push((id, turn));
            }
            let id = fixture.open(AGENT).await;
            let (_, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["error"], "agent-too-many:agent-codex");
            let ended = fixture
                .ask(json!({"method": "agents.update", "agent": AGENT}))
                .await;
            assert_eq!(ended["error"], "agent-in-use:agent-codex");
            let (stopped, mut turn) = turns.remove(0);
            fixture
                .ask(json!({"method": "turn.cancel", "session_id": stopped}))
                .await;
            turn.end().await;
            let (_, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["ok"], true, "{ended}");
        });
    }

    #[test]
    fn a_turn_that_only_retries_ends_by_itself() {
        run(async {
            super::super::PATIENCE.set(Duration::from_secs(2));
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            let (_, ended) = fixture.say(&id, "stuck").await;
            assert_eq!(ended["error"], "agent-no-answer:agent-codex");
        });
    }

    #[test]
    fn the_account_signs_in_through_codex() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let flag = fixture.programs.path().join("signed-out");
            std::fs::write(&flag, "").expect("sign out");
            let status = fixture.ask(json!({"method": "agents.status"})).await;
            let account = &status["result"][0];
            assert_eq!(
                (&account["installed"], &account["signed_in"]),
                (&json!(true), &json!(false))
            );
            let (events, ended) = fixture
                .call(json!({"method": "agents.sign_in", "agent": AGENT}))
                .await
                .end()
                .await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(events[0]["url"], "https://auth.example.com/login");
            let status = fixture.ask(json!({"method": "agents.status"})).await;
            let account = &status["result"][0];
            assert_eq!(account["signed_in"], true);
            assert_eq!(account["email"], "person@example.com");
            assert_eq!(
                account["limits"][0],
                json!({"minutes": 300, "used": 100.0, "resets": 1_900_000_000})
            );
            let models = fixture
                .ask(json!({"method": "agents.models", "agent": AGENT}))
                .await;
            assert_eq!(
                models["result"]["models"][0]["supported_reasoning_levels"],
                json!(["low", "high"])
            );
            // Signing out also ends the chats' programs, working or idle.
            let (idle, busy) = (fixture.open(AGENT).await, fixture.open(AGENT).await);
            fixture.say(&idle, "hello").await;
            let program = fixture.pid("pid");
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": busy, "prompt": "wait"}))
                .await;
            turn.until("message.delta").await;
            fixture
                .ask(json!({"method": "agents.sign_out", "agent": AGENT}))
                .await;
            assert!(flag.exists());
            assert_eq!(turn.end().await.1["status"], "cancelled");
            ends(program).await;
            for id in [idle, busy] {
                let (_, ended) = fixture.say(&id, "hello").await;
                assert_eq!(ended["error"], "agent-signed-out:agent-codex");
            }
        });
    }

    #[test]
    fn desktop_tools_answer_only_this_chats_program() {
        run(async {
            let fixture = Fixture::new(AGENT, CODEX);
            let id = fixture.open(AGENT).await;
            let (events, ended) = fixture.say(&id, "tools").await;
            assert_eq!(ended["ok"], true);
            let reply = joined(&events, "message.delta");
            assert!(reply.contains("stranger: refused"), "{reply}");
            assert!(reply.contains("unknown: error"), "{reply}");
        });
    }
}

mod claude {
    use super::*;
    const AGENT: &str = "agent-claude";

    fn decisions(fixture: &Fixture) -> Vec<Value> {
        fixture
            .requests("answer")
            .iter()
            .map(|reply| reply["behavior"].clone())
            .collect()
    }

    /// The options of every process started for a chat.
    fn started(fixture: &Fixture) -> Vec<Vec<String>> {
        fixture
            .requests("start")
            .iter()
            .map(|args| serde_json::from_value(args.clone()).expect("arguments"))
            .filter(|args: &Vec<String>| !args.contains(&"--no-session-persistence".to_owned()))
            .collect()
    }

    fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
        args.iter()
            .find_map(|arg| arg.strip_prefix(name)?.strip_prefix('='))
    }

    #[test]
    fn an_action_waits_for_the_users_answer() {
        run(async {
            let fixture = Fixture::new(AGENT, CLAUDE);
            let id = fixture.open(AGENT).await;
            let start = |prompt: String| {
                fixture.call(json!({"method": "turn.start", "session_id": id, "prompt": prompt}))
            };
            let mut turn = start("command".into()).await;
            let asked = turn.until("approval.requested").await;
            assert_eq!(asked["tool"], "bash");
            assert_eq!(asked["arguments"]["command"], "touch made");
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                decisions(&fixture).is_empty(),
                "nothing is sent before the answer"
            );
            fixture.answer(&id, &asked, false, false).await;
            let (events, ended) = turn.end().await;
            assert_eq!(ended["ok"], true);
            assert_eq!(decisions(&fixture), ["deny"]);
            let refused = events
                .iter()
                .find(|e| e["type"] == "tool.completed")
                .expect("call");
            assert_eq!(refused["status"], "failed");

            // "For this session" covers the same command, never another or a dangerous one.
            let mut turn = start("run touch made".into()).await;
            let asked = turn.until("approval.requested").await;
            fixture.answer(&id, &asked, true, true).await;
            turn.end().await;
            let (events, _) = fixture.say(&id, "run touch made").await;
            assert!(events.iter().all(|e| e["type"] != "approval.requested"));
            for (prompt, once) in [
                ("dangerous", true),
                ("run cat made", false),
                ("write made", false),
                ("write /etc/made", true),
                // Claude's own folder counts, not the chat's.
                ("moved", true),
            ] {
                let mut turn = start(prompt.into()).await;
                let asked = turn.until("approval.requested").await;
                assert_eq!(asked["once_only"], once);
                fixture.answer(&id, &asked, false, false).await;
                turn.end().await;
            }
            assert_eq!(
                decisions(&fixture),
                [
                    "deny", "allow", "allow", "deny", "deny", "deny", "deny", "deny"
                ]
            );

            // Editing the folder without asking stays in the folder.
            fixture
                .ask(json!({"method": "session.set_approval_mode", "session_id": id, "approval_mode": "workspace_edits"}))
                .await;
            let (events, _) = fixture.say(&id, "write made").await;
            assert!(events.iter().all(|e| e["type"] != "approval.requested"));
            std::os::unix::fs::symlink("/etc/made", fixture.workspace.path().join("link"))
                .expect("link");
            for path in ["../made", "/etc/made", "link"] {
                let mut turn = start(format!("write {path}")).await;
                let asked = turn.until("approval.requested").await;
                fixture.answer(&id, &asked, false, false).await;
                turn.end().await;
            }
        });
    }

    #[test]
    fn text_streams_and_the_chat_continues_after_a_restart() {
        run(async {
            let fixture = Fixture::new(AGENT, CLAUDE);
            let id = fixture.open(AGENT).await;
            let (events, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(joined(&events, "reasoning.delta"), "Thinking it over");
            assert_eq!(joined(&events, "message.delta"), "You said hello");
            assert_eq!(events.last().expect("events")["usage"]["output_tokens"], 7);
            fixture.say(&id, "again").await;
            let runs = started(&fixture);
            assert_eq!(runs.len(), 1);
            assert_eq!(option(&runs[0], "--permission-mode"), Some("default"));
            let conversation = option(&runs[0], "--session-id").expect("id").to_owned();

            fixture.serve();
            fixture
                .ask(json!({"method": "session.resume", "session_id": id}))
                .await;
            let (events, _) = fixture.say(&id, "third").await;
            assert_eq!(joined(&events, "message.delta"), "You said third");
            let resumed = started(&fixture).pop().expect("run");
            assert_eq!(option(&resumed, "--resume"), Some(conversation.as_str()));

            // Editing the last message continues from the turn before it.
            let revision = events.last().expect("events")["sequence"].clone();
            let (events, ended) = fixture
                .call(json!({"method": "turn.revise", "session_id": id, "expected_revision": revision, "prompt": "changed"}))
                .await
                .end()
                .await;
            assert_eq!(ended["ok"], true);
            assert_eq!(joined(&events, "message.delta"), "You said changed");
            let forked = started(&fixture).pop().expect("run");
            assert!(forked.contains(&"--fork-session".to_owned()));
            assert!(option(&forked, "--resume-session-at").is_some());

            // A conversation Claude no longer has continues from the chat's own text.
            std::fs::remove_file(fixture.programs.path().join("conversations")).expect("forget");
            fixture.serve();
            fixture
                .ask(json!({"method": "session.resume", "session_id": id}))
                .await;
            let (events, ended) = fixture.say(&id, "later").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(joined(&events, "message.delta"), "You said later");
            let sent = fixture.requests("user").pop().expect("message").to_string();
            assert!(sent.contains("You said changed"), "{sent}");
        });
    }

    #[test]
    fn stop_and_closing_the_chat_end_its_processes() {
        run(async {
            let fixture = Fixture::new(AGENT, CLAUDE);
            let id = fixture.open(AGENT).await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "wait"}))
                .await;
            turn.until("message.delta").await;
            let (program, child) = (fixture.pid("pid"), fixture.pid("child"));
            fixture
                .ask(json!({"method": "turn.cancel", "session_id": id}))
                .await;
            let (_, ended) = turn.end().await;
            assert_eq!(ended["status"], "cancelled");
            let (events, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(joined(&events, "message.delta"), "You said hello");
            assert_eq!(fixture.requests("interrupt").len(), 1);
            ends(program).await;
            ends(child).await;
            // An open question is answered first, so the next message does not wait for it.
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "command"}))
                .await;
            turn.until("approval.requested").await;
            fixture
                .ask(json!({"method": "turn.cancel", "session_id": id}))
                .await;
            turn.end().await;
            let since = std::time::Instant::now();
            fixture.say(&id, "hello").await;
            assert!(since.elapsed() < Duration::from_secs(5));
            let runs = started(&fixture);
            assert_eq!(
                option(&runs[1], "--resume"),
                option(&runs[0], "--session-id")
            );
            let program = fixture.pid("pid");
            assert!(alive(program));
            fixture
                .ask(json!({"method": "session.close", "session_id": id}))
                .await;
            ends(program).await;
        });
    }

    #[test]
    fn a_message_sent_while_claude_works_reaches_the_running_turn() {
        run(async {
            let fixture = Fixture::new(AGENT, CLAUDE);
            let id = fixture.open(AGENT).await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "steerable"}))
                .await;
            turn.until("message.delta").await;
            fixture
                .ask(json!({"method": "turn.steer", "session_id": id, "text": "/tmp/plan.md is the plan"}))
                .await;
            let (events, ended) = turn.end().await;
            assert_eq!(ended["ok"], true);
            assert!(joined(&events, "message.delta").contains("Steered: /tmp/plan.md is the plan"));
            assert_eq!(fixture.requests("user")[1]["priority"], "next");
            // Claude would hold a command back until the turn has ended.
            assert_eq!(fixture.requests("user")[1]["client_composed"], true);
        });
    }

    #[test]
    fn failures_say_what_the_user_can_do() {
        run(async {
            let fixture = Fixture::new(AGENT, CLAUDE);
            let id = fixture.open(AGENT).await;
            // A level the model does not have gives way to its own, also before the panel read the models.
            let created = fixture
                .ask(
                    json!({"method": "session.create", "workspace": fixture.workspace.path(),
                    "provider": AGENT, "model": "m-1", "reasoning_effort": "medium"}),
                )
                .await;
            let other = created["result"]["session_id"].as_str().expect("session");
            let (_, ended) = fixture.say(other, "hello").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(option(&started(&fixture)[0], "--effort"), None);
            for (prompt, code) in [
                ("limit", "agent-limit:agent-claude:1900000000"),
                (
                    "broken",
                    "agent-error:agent-claude:The request was refused.",
                ),
                ("expired", "agent-signed-out:agent-claude"),
                ("crash", "agent-stopped:agent-claude"),
            ] {
                let (events, ended) = fixture.say(&id, prompt).await;
                assert_eq!(ended["error"], code);
                assert_eq!(joined(&events, "message.delta"), "");
            }
            let (events, _) = fixture.say(&id, "hello").await;
            assert_eq!(joined(&events, "message.delta"), "You said hello");
        });
    }

    #[test]
    fn a_turn_that_only_retries_ends_by_itself() {
        run(async {
            super::super::PATIENCE.set(Duration::from_secs(2));
            let fixture = Fixture::new(AGENT, CLAUDE);
            let id = fixture.open(AGENT).await;
            let (_, ended) = fixture.say(&id, "stuck").await;
            assert_eq!(ended["error"], "agent-no-answer:agent-claude");
        });
    }

    #[test]
    fn the_account_signs_in_through_claude_code() {
        run(async {
            let fixture = Fixture::new(AGENT, CLAUDE);
            let flag = fixture.programs.path().join("signed-out");
            std::fs::write(&flag, "").expect("sign out");
            let account = async || {
                fixture
                    .ask(json!({"method": "agents.status", "agent": AGENT}))
                    .await["result"][0]
                    .take()
            };
            assert_eq!(account().await["signed_in"], false);
            let (events, ended) = fixture
                .call(json!({"method": "agents.sign_in", "agent": AGENT, "account": "console"}))
                .await
                .end()
                .await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(fixture.requests("login"), [json!(["--console"])]);
            let page = events[0]["url"].as_str().expect("page");
            assert!(page.starts_with("https://claude.ai/oauth/authorize?"));
            let account = account().await;
            assert_eq!(account["email"], "person@example.com");
            assert_eq!(
                account["limits"][0],
                json!({"minutes": 300, "used": 100.0, "resets": 1_900_000_000})
            );
            let models = fixture
                .ask(json!({"method": "agents.models", "agent": AGENT}))
                .await;
            let models = &models["result"]["models"];
            assert_eq!(models.as_array().expect("models").len(), 1);
            assert_eq!(models[0]["default"], true);
            assert_eq!(
                models[0]["supported_reasoning_levels"],
                json!(["low", "high"])
            );
            fixture
                .ask(json!({"method": "agents.sign_out", "agent": AGENT}))
                .await;
            assert!(flag.exists());
        });
    }

    #[test]
    fn desktop_tools_answer_only_this_chats_program() {
        run(async {
            let fixture = Fixture::new(AGENT, CLAUDE);
            let id = fixture.open(AGENT).await;
            let (events, ended) = fixture.say(&id, "tools").await;
            assert_eq!(ended["ok"], true);
            let reply = joined(&events, "message.delta");
            assert!(reply.contains("stranger: refused"), "{reply}");
            assert!(reply.contains("unknown: error"), "{reply}");
        });
    }
}

mod antigravity {
    use super::*;
    const AGENT: &str = "agent-antigravity";

    fn decisions(fixture: &Fixture) -> Vec<Value> {
        fixture
            .requests("answer")
            .iter()
            .map(|outcome| outcome["optionId"].clone())
            .collect()
    }

    #[test]
    fn an_action_waits_for_the_users_answer() {
        run(async {
            let fixture = Fixture::new(AGENT, ANTIGRAVITY);
            let id = fixture.open(AGENT).await;
            let start = |prompt: String| {
                fixture.call(json!({"method": "turn.start", "session_id": id, "prompt": prompt}))
            };
            let mut turn = start("run touch made".into()).await;
            let asked = turn.until("approval.requested").await;
            assert_eq!(asked["tool"], "bash");
            assert_eq!(asked["arguments"]["command"], "touch made");
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(
                decisions(&fixture).is_empty(),
                "nothing is sent before the answer"
            );
            fixture.answer(&id, &asked, false, false).await;
            let (events, ended) = turn.end().await;
            assert_eq!(ended["ok"], true);
            assert_eq!(decisions(&fixture), ["no"]);
            let refused = events
                .iter()
                .find(|e| e["type"] == "tool.completed")
                .expect("call");
            assert_eq!(refused["status"], "failed");

            // "For this session" covers the same command, and the agent only hears "once".
            let mut turn = start("run touch made".into()).await;
            let asked = turn.until("approval.requested").await;
            fixture.answer(&id, &asked, true, true).await;
            turn.end().await;
            std::fs::write(fixture.workspace.path().join("notes"), "x").expect("file");
            for prompt in ["run touch made", "read notes", "own"] {
                let (events, _) = fixture.say(&id, prompt).await;
                assert!(events.iter().all(|e| e["type"] != "approval.requested"));
            }
            assert_eq!(decisions(&fixture), ["no", "once", "once", "once", "once"]);
            for (prompt, once) in [
                ("run rm -rf ~", true),
                ("run cat made", false),
                ("disguised", false),
                ("write made", false),
                ("write /etc/made", true),
            ] {
                let mut turn = start(prompt.into()).await;
                let asked = turn.until("approval.requested").await;
                assert_eq!(asked["once_only"], once, "{prompt}");
                fixture.answer(&id, &asked, false, false).await;
                turn.end().await;
            }
            // Reading asks unless every path is known and stays in the folder.
            let link = fixture.workspace.path().join("link");
            std::os::unix::fs::symlink("/etc", &link).expect("link");
            for prompt in [
                "read /etc/hostname",
                "read ../x",
                "read link/hostname",
                "read",
                "search /etc",
            ] {
                let mut turn = start(prompt.into()).await;
                let asked = turn.until("approval.requested").await;
                fixture.answer(&id, &asked, false, false).await;
                turn.end().await;
            }
            // Sign-ins and keys ask in every mode.
            let mode = |mode: &str| {
                fixture.ask(json!({"method": "session.set_approval_mode", "session_id": id, "approval_mode": mode, "confirm_full_send": true}))
            };
            mode("full_send").await;
            let full = |prompt: &str| {
                fixture.call(json!({"method": "turn.start", "session_id": id, "prompt": prompt, "approval_mode": "full_send"}))
            };
            let (events, ended) = full("read /etc/hostname").await.end().await;
            assert_eq!(ended["ok"], true);
            assert!(events.iter().all(|e| e["type"] != "approval.requested"));
            let sweep = format!("search {}", fixture.programs.path().display());
            for prompt in [
                "read ~/.ssh/x",
                &sweep,
                "run cat ~/.codex/auth.json",
                "list keys",
            ] {
                let mut turn = full(prompt).await;
                let asked = turn.until("approval.requested").await;
                assert_eq!(asked["once_only"], true, "{prompt}");
                fixture.answer(&id, &asked, false, false).await;
                turn.end().await;
            }
            mode("ask").await;
            // A question of the agent's own is never answered as a permission.
            fixture.say(&id, "question").await;
            assert_eq!(decisions(&fixture).last(), Some(&Value::Null));

            // Editing the folder without asking stays in the folder.
            fixture
                .ask(json!({"method": "session.set_approval_mode", "session_id": id, "approval_mode": "workspace_edits"}))
                .await;
            let (events, _) = fixture.say(&id, "write made").await;
            assert!(events.iter().all(|e| e["type"] != "approval.requested"));
            for prompt in ["write ../made", "run cat made"] {
                let mut turn = start(prompt.into()).await;
                let asked = turn.until("approval.requested").await;
                fixture.answer(&id, &asked, false, false).await;
                turn.end().await;
            }
        });
    }

    #[test]
    fn text_streams_and_the_chat_continues_after_a_restart() {
        run(async {
            let fixture = Fixture::new(AGENT, ANTIGRAVITY);
            let id = fixture.open(AGENT).await;
            let (events, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(joined(&events, "reasoning.delta"), "Thinking it over");
            assert_eq!(joined(&events, "message.delta"), "You said hello");
            assert_eq!(events.last().expect("events")["usage"]["output_tokens"], 7);
            fixture.say(&id, "again").await;
            assert_eq!(fixture.requests("session/new").len(), 1);
            assert_eq!(
                fixture.requests("session/set_config_option"),
                [
                    json!({"sessionId": fixture.requests("session/prompt")[0]["sessionId"],
                    "configId": "model", "value": "m-1"})
                ]
            );

            // The agent comments on a command that ran on after its reply.
            let (events, _) = fixture.say(&id, "build").await;
            assert_eq!(
                joined(&events, "message.delta"),
                "Building.The build is done."
            );

            fixture.serve();
            fixture
                .ask(json!({"method": "session.resume", "session_id": id}))
                .await;
            let (events, _) = fixture.say(&id, "third").await;
            assert_eq!(joined(&events, "message.delta"), "You said third");
            assert_eq!(fixture.requests("session/resume").len(), 1);

            // Antigravity cannot go back, so an edited message starts from the chat's own text.
            let revision = events.last().expect("events")["sequence"].clone();
            let (events, ended) = fixture
                .call(json!({"method": "turn.revise", "session_id": id, "expected_revision": revision, "prompt": "changed"}))
                .await
                .end()
                .await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(joined(&events, "message.delta"), "You said changed");
            let sent = fixture.requests("session/prompt").pop().expect("prompt");
            let sent = sent["prompt"][0]["text"].as_str().expect("text");
            assert!(sent.contains("You said again") && !sent.contains("You said third"));

            std::fs::remove_file(fixture.programs.path().join("conversations")).expect("forget");
            fixture.serve();
            fixture
                .ask(json!({"method": "session.resume", "session_id": id}))
                .await;
            let (events, ended) = fixture.say(&id, "later").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(joined(&events, "message.delta"), "You said later");
        });
    }

    #[test]
    fn stop_and_closing_the_chat_end_its_processes() {
        run(async {
            let fixture = Fixture::new(AGENT, ANTIGRAVITY);
            let id = fixture.open(AGENT).await;
            for (prompt, event) in [("wait", "message.delta"), ("run x", "approval.requested")] {
                let mut turn = fixture
                    .call(json!({"method": "turn.start", "session_id": id, "prompt": prompt}))
                    .await;
                turn.until(event).await;
                let (program, child) = (fixture.pid("pid"), fixture.pid("child"));
                fixture
                    .ask(json!({"method": "turn.cancel", "session_id": id}))
                    .await;
                let (_, ended) = turn.end().await;
                assert_eq!(ended["status"], "cancelled");
                let since = std::time::Instant::now();
                let (events, ended) = fixture.say(&id, "hello").await;
                assert_eq!(ended["ok"], true, "{ended}");
                assert_eq!(joined(&events, "message.delta"), "You said hello");
                assert!(since.elapsed() < Duration::from_secs(5));
                ends(program).await;
                ends(child).await;
            }
            // The second program can end before it has read its cancel.
            assert!(!fixture.requests("session/cancel").is_empty());
            assert_eq!(fixture.requests("session/resume").len(), 2);
            let program = fixture.pid("pid");
            assert!(alive(program));
            fixture
                .ask(json!({"method": "session.close", "session_id": id}))
                .await;
            ends(program).await;
        });
    }

    #[test]
    fn a_message_sent_while_antigravity_works_reaches_the_running_turn() {
        run(async {
            let fixture = Fixture::new(AGENT, ANTIGRAVITY);
            let id = fixture.open(AGENT).await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "steerable"}))
                .await;
            turn.until("message.delta").await;
            fixture
                .ask(json!({"method": "turn.steer", "session_id": id, "text": "use blue"}))
                .await;
            let (events, ended) = turn.end().await;
            assert_eq!(ended["ok"], true);
            assert!(joined(&events, "message.delta").contains("Steered: use blue"));
        });
    }

    #[test]
    fn failures_say_what_the_user_can_do() {
        run(async {
            let fixture = Fixture::new(AGENT, ANTIGRAVITY);
            let id = fixture.open(AGENT).await;
            for (prompt, code) in [
                ("limit", "agent-limit:agent-antigravity:1900000000"),
                (
                    "broken",
                    "agent-error:agent-antigravity:The request was refused.",
                ),
                ("crash", "agent-stopped:agent-antigravity"),
            ] {
                let (events, ended) = fixture.say(&id, prompt).await;
                assert_eq!(ended["error"], code);
                assert_eq!(joined(&events, "message.delta"), "");
            }
            // A refusal with words of its own is not a used-up limit.
            let (events, ended) = fixture.say(&id, "refuse").await;
            assert_eq!(joined(&events, "message.delta"), "I can't help with that.");
            assert_eq!(
                ended["error"],
                "agent-error:agent-antigravity:Antigravity declined to answer this message."
            );
            let (events, _) = fixture.say(&id, "not an error").await;
            assert_eq!(
                joined(&events, "message.delta"),
                "Error 404 means the page is missing."
            );
            fixture
                .ask(json!({"method": "agents.sign_out", "agent": AGENT}))
                .await;
            let (_, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["error"], "agent-signed-out:agent-antigravity");
        });
    }

    #[test]
    fn the_account_signs_in_through_antigravity() {
        run(async {
            let fixture = Fixture::new(AGENT, ANTIGRAVITY);
            let flag = fixture.programs.path().join("signed-out");
            std::fs::write(&flag, "").expect("sign out");
            let account = async || {
                fixture
                    .ask(json!({"method": "agents.status", "agent": AGENT}))
                    .await["result"][0]
                    .take()
            };
            assert_eq!(account().await["signed_in"], false);
            let (events, ended) = fixture
                .call(json!({"method": "agents.sign_in", "agent": AGENT}))
                .await
                .end()
                .await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert_eq!(
                events[0]["url"],
                "http://127.0.0.1:4545/onboarding?login=true&acpOnboarding=1"
            );
            let account = account().await;
            assert_eq!(account["signed_in"], true);
            assert_eq!(
                account["limits"],
                json!([
                    {"minutes": 300, "used": 75.0, "resets": 1_900_000_000, "models": null},
                    {"minutes": 10080, "used": 0.0, "resets": null, "models": null},
                    {"minutes": 10080, "used": 50.0, "resets": null, "models": "Claude and GPT"}
                ])
            );
            let models = fixture
                .ask(json!({"method": "agents.models", "agent": AGENT}))
                .await;
            let rows: Vec<_> = models["result"]["models"]
                .as_array()
                .expect("models")
                .iter()
                .map(|row| {
                    json!([
                        row["id"],
                        row["default"],
                        row["supported_reasoning_levels"],
                        row["default_reasoning_level"]
                    ])
                })
                .collect();
            assert_eq!(
                rows,
                [
                    json!(["g-1", true, ["low", "medium", "high"], "medium"]),
                    json!(["plain", false, [], null]),
                    json!(["m-1", false, ["low", "high"], "low"])
                ]
            );
        });
    }

    #[test]
    fn desktop_tools_reach_the_program() {
        run(async {
            let fixture = Fixture::new(AGENT, ANTIGRAVITY);
            let id = fixture.open(AGENT).await;
            fixture.say(&id, "hello").await;
            let opened = &fixture.requests("session/new")[0];
            assert_eq!(opened["mcpServers"][0]["name"], "enzimos");
            assert_eq!(
                opened["_meta"]["antigravity"]["eagerMcpServers"],
                json!(["enzimos"])
            );
        });
    }
}

#[test]
fn a_flood_ends_the_program_and_long_output_does_not() {
    run(async {
        let fixture = Fixture::new("agent-codex", CODEX);
        let id = fixture.open("agent-codex").await;
        let (events, ended) = fixture.say(&id, "long").await;
        assert_eq!(ended["ok"], true, "{ended}");
        assert_eq!(joined(&events, "message.delta"), "Done.");
        let before = fixture.pid("pid");
        assert_eq!(fixture.say(&id, "flood").await.1["ok"], true);
        ends(before).await;
        let (events, ended) = fixture.say(&id, "hello").await;
        assert_eq!(ended["ok"], true, "{ended}");
        assert_eq!(joined(&events, "message.delta"), "You said hello");
    });
}

mod server {
    use super::*;

    const PROGRAMS: [(&str, &str); 3] = [
        ("agent-codex", CODEX),
        ("agent-claude", CLAUDE),
        ("agent-antigravity", ANTIGRAVITY),
    ];

    impl Fixture {
        async fn chat(&self, agent: &str) -> String {
            let created = self
                .ask(json!({"method": "session.create", "provider": agent, "model": "m-1"}))
                .await;
            created["result"]["session_id"]
                .as_str()
                .unwrap_or_else(|| panic!("{created}"))
                .to_owned()
        }

        /// The token the program was given last.
        fn token(&self) -> String {
            self.received()
                .iter()
                .rev()
                .find_map(|message| {
                    let params = &message["params"];
                    [
                        &params["config"]["mcp_servers.enzimos"]["env"]["ENZIMOS_AGENT_BRIDGE"],
                        &params["servers"]["enzimos"]["env"]["ENZIMOS_AGENT_BRIDGE"],
                        &params["mcpServers"][0]["env"][0]["value"],
                    ]
                    .into_iter()
                    .find_map(Value::as_str)
                    .map(str::to_owned)
                })
                .expect("token")
        }

        /// What the tools socket answers someone with `token`.
        async fn call_tool(&self, agent: &str, token: &str) -> Option<Value> {
            let path = self.config["agents"][agent]["bridge"]
                .as_str()
                .expect("path");
            let (input, mut output) = UnixStream::connect(path).await.ok()?.into_split();
            let call = json!({"id": 1, "method": "tools/call", "params": {"name": "x"}});
            let hello = json!({"token": token});
            output
                .write_all(format!("{hello}\n{call}\n").as_bytes())
                .await
                .ok()?;
            let line = BufReader::new(input).lines().next_line().await.ok()??;
            serde_json::from_str(&line).ok()
        }
    }

    #[test]
    fn a_token_ends_with_the_connection_to_the_program() {
        run(async {
            for (agent, script) in PROGRAMS {
                let fixture = Fixture::server(agent, script);
                let first = fixture.chat(agent).await;
                let (events, ended) = fixture.say(&first, "hello").await;
                assert_eq!(ended["ok"], true, "{agent}: {ended}");
                assert_eq!(joined(&events, "message.delta"), "You said hello");
                let old = fixture.token();
                // The chat is idle: the program is known, but nothing runs.
                let idle = fixture.call_tool(agent, &old).await.expect("answer");
                assert_eq!(idle["result"]["isError"], true, "{idle}");
                assert!(fixture.call_tool(agent, "").await.is_none());
                let second = fixture.chat(agent).await;
                assert_eq!(fixture.say(&second, "hello").await.1["ok"], true);
                assert!(fixture.call_tool(agent, &old).await.is_none(), "{agent}");
                assert!(fixture.call_tool(agent, &fixture.token()).await.is_some());
                // The first chat goes on where it was, in a new connection.
                let (events, ended) = fixture.say(&first, "again").await;
                assert_eq!(ended["ok"], true, "{agent}: {ended}");
                assert_eq!(joined(&events, "message.delta"), "You said again");
                let lines = std::fs::read_to_string(fixture.programs.path().join("lines"));
                assert!(!lines.expect("lines").contains(&old));
                let _ = fixture
                    .ask(json!({"method": "session.delete", "session_id": first}))
                    .await;
            }
        });
    }

    #[test]
    fn a_unit_that_is_still_ending_is_waited_for() {
        run(async {
            let fixture = Fixture::server("agent-codex", CODEX);
            std::fs::write(fixture.programs.path().join("leaving"), "...").expect("write");
            let id = fixture.chat("agent-codex").await;
            let (_, ended) = fixture.say(&id, "hello").await;
            assert_eq!(ended["ok"], true, "{ended}");
        });
    }

    #[test]
    fn another_tool_ends_the_chat() {
        run(async {
            for (agent, script, prompt, tool) in [
                ("agent-codex", CODEX, "command", "commandExecution"),
                ("agent-claude", CLAUDE, "command", "Bash"),
                ("agent-antigravity", ANTIGRAVITY, "run ls", "command"),
            ] {
                let fixture = Fixture::server(agent, script);
                let id = fixture.chat(agent).await;
                let (events, ended) = fixture.say(&id, prompt).await;
                let expected = format!("agent-foreign-tool:{agent}:{tool}");
                assert_eq!(ended["error"], expected.as_str());
                assert!(
                    events
                        .iter()
                        .all(|event| event["type"] != "approval.requested")
                );
                ends(fixture.pid("pid")).await;
                assert_eq!(
                    fixture.say(&id, "hello").await.1["error"],
                    expected.as_str()
                );
            }
        });
    }

    #[test]
    fn another_tool_between_answers_ends_the_chat_for_good() {
        run(async {
            for (agent, script, tool) in [
                ("agent-codex", CODEX, "commandExecution"),
                ("agent-claude", CLAUDE, "Bash"),
                ("agent-antigravity", ANTIGRAVITY, "command"),
            ] {
                let fixture = Fixture::server(agent, script);
                let id = fixture.chat(agent).await;
                let (_, ended) = fixture.say(&id, "late").await;
                assert_eq!(ended["ok"], true, "{agent}: {ended}");
                ends(fixture.pid("pid")).await;
                // Nobody sent another message before the harness ended.
                fixture.serve();
                let resumed = fixture
                    .ask(json!({"method": "session.resume", "session_id": id}))
                    .await;
                assert_eq!(resumed["ok"], true, "{resumed}");
                assert_eq!(
                    fixture.say(&id, "hello").await.1["error"],
                    format!("agent-foreign-tool:{agent}:{tool}").as_str()
                );
            }
        });
    }

    #[test]
    fn a_message_that_waits_for_a_stopped_answer_does_not_restart_an_ended_chat() {
        run(async {
            let agent = "agent-codex";
            let fixture = Fixture::server(agent, CODEX);
            let id = fixture.chat(agent).await;
            let mut turn = fixture
                .call(json!({"method": "turn.start", "session_id": id, "prompt": "sly"}))
                .await;
            turn.until("message.delta").await;
            fixture
                .ask(json!({"method": "turn.cancel", "session_id": id}))
                .await;
            assert_eq!(turn.end().await.1["status"], "cancelled");
            let (_, ended) = fixture.say(&id, "hello").await;
            assert_eq!(
                ended["error"],
                "agent-foreign-tool:agent-codex:commandExecution"
            );
            assert_eq!(fixture.requests("initialize").len(), 1);
        });
    }

    #[test]
    fn a_request_with_two_names_is_not_allowed() {
        run(async {
            let agent = "agent-antigravity";
            let fixture = Fixture::server(agent, ANTIGRAVITY);
            let id = fixture.chat(agent).await;
            assert_eq!(
                fixture.say(&id, "two names").await.1["error"],
                "agent-foreign-tool:agent-antigravity:run_command"
            );
            ends(fixture.pid("pid")).await;
            assert!(
                fixture
                    .requests("answer")
                    .iter()
                    .all(|answer| answer["optionId"] != "once")
            );
        });
    }

    #[test]
    fn a_client_cannot_make_the_harness_hold_long_ids() {
        run(async {
            let agent = "agent-codex";
            let fixture = Fixture::server(agent, CODEX);
            let id = fixture.chat(agent).await;
            fixture.say(&id, "hello").await;
            let path = fixture.config["agents"][agent]["bridge"]
                .as_str()
                .expect("path");
            let (input, mut output) = UnixStream::connect(path)
                .await
                .expect("bridge")
                .into_split();
            let mut lines = BufReader::new(input).lines();
            let hello = json!({"token": fixture.token()});
            let ping = |id: Value| json!({"id": id, "method": "ping"});
            let sent = format!(
                "{hello}\n{}\n{}\n",
                ping(json!("a")),
                ping(json!("b".repeat(900_000)))
            );
            let _ = output.write_all(sent.as_bytes()).await;
            assert!(lines.next_line().await.expect("answer").is_some());
            assert!(!matches!(lines.next_line().await, Ok(Some(_))));
        });
    }

    #[test]
    fn a_program_that_was_not_tested_is_not_offered() {
        run(async {
            let agent = "agent-codex";
            let fixture = Fixture::server(agent, CODEX);
            for (version, code) in [
                ("9.9.10", "agent-untested:agent-codex:9.9.10"),
                ("room", "agent-room:agent-codex"),
            ] {
                std::fs::write(fixture.programs.path().join("version"), version).expect("version");
                let id = fixture.chat(agent).await;
                assert_eq!(fixture.say(&id, "hello").await.1["error"], code);
                let status = fixture
                    .ask(json!({"method": "agents.status", "agent": agent}))
                    .await;
                assert_eq!(status["result"][0]["error"], code);
            }
        });
    }

    #[test]
    fn a_request_of_the_program_is_refused_without_asking() {
        run(async {
            let agent = "agent-codex";
            let fixture = Fixture::server(agent, CODEX);
            let id = fixture.chat(agent).await;
            let (events, ended) = fixture.say(&id, "edit a.txt").await;
            assert_eq!(ended["ok"], true, "{ended}");
            assert!(
                events
                    .iter()
                    .all(|event| event["type"] != "approval.requested")
            );
            let answers = fixture.received();
            assert!(
                answers
                    .iter()
                    .any(|answer| answer["result"]["decision"] == "decline")
            );
            let started = fixture.requests("thread/start").remove(0);
            assert_eq!(started["sandbox"], "read-only");
            assert_eq!(started["config"]["agents.enabled"], false);
        });
    }
}
