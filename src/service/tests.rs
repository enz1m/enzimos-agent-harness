// SPDX-License-Identifier: MIT
use super::*;
use std::os::unix::fs::PermissionsExt;

fn private() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// A scripted provider: each call pops the next assistant message.
fn scripted(replies: Vec<Value>) -> (Complete, Rc<RefCell<Vec<Value>>>) {
    let replies = Rc::new(RefCell::new(replies));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    let complete: Complete = Rc::new(move |body, _delta| {
        log.borrow_mut().push(body);
        let next = replies.borrow_mut().remove(0);
        Box::pin(async move { Ok(next) })
    });
    (complete, seen)
}

fn call(id: &str, name: &str, arguments: Value) -> Value {
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments.to_string()}})
}

#[test]
fn declined_actions_keep_model_guidance_out_of_chat_history() {
    let messages = [
        json!({"role": "assistant", "tool_calls": [call("a", "calendar_list", json!({}))]}),
        json!({"role": "tool", "tool_call_id": "a",
               "content": json!({"ok": false, "error": runtime::DECLINED_GUIDANCE}).to_string()}),
    ];
    let chat = items(&messages);
    assert_eq!(chat[0]["status"], "cancelled");
    assert_eq!(chat[0]["output"], "");
}

#[test]
fn an_ended_chat_is_on_disk_at_once_even_when_the_chat_cannot_be_saved() {
    let state = private();
    let config =
        json!({"host": "server", "providers": ["agent-codex"], "profiles": {"default": {}}});
    let service = Service::new(config, state.path(), Some(scripted(vec![]).0), &[]).unwrap();
    let created = service
        .create(&json!({"provider": "agent-codex", "model": "m-1"}))
        .unwrap();
    let id = &created["session_id"];
    let session = Rc::clone(&service.sessions.borrow()[id.as_str().unwrap()]);
    let mut checkpoint = Service::saved_body(&session.borrow());
    let long = json!({"role": "user", "content": "x".repeat(2 * MAX_FRAME)});
    session.borrow_mut().messages.push(long);
    session.borrow_mut().end(ToolError("why".into()));
    assert!(service.save(&session.borrow()).is_err());
    assert_eq!(service.stored(id).unwrap()["ended"], "why");
    // A copy made before the end does not take it back.
    service.write_checkpoint(&mut checkpoint, &session).unwrap();
    assert_eq!(service.stored(id).unwrap()["ended"], "why");
}

#[test]
fn a_users_file_does_not_make_a_server() {
    let dir = private();
    let path = dir.path().join("config.json");
    for (text, read) in [(r#"{"host": "server"}"#, uid() == 0), ("{}", true)] {
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(config_file(&path).is_ok(), read, "{text}");
    }
}

#[test]
fn a_provider_chosen_in_settings_works_without_a_restart() {
    let (state, dir) = (private(), private());
    let path = dir.path().join("config.json");
    let config = |providers: Value, default: &str| json!({"providers": providers, "default_provider": default, "profiles": {"default": {}}});
    let write = |config: &Value| {
        std::fs::write(&path, config.to_string()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    };
    let first = config(json!(["local"]), "local");
    write(&first);
    let service = Service::new(first, state.path(), Some(scripted(vec![]).0), &[]).unwrap();
    service.watch_config(&path);
    let refused = service.create(&json!({"provider": "server-1", "model": "m"}));
    assert_eq!(refused.unwrap_err().0, "provider-not-approved");
    write(&config(json!(["local", "server-1"]), "server-1"));
    let created = service.create(&json!({"model": "m"})).unwrap();
    assert_eq!(
        service.stored(&created["session_id"]).unwrap()["provider"],
        "server-1"
    );
}

struct Fixture {
    socket: PathBuf,
    workspace: tempfile::TempDir,
    _dirs: Vec<tempfile::TempDir>,
}

async fn start(profile: Value, replies: Vec<Value>) -> (Fixture, Rc<RefCell<Vec<Value>>>) {
    let (complete, seen) = scripted(replies);
    (start_with(profile, complete).await, seen)
}

async fn start_with(profile: Value, complete: Complete) -> Fixture {
    start_with_models(profile, complete, None).await
}

async fn start_with_models(profile: Value, complete: Complete, gateway: Option<&Path>) -> Fixture {
    let (state, run, workspace) = (private(), private(), tempfile::tempdir().unwrap());
    let mut profile = profile;
    profile["workspace_roots"] = json!([workspace.path()]);
    let approval_default = profile.as_object_mut().unwrap().remove("approval_default");
    let config = json!({"gateway_socket":gateway,"providers": ["local", "online-fixture"], "profiles": {"default": profile},
        "enzui": {"approval_default": approval_default}});
    let service = Service::new(config, state.path(), Some(complete), &[]).unwrap();
    let socket = run.path().join("harness.sock");
    let listener = bind(&socket).unwrap();
    tokio::task::spawn_local(service.serve(listener));
    Fixture {
        socket,
        workspace,
        _dirs: vec![state, run],
    }
}

async fn request(socket: &Path, body: Value) -> Vec<Value> {
    let stream = UnixStream::connect(socket).await.unwrap();
    let (reader, mut writer) = stream.into_split();
    let mut body = body;
    body["schema_version"] = json!(1);
    writer
        .write_all(format!("{body}\n").as_bytes())
        .await
        .unwrap();
    let mut lines = BufReader::new(reader).lines();
    let mut frames = Vec::new();
    while let Some(line) = lines.next_line().await.unwrap() {
        frames.push(serde_json::from_str(&line).unwrap());
    }
    frames
}

async fn session(fixture: &Fixture) -> String {
    session_with_model(fixture, "m").await
}

async fn session_with_model(fixture: &Fixture, model: &str) -> String {
    let created = request(
        &fixture.socket,
        json!({"method": "session.create", "workspace": fixture.workspace.path(), "model": model}),
    )
    .await;
    created[0]["result"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn approval_requested(fixture: &Fixture, id: &str) -> Value {
    loop {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let events = request(
            &fixture.socket,
            json!({"method": "events.list", "session_id": id}),
        )
        .await;
        if let Some(event) = events[0]["result"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["type"] == "approval.requested")
        {
            return event.clone();
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn follow_ups_come_only_from_an_online_model_after_a_finished_answer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (provider, expected) in [
                ("online-fixture", json!([
                    {"kind": "calendar", "text": "Add the deposit"},
                    {"kind": "chat", "text": "Write to Inês"},
                ])),
                ("local", json!([])),
            ] {
                let (fixture, seen) = start(
                    json!({}),
                    vec![
                        runtime::assistant("The deposit is due on Monday.", vec![]),
                        runtime::assistant(
                            "Title: Lisbon weekend\n- Calendar: Add the deposit\n\"Write to Inês\"\nA third line that is dropped",
                            vec![],
                        ),
                    ],
                )
                .await;
                let id = request(
                    &fixture.socket,
                    json!({"method": "session.create", "workspace": fixture.workspace.path(), "provider": provider, "model": "m"}),
                )
                .await[0]["result"]["session_id"]
                    .clone();
                request(
                    &fixture.socket,
                    json!({"method": "turn.start", "session_id": id, "prompt": "What is open?"}),
                )
                .await;
                let revision = request(
                    &fixture.socket,
                    json!({"method": "session.export", "session_id": id}),
                )
                .await[0]["result"]["last_turn_revision"]
                    .clone();
                let stale = request(
                    &fixture.socket,
                    json!({"method": "turn.suggest", "session_id": id, "revision": 0}),
                )
                .await;
                assert_eq!(stale[0]["result"]["prompts"], json!([]));
                let asked = seen.borrow().len();
                let next = request(
                    &fixture.socket,
                    json!({"method": "turn.suggest", "session_id": id, "revision": revision}),
                )
                .await;
                assert_eq!(next[0]["result"]["prompts"], expected);
                assert_eq!(
                    next[0]["result"]["title"].as_str(),
                    (provider != "local").then_some("Lisbon weekend")
                );
                assert_eq!(
                    seen.borrow().len() - asked,
                    usize::from(provider != "local")
                );
                assert!(seen.borrow().last().unwrap()["tools"].is_null() == (provider != "local"));
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn follow_ups_are_not_asked_of_the_chatgpt_plan() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (kind, requests) in [("chatgpt-login", 1), ("openai-compatible", 2)] {
                let directory = private();
                let socket = directory.path().join("gateway.sock");
                let listener = bind(&socket).unwrap();
                tokio::task::spawn_local(async move {
                    loop {
                        let (stream, _) = listener.accept().await.unwrap();
                        let (read, mut write) = stream.into_split();
                        let mut lines = BufReader::new(read).lines();
                        while !lines.next_line().await.unwrap().unwrap().is_empty() {}
                        let data = json!({"providers": [{"id": "online-fixture", "kind": kind}]})
                            .to_string();
                        let head =
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", data.len());
                        write.write_all((head + &data).as_bytes()).await.unwrap();
                    }
                });
                let (complete, seen) = scripted(vec![runtime::assistant("Monday.", vec![]); 2]);
                let fixture = start_with_models(json!({}), complete, Some(&socket)).await;
                let send = |body| request(&fixture.socket, body);
                let created = send(json!({"method": "session.create", "model": "m",
                    "workspace": fixture.workspace.path(), "provider": "online-fixture"}))
                .await;
                let id = &created[0]["result"]["session_id"];
                send(json!({"method": "turn.start", "session_id": id, "prompt": "When?"})).await;
                let saved = send(json!({"method": "session.export", "session_id": id})).await;
                let revision = &saved[0]["result"]["last_turn_revision"];
                let next =
                    send(json!({"method": "turn.suggest", "session_id": id, "revision": revision}))
                        .await;
                assert_eq!(next[0]["ok"], true);
                assert_eq!(seen.borrow().len(), requests, "{kind}");
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cloud_workspace_file_reads_require_once_only_consent() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (tool, allow) in [("file_read", false), ("files_list", true)] {
                let (fixture, seen) = start(
                    json!({}),
                    vec![
                        runtime::assistant(
                            "",
                            vec![
                                call("open", "list_tools", json!({"area":"files"})),
                                call("premature", tool, json!({"path":"notes.txt"})),
                            ],
                        ),
                        runtime::assistant(
                            "",
                            vec![call("read", tool, json!({"path":"notes.txt"}))],
                        ),
                        runtime::assistant("done", vec![]),
                    ],
                )
                .await;
                let file = fixture.workspace.path().join("notes.txt");
                std::fs::write(&file, "fixture text").unwrap();
                let created = request(
                    &fixture.socket,
                    json!({
                        "method": "session.create",
                        "workspace": fixture.workspace.path(),
                        "provider": "online-fixture",
                        "model": "m",
                    }),
                )
                .await;
                let id = created[0]["result"]["session_id"].as_str().unwrap();
                let turn = request(
                    &fixture.socket,
                    json!({
                        "method": "turn.start", "session_id": id, "prompt": "Read notes.txt",
                    }),
                );
                let decide = async {
                    let event = tokio::time::timeout(
                        Duration::from_secs(2),
                        approval_requested(&fixture, id),
                    )
                    .await
                    .expect("file approval");
                    assert_eq!(seen.borrow().len(), 2);
                    assert_eq!(seen.borrow()[0]["tools"].as_array().unwrap().len(), 3);
                    assert!(
                        seen.borrow()[1]["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|t| t["function"]["name"] == tool)
                    );
                    assert!(
                        seen.borrow()[1]["messages"]
                            .to_string()
                            .contains("Nothing ran")
                    );
                    assert_eq!(event["target"], json!(file));
                    assert_eq!(event["once_only"], true);
                    let mut decision = json!({
                        "method": "approval.resolve", "session_id": id,
                        "request_id": event["request_id"], "binding": event["binding"],
                        "allow": true, "remember": true,
                    });
                    assert_eq!(
                        request(&fixture.socket, decision.clone()).await[0]["ok"],
                        false
                    );
                    decision["allow"] = json!(allow);
                    decision["remember"] = json!(false);
                    assert_eq!(request(&fixture.socket, decision).await[0]["ok"], true);
                };
                let (frames, ()) = tokio::join!(turn, decide);
                assert_eq!(
                    frames.last().unwrap(),
                    &json!({"ok": true, "turn_finished": true})
                );
                let seen = seen.borrow();
                assert_eq!(seen.len(), if allow { 3 } else { 2 });
                assert_eq!(
                    seen.iter()
                        .any(|body| body.to_string().contains("fixture text")),
                    allow
                );
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn read_only_tools_run_without_approval_and_turns_complete() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let replies = vec![
                runtime::assistant("", vec![call("c1", "file_read", json!({"path": "a.txt"}))]),
                runtime::assistant("done", vec![]),
                runtime::assistant("", vec![call("read", "file_read", json!({"path":"a.txt"}))]),
                runtime::assistant("The content is content.", vec![]),
            ];
            let (fixture, seen) = start(json!({}), replies).await;
            std::fs::write(fixture.workspace.path().join("a.txt"), "content").unwrap();
            let id = session(&fixture).await;
            let frames = request(
                &fixture.socket,
                json!({"method": "turn.start", "session_id": id, "prompt": "read it"}),
            )
            .await;
            assert_eq!(
                frames.last().unwrap(),
                &json!({"ok": true, "turn_finished": true})
            );
            let types = frames
                .iter()
                .filter_map(|f| f["event"]["type"].as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                types,
                [
                    "turn.started",
                    "message.completed",
                    "tool.started",
                    "tool.completed",
                    "message.completed",
                    "turn.completed"
                ]
            );
            let tool_message = seen.borrow()[1]["messages"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["content"]
                .clone();
            assert!(tool_message.as_str().unwrap().contains("content"));
            let listed = request(&fixture.socket, json!({"method": "session.list"})).await;
            assert_eq!(listed[0]["result"][0]["id"], id);
            assert_eq!(listed[0]["result"][0]["title"], "read it");
            assert_eq!(listed[0]["result"][0]["preview"], "done");
            assert!(listed[0]["result"][0]["updated"].as_u64().unwrap() > 0);
            let exported = request(
                &fixture.socket,
                json!({"method": "session.export", "session_id": id}),
            )
            .await;
            let items = exported[0]["result"]["items"].as_array().unwrap();
            let kinds = items
                .iter()
                .map(|i| i["kind"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(kinds, ["user", "tool", "assistant"]);
            assert_eq!(
                (
                    &items[1]["tool"],
                    &items[1]["status"],
                    &items[1]["arguments"]
                ),
                (
                    &json!("file_read"),
                    &json!("completed"),
                    &json!({"path": "a.txt"})
                )
            );
            assert!(
                items[1]["output"].as_str().unwrap().contains("content"),
                "{items:?}"
            );
            let completed = frames
                .iter()
                .find(|f| f["event"]["type"] == "tool.completed")
                .unwrap();
            assert!(
                completed["event"]["output"]
                    .as_str()
                    .unwrap()
                    .contains("content"),
                "{completed}"
            );
            for method in [
                "session.rename",
                "session.close",
                "session.resume",
                "session.export",
            ] {
                let frames = request(
                    &fixture.socket,
                    json!({"method": method, "session_id": id, "title": "Notes"}),
                )
                .await;
                assert_eq!(frames[0]["ok"], true, "{frames:?}");
                if method == "session.export" {
                    assert_eq!(frames[0]["result"]["title"], "Notes");
                }
            }
            let deleted = request(
                &fixture.socket,
                json!({"method": "session.delete", "session_id": id}),
            )
            .await;
            assert_eq!(deleted[0]["result"]["deleted"], true);
            let reopened = request(
                &fixture.socket,
                json!({"method": "session.resume", "session_id": id}),
            )
            .await;
            assert_eq!(reopened[0]["ok"], false);

            let local = session_with_model(&fixture, "qwen3.5-0.8b").await;
            let frames = request(
                &fixture.socket,
                json!({"method": "turn.start", "session_id": local, "prompt": "Read a.txt. What is inside?"}),
            ).await;
            assert!(frames.iter().any(|f| {
                f["event"]["type"] == "tool.completed" && f["event"]["status"] == "completed"
            }));
            let seen = seen.borrow();
            assert_eq!(seen.len(), 4);
            assert_eq!(seen[2]["tools"], seen[3]["tools"]);
            assert!(seen[2]["messages"][1]["content"].as_str().unwrap().contains("Suggested local actions"));
            let result = seen[3]["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(result["role"], "tool");
            assert_eq!(result["tool_call_id"], "read");
            assert!(result["content"].as_str().unwrap().contains("content"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn writes_need_an_exact_unexpired_approval() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let replies = vec![
                runtime::assistant("", vec![call("w1", "file_write", json!({"path": "new.txt", "text": "hi"}))]),
                runtime::assistant("ok", vec![]),
            ];
            let (fixture, seen) = start(json!({}), replies).await;
            let id = session_with_model(&fixture, "minicpm5-1b").await;
            let socket = fixture.socket.clone();
            let turn = tokio::task::spawn_local({
                let id = id.clone();
                async move { request(&socket, json!({"method": "turn.start", "session_id": id, "prompt": "write new.txt"})).await }
            });
            let pending = tokio::time::timeout(Duration::from_secs(3), approval_requested(&fixture, &id)).await.unwrap();
            assert_eq!(pending["arguments"], json!({"path": "new.txt", "text": "hi", "expected_sha256": null}));
            assert!(seen.borrow()[0]["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "file_write"));
            let wrong = request(&fixture.socket, json!({"method": "approval.resolve", "session_id": id, "request_id": pending["request_id"], "binding": "0".repeat(64), "allow": true})).await;
            assert_eq!(wrong[0]["ok"], false);
            assert!(!fixture.workspace.path().join("new.txt").exists());
            let ok = request(&fixture.socket, json!({"method": "approval.resolve", "session_id": id, "request_id": pending["request_id"], "binding": pending["binding"], "allow": true})).await;
            assert_eq!(ok[0]["result"]["resolved"], true);
            let frames = turn.await.unwrap();
            assert_eq!(frames.last().unwrap()["turn_finished"], true);
            assert!(frames.iter().any(|frame| {
                let event = &frame["event"];
                event["type"] == "approval.resolved"
                    && event["request_id"] == pending["request_id"]
                    && event["allow"] == true
            }));
            assert_eq!(std::fs::read_to_string(fixture.workspace.path().join("new.txt")).unwrap(), "hi");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn broad_approvals_require_live_consent_and_keep_workspace_boundaries() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let write = |id: &str, path: &str| call(
                id, "file_write", json!({"path": path, "text": id})
            );
            let (fixture, _) = start(json!({"approval_default": "full_send", "allow_writes": true}), vec![
                runtime::assistant("", vec![write("w1", "with-consent"), write("w2", "with-grant")]),
                runtime::assistant("done", vec![]),
                runtime::assistant("", vec![write("w3", "auto-edit"), write("w4", "../outside"), write("w4b", "skipped")]),
                runtime::assistant("", vec![write("w5", "../outside")]),
                runtime::assistant("done", vec![]),
            ]).await;
            let id = session_with_model(&fixture, "minicpm5-1b").await;
            let send = |body| request(&fixture.socket, body);
            for (confirmed, expected) in [(false, false), (true, true)] {
                let result = send(json!({"method": "session.set_approval_mode", "session_id": id,
                    "approval_mode": "full_send", "confirm_full_send": confirmed})).await;
                assert_eq!(result[0]["ok"], expected);
            }
            let result = send(json!({"method": "turn.start", "session_id": id, "prompt": "no mode acknowledgement"})).await;
            assert_eq!(result[0]["ok"], false);
            assert_eq!(send(json!({"method": "session.close", "session_id": id})).await[0]["ok"], true);
            let resumed = send(json!({"method": "session.resume", "session_id": id})).await;
            assert_eq!(resumed[0]["result"]["approval_mode"], "ask");

            let turn_request = |id: &str, mode| {
                let body = json!({"method":"turn.start", "session_id":id, "approval_mode": mode, "prompt":"write files in the workspace"});
                let socket = fixture.socket.clone();
                tokio::task::spawn_local(async move { request(&socket, body).await })
            };
            let turn = turn_request(&id, "ask");
            let pending = tokio::time::timeout(Duration::from_secs(3), approval_requested(&fixture, &id)).await.unwrap();
            let allow = send(json!({"method":"approval.resolve", "session_id":id,
                "request_id":pending["request_id"], "binding":pending["binding"], "allow":true, "remember":true})).await;
            assert_eq!(allow[0]["ok"], true);
            let frames = tokio::time::timeout(Duration::from_secs(3), turn).await.unwrap().unwrap();
            assert_eq!(frames.iter().filter(|f| f["event"]["type"] == "approval.requested").count(), 1);
            for (file, content) in [("with-consent", "w1"), ("with-grant", "w2")] {
                assert_eq!(std::fs::read_to_string(fixture.workspace.path().join(file)).unwrap(), content);
            }

            let edited = send(json!({"method":"session.create", "workspace":fixture.workspace.path(),
                "model":"minicpm5-1b", "approval_mode":"workspace_edits"})).await;
            let edited = edited[0]["result"]["session_id"].as_str().unwrap();
            let turn = turn_request(edited, "workspace_edits");
            let frames = tokio::time::timeout(Duration::from_secs(3),turn).await.unwrap().unwrap();
            assert!(!frames.iter().any(|f| f["event"]["type"]=="approval.requested"));
            assert!(frames.iter().any(|f| f["event"]["call_id"]=="w4" && f["event"]["status"]=="failed"));
            assert_eq!(std::fs::read_to_string(fixture.workspace.path().join("auto-edit")).unwrap(), "w3");
            assert_eq!(frames.last().unwrap()["turn_finished"], true);
            assert!(!frames.iter().any(|f| f["event"]["call_id"] == "w4b"));
            assert!(!fixture.workspace.path().join("skipped").exists());

            assert_eq!(send(json!({"method": "session.set_approval_mode", "session_id": edited,
                "approval_mode": "full_send", "confirm_full_send": true})).await[0]["ok"], true);
            let frames = tokio::time::timeout(Duration::from_secs(3), turn_request(edited, "full_send")).await.unwrap().unwrap();
            assert!(!frames.iter().any(|f| f["event"]["type"] == "approval.requested"));
            assert!(frames.iter().any(|f| f["event"]["type"] == "tool.completed" && f["event"]["status"] == "failed"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_access_is_explicit_and_reviewed_in_the_current_session() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let shot = || runtime::assistant("", vec![call("shot", "screenshot", json!({"target": "screen"}))]);
            let (fixture, seen) = start(json!({}), vec![runtime::assistant("done", vec![]), runtime::assistant("unavailable", vec![]), runtime::assistant("unavailable", vec![]), shot()]).await;
            let text_session = session_with_model(&fixture, "minicpm5-1b").await;
            let id = session_with_model(&fixture, "lfm3-vl-2b").await;
            let turn = |id: &str, mode, prompt| json!({"method":"turn.start", "session_id":id, "screenshots":mode, "prompt":prompt});
            let enabled = request(&fixture.socket, json!({"method":"session.set_screenshots", "session_id":text_session, "screenshots":"vision"})).await;
            assert_eq!(enabled[0]["ok"], true);
            let frames = request(&fixture.socket, turn(&text_session, "vision", "List the workspace")).await;
            assert_eq!(frames.last().unwrap()["turn_finished"], true);
            let advertised = |index: usize| seen.borrow()[index]["tools"].as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == "screenshot"));
            assert!(!advertised(0));
            for (index, session, mode) in [(1, &id, "off"), (2, &text_session, "vision")] {
                let frames = request(&fixture.socket, turn(session, mode, "take a screenshot")).await;
                assert_eq!(frames.last().unwrap()["turn_finished"], true);
                assert!(!advertised(index));
            }

            let opt_in = request(&fixture.socket, json!({"method":"session.set_screenshots", "session_id":id, "screenshots":"vision"})).await;
            assert_eq!(opt_in[0]["result"]["screenshots"], "vision");
            let socket = fixture.socket.clone();
            let turn = turn(&id, "vision", "take a screenshot");
            let live = tokio::task::spawn_local(async move { request(&socket, turn).await });
            let pending = tokio::time::timeout(Duration::from_secs(3), approval_requested(&fixture, &id)).await.unwrap();
            assert_eq!(pending["tool"], "screenshot");
            assert!(advertised(3));
            let revoke = request(&fixture.socket, json!({"method":"session.set_screenshots", "session_id":id, "screenshots":"off"})).await;
            assert_eq!(revoke[0]["ok"], false);
            request(&fixture.socket, json!({"method":"turn.cancel", "session_id":id})).await;
            assert_eq!(live.await.unwrap().last().unwrap()["status"], "cancelled");
            let revoke = request(&fixture.socket, json!({"method":"session.set_screenshots", "session_id":id, "screenshots":"off"})).await;
            assert_eq!(revoke[0]["result"]["screenshots"], "off");

            let late = request(&fixture.socket, json!({"method":"approval.resolve", "session_id":id,
                "request_id":pending["request_id"], "binding":pending["binding"], "allow":true, "remember":true})).await;
            assert_eq!(late[0]["ok"], false);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn workspaces_outside_profile_roots_and_bad_frames_are_refused() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (fixture, _) = start(json!({}), vec![]).await;
            let outside = request(&fixture.socket, json!({"method": "session.create", "workspace": "/usr", "model": "m"})).await;
            assert_eq!(outside[0], json!({"ok": false, "error": "request-unavailable"}));
            let unknown = request(&fixture.socket, json!({"method": "turn.cancel", "session_id": "x"})).await;
            assert_eq!(unknown[0]["ok"], false);
            let stream = UnixStream::connect(&fixture.socket).await.unwrap();
            let (reader, mut writer) = stream.into_split();
            writer.write_all(b"{\"schema_version\":2,\"method\":\"session.list\"}\n").await.unwrap();
            let line = BufReader::new(reader).lines().next_line().await.unwrap().unwrap();
            assert!(line.contains("request-unavailable"));
            let state = private();
            let alias_root = private();
            let protected = fixture.workspace.path().join("private-data");
            std::fs::create_dir(&protected).unwrap();
            std::fs::write(protected.join("token"), "private fixture").unwrap();
            let alias = alias_root.path().join("config-link");
            std::os::unix::fs::symlink(&protected, &alias).unwrap();
            let (complete, _) = scripted(vec![]);
            let service = Service::new(json!({"providers":["local"], "profiles":{"default":{"workspace_roots":[fixture.workspace.path()]}}, "protected_paths":[alias]}), state.path(), Some(complete), &[]).unwrap();
            assert!(service.create(&json!({"workspace":protected,"model":"m"})).is_err());
            let admitted = service.create(&json!({"workspace":fixture.workspace.path(),"model":"m"})).unwrap();
            let session = service.sessions.borrow()[admitted["session_id"].as_str().unwrap()].clone();
            assert_eq!(session.borrow().workspace.as_ref().unwrap().read("private-data/token").unwrap_err().0, "protected service data is outside tool authority");

        })
        .await;
}

#[test]
fn home_workspace_refuses_credentials_and_login_hooks() {
    let home = tempfile::tempdir().unwrap();
    let xdg_config = tempfile::tempdir().unwrap();
    let active = xdg_config.path().to_path_buf();
    let protected = credential_paths(home.path(), |name| {
        (name == "XDG_CONFIG_HOME").then(|| active.clone().into_os_string())
    });
    for dir in [".config/systemd/user", ".local/state/enzimos-ai-gateway"] {
        std::fs::create_dir_all(home.path().join(dir)).unwrap();
    }
    std::fs::write(home.path().join(".bashrc"), "alias ls=ls").unwrap();
    std::fs::write(
        home.path()
            .join(".local/state/enzimos-ai-gateway/chatgpt-account.json"),
        "{}",
    )
    .unwrap();
    std::fs::write(home.path().join("notes.txt"), "plain").unwrap();
    let workspace = Workspace::new(home.path(), &protected).unwrap();
    for path in [
        ".bashrc",
        ".zshrc",
        ".profile",
        ".local/state/enzimos-ai-gateway/chatgpt-account.json",
        ".local/share/enzremote/identity.key",
        ".local/share/keyrings/login.keyring",
        ".config/enzremote/devices.json",
        ".config/autostart/agent.desktop",
        ".config/systemd/user/agent.service",
        ".config/environment.d/agent.conf",
    ] {
        assert_eq!(
            workspace.read(path).unwrap_err().0,
            "protected service data is outside tool authority",
            "{path}"
        );
        assert!(workspace.write(path, "x", None).is_err(), "{path}");
    }
    assert!(!home.path().join(".config/autostart").exists());
    assert_eq!(
        std::fs::read_to_string(home.path().join(".bashrc")).unwrap(),
        "alias ls=ls"
    );
    assert_eq!(workspace.read("notes.txt").unwrap()["text"], "plain");
    assert!(protected.contains(&xdg_config.path().join("autostart")));
}

#[tokio::test(flavor = "current_thread")]
async fn full_send_does_not_let_an_unverified_peer_attach_desktop_control() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (fixture, seen) = start(json!({}), vec![runtime::assistant("done", vec![])]).await;
            let id = session(&fixture).await;
            let mode = request(
                &fixture.socket,
                json!({"method":"session.set_approval_mode", "session_id":id,
            "approval_mode":"full_send", "confirm_full_send":true}),
            )
            .await;
            assert_eq!(mode[0]["result"]["approval_mode"], "full_send");
            let attachment = request(
                &fixture.socket,
                json!({"method":"session.desktop_control", "session_id":id,
            "generation":"0".repeat(32)}),
            )
            .await;
            assert_eq!(attachment[0]["ok"], false);
            let turned = request(
                &fixture.socket,
                json!({"method":"turn.start", "session_id":id,
            "approval_mode":"full_send", "prompt":"Click"}),
            )
            .await;
            assert_eq!(turned.last().unwrap()["turn_finished"], true);
            assert!(
                !seen.borrow()[0]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| {
                        tool["function"]["name"]
                            .as_str()
                            .is_some_and(|name| name.starts_with("computer_"))
                    })
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn revising_keeps_attachments_and_preserves_the_saved_reply_on_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let complete: Complete = {
                let seen = seen.clone();
                Rc::new(move |body, _| {
                    let mut seen = seen.borrow_mut();
                    seen.push(body);
                    let result = match seen.len() {
                        1 => Ok(runtime::assistant("first answer", vec![])),
                        2 => fail(crate::provider::PROVIDER_TIMEOUT),
                        _ => Ok(runtime::assistant("revised answer", vec![])),
                    };
                    Box::pin(async move { result })
                })
            };
            let fixture = start_with(json!({}), complete).await;
            let id = session(&fixture).await;
            let start = request(&fixture.socket, json!({
                "method": "turn.start", "session_id": id, "prompt": "Show the room",
                "attachments": [{"name": "agenda.txt", "text": "Room K42"}]
            })).await;
            let revision = start.iter().find(|f| f["event"]["type"] == "turn.completed").unwrap()["event"]["sequence"].clone();
            let revise = |expected: Value| json!({
                "method": "turn.revise", "session_id": id, "prompt": "Give the room in one word",
                "expected_revision": expected
            });
            let export = json!({"method": "session.export", "session_id": id, "items_only": true});
            let stale = request(&fixture.socket, revise(json!(0))).await;
            assert_eq!(stale[0]["error"], "stale-turn-revision");
            let failed = request(&fixture.socket, revise(revision.clone())).await;
            assert_eq!(failed.last().unwrap()["error"], crate::provider::PROVIDER_TIMEOUT);
            let saved = request(&fixture.socket, export.clone()).await;
            assert_eq!(saved[0]["result"]["items"][1]["text"], "first answer");
            assert_eq!(saved[0]["result"]["last_turn_revision"], revision);

            let revised = request(&fixture.socket, revise(revision.clone())).await;
            assert_eq!(revised.last().unwrap()["ok"], true);
            let saved = request(&fixture.socket, export).await;
            let items = saved[0]["result"]["items"].as_array().unwrap();
            assert_eq!(items.len(), 2);
            assert_eq!(items[0]["text"], "Give the room in one word");
            assert_eq!(items[0]["attachments"], json!(["agenda.txt"]));
            assert_eq!(items[1]["text"], "revised answer");
            assert_ne!(saved[0]["result"]["last_turn_revision"], revision);
            let seen = seen.borrow();
            let messages = seen[2]["messages"].as_array().unwrap();
            let users: Vec<_> = messages.iter().filter(|message| message["role"] == "user").collect();
            assert_eq!(users.len(), 1);
            assert!(users[0]["content"].as_str().unwrap().contains("Room K42"));
            assert!(users[0].get("attachments").is_none());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn prompt_limit_counts_utf8_bytes_before_invoking_the_provider() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (fixture, seen) = start(json!({}), vec![runtime::assistant("ok", vec![])]).await;
            let id = session(&fixture).await;
            let prompt = "é".repeat(32_768);
            let rejected = request(
                &fixture.socket,
                json!({"method": "turn.start", "session_id": id, "prompt": format!("{prompt}x")}),
            )
            .await;
            assert_eq!(rejected, [json!({"ok": false, "error": "prompt-too-long"})]);
            assert!(seen.borrow().is_empty());

            let accepted = request(
                &fixture.socket,
                json!({"method": "turn.start", "session_id": id, "prompt": prompt}),
            )
            .await;
            assert_eq!(accepted.last().unwrap()["ok"], true);
            assert_eq!(seen.borrow()[0]["messages"][1]["content"], prompt);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_interrupted_turn_recovers_its_prompt_and_bounded_stream_and_can_retry() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (entered, provider_entered) = tokio::sync::oneshot::channel();
            let (stream, start_stream) = tokio::sync::oneshot::channel();
            let gates = RefCell::new(Some((entered, start_stream)));
            let complete: Complete = Rc::new(move |_, delta| {
                let (entered, start_stream) = gates.borrow_mut().take().unwrap();
                Box::pin(async move {
                    entered.send(()).unwrap();
                    start_stream.await.unwrap();
                    delta("content", "begin ");
                    delta("reasoning", "private reasoning");
                    let text = "é".repeat(CHECKPOINT_REPLY_BYTES / 2);
                    delta("content", &text);
                    std::future::pending().await
                })
            });
            let fixture = start_with(json!({}), complete).await;
            let id = session(&fixture).await;
            let state = fixture._dirs[0].path();
            let saved = state.join(format!("{id}.json"));
            let read = || serde_json::from_slice::<Value>(&std::fs::read(&saved).unwrap()).unwrap();
            let turn = tokio::task::spawn_local({
                let socket = fixture.socket.clone();
                let id = id.clone();
                async move {
                    request(
                        &socket,
                        json!({"method": "turn.start", "session_id": id, "prompt": "keep this prompt",
                            "attachments": [{"name": "note.txt", "text": "retained attachment"}]}),
                    )
                    .await
                }
            });
            tokio::time::timeout(Duration::from_secs(3), provider_entered).await.unwrap().unwrap();
            assert_eq!(read()["interrupted_turn"]["user"]["content"], "keep this prompt");
            assert_eq!(read()["interrupted_turn"]["reply"], "");

            stream.send(()).unwrap();
            let reply = tokio::time::timeout(Duration::from_secs(5), async {
                let mut poll = tokio::time::interval(Duration::from_millis(20));
                loop {
                    poll.tick().await;
                    let reply = read()["interrupted_turn"]["reply"].as_str().unwrap().to_owned();
                    if reply.len() >= CHECKPOINT_REPLY_BYTES - 1 {
                        break reply;
                    }
                }
            }).await.unwrap();
            assert_eq!(reply, format!("begin {}", "é".repeat((CHECKPOINT_REPLY_BYTES - 6) / 2)));

            let run = private();
            let socket = run.path().join("restarted.sock");
            let (complete, seen) = scripted(vec![runtime::assistant("finished", vec![])]);
            let restarted = Service::new(
                json!({"providers": ["local"], "profiles": {"default": {
                    "workspace_roots": [fixture.workspace.path()]
                }}}),
                state,
                Some(complete),
                &[],
            ).unwrap();
            let listener = bind(&socket).unwrap();
            tokio::task::spawn_local(restarted.serve(listener));
            let list = request(&socket, json!({"method": "session.list"})).await;
            assert_eq!(list[0]["result"][0]["title"], "keep this prompt");
            let resume = request(&socket, json!({"method": "session.resume", "session_id": id})).await;
            assert_eq!(resume[0]["ok"], true);
            let export = json!({"method": "session.export", "session_id": id, "items_only": true});
            let recovered = request(&socket, export.clone()).await;
            assert_eq!(recovered[0]["result"]["interrupted"], true);
            assert_eq!(recovered[0]["result"]["items"], json!([
                {"kind": "user", "text": "keep this prompt", "attachments": ["note.txt"]},
                {"kind": "assistant", "text": reply}
            ]));
            assert!(seen.borrow().is_empty());

            let retry = request(&socket, json!({"method": "turn.retry", "session_id": id})).await;
            assert_eq!(retry.last().unwrap()["ok"], true);
            {
                let seen = seen.borrow();
                assert_eq!(seen[0]["messages"].as_array().unwrap().len(), 2);
                assert!(seen[0]["messages"][1]["content"].as_str().unwrap().contains("retained attachment"));
            }
            let saved = request(&socket, export).await;
            assert_eq!(saved[0]["result"]["interrupted"], false);
            assert_eq!(saved[0]["result"]["items"].as_array().unwrap().len(), 2);
            assert_eq!(saved[0]["result"]["items"][1]["text"], "finished");
            assert!(!turn.is_finished());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn effort_follows_the_saved_chat_and_reaches_the_provider() {
    tokio::task::LocalSet::new().run_until(async {
        let directory=private();
        let socket=directory.path().join("gateway.sock");
        let listener=bind(&socket).unwrap();
        let levels=Rc::new(RefCell::new(json!(["low",{"effort":"high"}])));
        let advertised=levels.clone();
        let server=tokio::task::spawn_local(async move{
            loop {
                let (stream,_)=listener.accept().await.unwrap();
                let (read,mut write)=stream.into_split();
                let mut lines=BufReader::new(read).lines();
                assert_eq!(lines.next_line().await.unwrap().unwrap(),"GET /v1/models?provider=online-fixture HTTP/1.1");
                while lines.next_line().await.unwrap().unwrap()!="" {}
                let data=json!({"data":[{"id":"other","supported_reasoning_levels":["high"]},{"id":"m","supported_reasoning_levels":*advertised.borrow()}]}).to_string();
                write.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{data}",data.len()).as_bytes()).await.unwrap();
            }
        });
        let (complete,seen)=scripted(vec![runtime::assistant("done",vec![]);4]);
        let fixture=start_with_models(json!({}),complete,Some(&socket)).await;
        let send = |body| request(&fixture.socket,body);
        let created = send(json!({"method":"session.create","workspace":fixture.workspace.path(),"provider":"online-fixture","model":"m","reasoning_effort":"low"})).await;
        let id = &created[0]["result"]["session_id"];
        let export = || send(json!({"method":"session.export","session_id":id}));
        assert_eq!(export().await[0]["result"]["reasoning_effort"],"low");
        let change = |model,level| send(json!({"method":"session.set_reasoning_effort","session_id":id,"provider":"online-fixture","model":model,"reasoning_effort":level}));
        assert_eq!(change("other","high").await[0]["ok"],false);
        assert_eq!(change("m","bad level").await[0]["ok"],false);
        assert_eq!(change("m","high").await[0]["ok"],true);
        for method in ["session.close","session.resume"] {
            assert_eq!(send(json!({"method":method,"session_id":id})).await[0]["ok"],true);
        }
        assert_eq!(export().await[0]["result"]["reasoning_effort"],"high");
        send(json!({"method":"turn.start","session_id":id,"prompt":"hello"})).await;
        assert_eq!(seen.borrow()[0]["reasoning_effort"],"high");
        *levels.borrow_mut()=json!(["low"]);
        let turn=||send(json!({"method":"turn.start","session_id":id,"prompt":"again"}));
        let result=turn().await;
        assert!(result.iter().any(|r|r["event"]["type"]=="session.effort_cleared"));
        assert!(seen.borrow()[1].get("reasoning_effort").is_none());
        assert!(export().await[0]["result"]["reasoning_effort"].is_null());
        assert_eq!(change("m","low").await[0]["ok"],true);
        for method in ["session.close","session.resume"] {
            assert_eq!(send(json!({"method":method,"session_id":id})).await[0]["ok"],true);
        }
        *levels.borrow_mut()=Value::Null;
        turn().await;
        assert!(seen.borrow()[2].get("reasoning_effort").is_none());
        assert!(export().await[0]["result"]["reasoning_effort"].is_null());
        server.abort();
        let _=server.await;
        assert_eq!(change("m","low").await[0]["ok"],true);
        turn().await;
        assert!(seen.borrow()[3].get("reasoning_effort").is_none());
        assert_eq!(export().await[0]["result"]["reasoning_effort"],"low");
        let other = session(&fixture).await;
        assert_eq!(send(json!({"method":"session.export","session_id":other})).await[0]["result"]["reasoning_effort"],Value::Null);
    }).await;
}

#[test]
fn session_works_without_workspace_folder() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    runtime.block_on(local.run_until(async {
        let (state, run) = (private(), private());
        let (complete, seen) = scripted(vec![
            runtime::assistant("Paris is the capital of France.", vec![]),
            runtime::assistant("", vec![call("read1", "file_read", json!({"path": "notes.txt"}))]),
            runtime::assistant("Please add a workspace folder in Settings -> Assistant.", vec![]),
        ]);
        let config = json!({
            "providers": ["local"],
            "default_provider": "local",
            "profiles": {"default": {"workspace_roots": []}}
        });
        let service = Service::new(config, state.path(), Some(complete), &[]).unwrap();
        let socket = run.path().join("harness.sock");
        let listener = bind(&socket).unwrap();
        tokio::task::spawn_local(service.serve(listener));

        let created = request(
            &socket,
            json!({"method": "session.create", "provider": "local", "model": "m"}),
        )
        .await;
        let session_id = created[0]["result"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Plain chat turn works without any workspace folder.
        let frames = request(
            &socket,
            json!({"method": "turn.start", "session_id": session_id, "prompt": "Capital of France?"}),
        )
        .await;
        assert_eq!(
            frames.last().unwrap(),
            &json!({"ok": true, "turn_finished": true})
        );
        let completed = frames
            .iter()
            .find(|frame| frame["event"]["type"] == "turn.completed")
            .expect("turn.completed event");
        assert_eq!(completed["event"]["status"], "completed");
        assert!(frames.iter().any(|frame| {
            frame["event"]["text"] == "Paris is the capital of France."
                || frame["event"]["content"] == "Paris is the capital of France."
        }), "missing assistant reply in frames: {frames:?}");

        // Workspace file tools are withheld while non-workspace tools remain available.
        {
            let seen = seen.borrow();
            let names: Vec<_> = seen[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str())
                .collect();
            assert!(names.contains(&"local_time"));
            for withheld in ["files_list", "file_read", "file_write", "file_rename", "bash"] {
                assert!(
                    !names.contains(&withheld),
                    "unexpected workspace tool {withheld} without a workspace folder"
                );
            }
        }

        // Calling a file tool directly without a workspace fails cleanly with actionable guidance.
        let frames = request(
            &socket,
            json!({"method": "turn.start", "session_id": session_id, "prompt": "Read notes.txt"}),
        )
        .await;
        assert_eq!(
            frames.last().unwrap(),
            &json!({"ok": true, "turn_finished": true})
        );
        let completed = frames
            .iter()
            .find(|frame| frame["event"]["type"] == "turn.completed")
            .expect("turn.completed event");
        assert_eq!(completed["event"]["status"], "completed");
        let tool_msg = seen.borrow()[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .cloned()
            .expect("tool error message");
        assert!(
            tool_msg["content"]
                .as_str()
                .unwrap_or_default()
                .contains("No folder is chosen")
                || tool_msg["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("tool-operation-unavailable"),
            "unexpected tool result: {tool_msg}"
        );

        // Resuming a saved workspace-less session succeeds.
        let resumed = request(
            &socket,
            json!({"method": "session.resume", "session_id": session_id}),
        )
        .await;
        assert_eq!(resumed[0]["result"]["session_id"], session_id);
    }));
}

#[test]
fn workspace_tools_refuse_without_prompt_when_no_workspace_is_set() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    runtime.block_on(local.run_until(async {
        let (state, run) = (private(), private());
        let (complete, seen) = scripted(vec![
            runtime::assistant(
                "",
                vec![
                    call("w1", "file_write", json!({"path": "a.txt", "text": "x", "expected_sha256": null})),
                    call("r1", "file_rename", json!({"path": "a.txt", "new_name": "b.txt"})),
                    call("b1", "bash", json!({"command": "echo hi"})),
                ],
            ),
            runtime::assistant("No workspace available.", vec![]),
        ]);
        let config = json!({
            "providers": ["local", "online-fixture"],
            "default_provider": "online-fixture",
            "profiles": {"default": {"workspace_roots": []}},
            "enzui": {"terminal_commands": true}
        });
        let service = Service::new(config, state.path(), Some(complete), &[]).unwrap();
        let socket = run.path().join("harness.sock");
        let listener = bind(&socket).unwrap();
        tokio::task::spawn_local(service.serve(listener));

        let created = request(
            &socket,
            json!({"method": "session.create", "provider": "online-fixture", "model": "m"}),
        )
        .await;
        let session_id = created[0]["result"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Turn completes with zero approval requests and without TERMINAL_INSTRUCTIONS in system prompt.
        let frames = request(
            &socket,
            json!({"method": "turn.start", "session_id": session_id, "prompt": "Write and run"}),
        )
        .await;
        assert_eq!(
            frames.last().unwrap(),
            &json!({"ok": true, "turn_finished": true})
        );
        assert!(
            !frames.iter().any(|f| f["event"]["type"] == "approval.requested"),
            "workspace tools must not prompt for approval without a workspace: {frames:?}"
        );
        {
            let seen = seen.borrow();
            let system = seen[0]["messages"][0]["content"].as_str().unwrap_or_default();
            assert!(
                !system.contains("bash tool"),
                "TERMINAL_INSTRUCTIONS must not be added when bash is withheld: {system}"
            );
        }

        // Now test command with scratch=false vs scratch=true when scratch space is available.
        let (complete2, seen2) = scripted(vec![
            runtime::assistant("", vec![call("load", "load_tool", json!({"name":"command"}))]),
            runtime::assistant(
                "",
                vec![call("c1", "command", json!({"argv": ["echo", "hi"], "writable": false, "network": false, "scratch": false}))],
            ),
            runtime::assistant("Refused without workspace.", vec![]),
            runtime::assistant(
                "",
                vec![call("c2", "command", json!({"argv": ["echo", "hi"], "writable": false, "network": false, "scratch": true}))],
            ),
            runtime::assistant("Declined scratch command.", vec![]),
        ]);
        let config2 = json!({
            "providers": ["local", "online-fixture"],
            "default_provider": "online-fixture",
            "profiles": {"default": {"workspace_roots": []}}
        });
        let state2 = private();
        let run2 = private();
        let scratch_dir = private();
        let mut service2 = Service::new(config2, state2.path(), Some(complete2), &[]).unwrap();
        Rc::get_mut(&mut service2).unwrap().scratch =
            Some(Rc::new(Workspace::new(scratch_dir.path(), &[]).unwrap()));
        let socket2 = run2.path().join("harness.sock");
        let listener2 = bind(&socket2).unwrap();
        tokio::task::spawn_local(service2.serve(listener2));

        let created2 = request(
            &socket2,
            json!({"method": "session.create", "provider": "online-fixture", "model": "m"}),
        )
        .await;
        let id2 = created2[0]["result"]["session_id"]
            .as_str()
            .unwrap()
            .to_owned();

        // command with scratch=false fails with NO_WORKSPACE and NEVER prompts for approval.
        let frames = request(
            &socket2,
            json!({"method": "turn.start", "session_id": id2, "prompt": "Run workspace command"}),
        )
        .await;
        assert_eq!(
            frames.last().unwrap(),
            &json!({"ok": true, "turn_finished": true})
        );
        assert!(
            !frames.iter().any(|f| f["event"]["type"] == "approval.requested"),
            "command without scratch must not prompt for approval without a workspace: {frames:?}"
        );
        {
            let seen2 = seen2.borrow();
            let tool_msg = seen2[2]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["tool_call_id"] == "c1")
                .unwrap();
            let content = tool_msg["content"].as_str().unwrap_or_default();
            assert!(
                content.contains("No folder is chosen") || content.contains("tool-operation-unavailable"),
                "unexpected tool error for command(scratch=false): {content}"
            );
        }

        // command with scratch=true DOES reach the approval prompt when scratch is present.
        let turn = request(
            &socket2,
            json!({"method": "turn.start", "session_id": id2, "prompt": "Run scratch command"}),
        );
        let decide = async {
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let events = request(
                    &socket2,
                    json!({"method": "events.list", "session_id": id2}),
                )
                .await;
                if let Some(event) = events[0]["result"]["events"]
                    .as_array()
                    .and_then(|a| a.iter().find(|e| e["type"] == "approval.requested"))
                {
                    let resolved = request(
                        &socket2,
                        json!({
                            "method": "approval.resolve",
                            "session_id": id2,
                            "request_id": event["request_id"],
                            "binding": event["binding"],
                            "allow": false,
                            "remember": false
                        }),
                    )
                    .await;
                    assert_eq!(resolved[0]["ok"], true);
                    return true;
                }
            }
            false
        };
        let (frames, prompted) = tokio::join!(turn, decide);
        assert!(prompted, "expected approval prompt for command(scratch=true)");
        assert_eq!(
            frames.last().unwrap(),
            &json!({"ok": true, "turn_finished": true})
        );
    }));
}

#[test]
fn resuming_workspace_session_revalidates_profile_roots() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    runtime.block_on(local.run_until(async {
        let (state, workspace) = (private(), private());
        let (complete, _) = scripted(vec![]);
        let allowed_config = json!({
            "providers": ["local"],
            "default_provider": "local",
            "profiles": {"default": {"workspace_roots": [workspace.path()]}}
        });
        let service = Service::new(allowed_config.clone(), state.path(), Some(complete), &[]).unwrap();
        let created = service
            .dispatch(
                &json!({"method": "session.create", "workspace": workspace.path(), "provider": "local", "model": "m"}),
                true,
            )
            .unwrap();
        let session_id = created["session_id"].as_str().unwrap().to_owned();
        drop(service);

        // Resuming while the workspace root is still approved succeeds.
        let (complete2, _) = scripted(vec![]);
        let service2 = Service::new(allowed_config, state.path(), Some(complete2), &[]).unwrap();
        let resumed = service2
            .dispatch(
                &json!({"method": "session.resume", "session_id": session_id}),
                true,
            )
            .unwrap();
        assert_eq!(resumed["session_id"], session_id);
        drop(service2);

        // Resuming after the workspace root is removed from profile roots is refused.
        let (complete3, _) = scripted(vec![]);
        let revoked_config = json!({
            "providers": ["local"],
            "default_provider": "local",
            "profiles": {"default": {"workspace_roots": []}}
        });
        let service3 = Service::new(revoked_config, state.path(), Some(complete3), &[]).unwrap();
        let err = service3
            .dispatch(
                &json!({"method": "session.resume", "session_id": session_id}),
                true,
            )
            .unwrap_err();
        assert_eq!(err.0, "workspace outside approved profile roots");
    }));
}

#[tokio::test]
async fn retry_after_a_failed_stream_keeps_finished_actions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let steps = seen.clone();
            let complete: Complete = Rc::new(move |body, delta| {
                steps.borrow_mut().push(body);
                let step = steps.borrow().len();
                Box::pin(async move {
                    match step {
                        1 => Ok(runtime::assistant(
                            "",
                            vec![call("one", "file_read", json!({"path": "note"}))],
                        )),
                        2 => {
                            delta("content", "part");
                            fail("stream ended")
                        }
                        _ => Ok(runtime::assistant("done", vec![])),
                    }
                })
            });
            let fixture = start_with(json!({}), complete).await;
            std::fs::write(fixture.workspace.path().join("note"), "text").unwrap();
            let id = session(&fixture).await;
            let socket = &fixture.socket;
            request(
                socket,
                json!({"method":"turn.start","session_id":id,"prompt":"question"}),
            )
            .await;
            let export = json!({"method":"session.export","session_id":id});
            let roles = |chat: &Value| {
                chat["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| m["role"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            };
            let saved = request(socket, export).await;
            assert_eq!(saved[0]["result"]["interrupted"], true);
            assert_eq!(
                roles(&saved[0]["result"]),
                ["user", "assistant", "tool", "assistant"]
            );
            request(socket, json!({"method":"turn.retry","session_id":id})).await;
            assert_eq!(
                roles(&seen.borrow()[2]),
                ["system", "user", "assistant", "tool"]
            );
        })
        .await;
}

#[tokio::test]
async fn a_restart_keeps_finished_and_unfinished_actions_for_the_retry() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let step = Cell::new(0);
            let complete: Complete = Rc::new(move |_, _| {
                step.set(step.get() + 1);
                let step = step.get();
                Box::pin(async move {
                    Ok(match step {
                        1 => runtime::assistant(
                            "",
                            vec![call("one", "file_read", json!({"path": "note"}))],
                        ),
                        _ => runtime::assistant(
                            "",
                            vec![call(
                                "two",
                                "file_write",
                                json!({"path": "x", "text": "x", "expected_sha256": null}),
                            )],
                        ),
                    })
                })
            });
            let fixture = start_with(json!({"allow_writes": true}), complete).await;
            std::fs::write(fixture.workspace.path().join("note"), "text").unwrap();
            let id = session(&fixture).await;
            let socket = fixture.socket.clone();
            let start = json!({"method":"turn.start","session_id":id,"prompt":"question"});
            tokio::task::spawn_local(async move { request(&socket, start).await });
            // The second action still waits when the service is replaced.
            approval_requested(&fixture, &id).await;

            let (complete, seen) = scripted(vec![runtime::assistant("done", vec![])]);
            let restarted = Service::new(
                json!({"providers": ["local"], "profiles": {"default": {
                    "workspace_roots": [fixture.workspace.path()]
                }}}),
                fixture._dirs[0].path(),
                Some(complete),
                &[],
            )
            .unwrap();
            let run = private();
            let socket = run.path().join("restarted.sock");
            tokio::task::spawn_local(restarted.serve(bind(&socket).unwrap()));
            for method in ["session.resume", "turn.retry"] {
                request(&socket, json!({"method": method, "session_id": id})).await;
            }
            let seen = seen.borrow();
            let results: Vec<_> = seen[0]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "tool")
                .map(|m| (m["tool_call_id"].clone(), m["content"].to_string()))
                .collect();
            assert_eq!(results.len(), 2);
            assert!(results[0].0 == "one" && results[0].1.contains("text"));
            assert!(results[1].0 == "two" && results[1].1.contains("may already have happened"));
        })
        .await;
}

#[tokio::test]
async fn a_long_chat_exports_its_items_without_the_raw_messages() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (complete, _) = scripted(vec![runtime::assistant("answer", vec![])]);
            let fixture = start_with(json!({}), complete).await;
            let id = session(&fixture).await;
            request(
                &fixture.socket,
                json!({"method":"turn.start","session_id":id,"prompt":"question"}),
            )
            .await;
            let saved = fixture._dirs[0].path().join(format!("{id}.json"));
            let mut body: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
            let long = "a".repeat(55 * 1024);
            body["messages"] = (0..5)
                .flat_map(|_| {
                    [
                        json!({"role": "user", "content": long}),
                        runtime::assistant(&long, vec![]),
                    ]
                })
                .collect();
            std::fs::write(&saved, body.to_string()).unwrap();
            let exported = request(
                &fixture.socket,
                json!({"method":"session.export","session_id":id}),
            )
            .await;
            let chat = &exported[0]["result"];
            assert_eq!(chat["items"].as_array().unwrap().len(), 10);
            assert!(chat.get("messages").is_none());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_closer_look_comes_from_the_original_and_is_never_saved() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
            let encode = |picture: DynamicImage, format| {
                let mut bytes = std::io::Cursor::new(Vec::new());
                picture.write_to(&mut bytes, format).unwrap();
                STANDARD.encode(bytes.into_inner())
            };
            // Hard to compress, so the request is larger than an ordinary frame.
            let mut noise = 1u32;
            let picture = DynamicImage::ImageRgb8(RgbImage::from_fn(1600, 900, |x, _| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let [red, green, blue, _] = noise.to_be_bytes();
                Rgb(if x < 320 { [red, green, blue] } else { [0, 0, 255] })
            }));
            let preview = encode(picture.thumbnail(1024, 1024), ImageFormat::Jpeg);
            let original = encode(picture, ImageFormat::Png);
            assert!(original.len() > MAX_FRAME);

            let zoom = |arguments| runtime::assistant("", vec![call("look", "zoom_picture", arguments)]);
            let (fixture, seen) = start(
                json!({}),
                vec![runtime::assistant("Hello.", vec![]), zoom(json!({"bbox": [700, 400, 800, 500]})), runtime::assistant("Blue.", vec![])],
            )
            .await;
            let id = session_with_model(&fixture, "lfm3-vl-2b").await;
            let send = |body: Value| request(&fixture.socket, body);
            send(json!({"method": "turn.start", "session_id": id, "prompt": "Hello"})).await;
            let kept = send(json!({"method": "session.keep_picture", "session_id": id, "preview": preview, "original": original})).await;
            assert_eq!(kept[0]["ok"], true);
            let frames = send(json!({"method": "turn.start", "session_id": id, "prompt": "Which color is on the right?",
                "attachments": [{"name": "picture.png", "jpeg": preview}]})).await;
            assert_eq!(frames.last().unwrap()["turn_finished"], true, "{frames:?}");

            let seen = seen.borrow();
            let last_tool = |index: usize| seen[index]["tools"].as_array().unwrap().last().unwrap()["function"]["name"].clone();
            assert!(seen[1]["messages"].to_string().contains(crate::pictures::HINT));
            assert_ne!(last_tool(0), "zoom_picture");
            assert_eq!(last_tool(1), "zoom_picture");
            let result = seen[2]["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(result["role"], "tool");
            let jpeg = result["content"][1]["image_url"]["url"].as_str().unwrap();
            let look = image::load_from_memory(&STANDARD.decode(jpeg.split_once(',').unwrap().1).unwrap()).unwrap().to_rgb8();
            assert_eq!(look.dimensions(), (768, 432));
            assert!(look.pixels().all(|pixel| pixel[2] > 240 && pixel[0] < 16));

            let export = send(json!({"method": "session.export", "session_id": id})).await;
            assert!(!export[0].to_string().contains(&jpeg[..200]));
        })
        .await;
}
