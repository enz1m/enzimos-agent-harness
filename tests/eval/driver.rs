fn exchange(request: Value) -> Value {
    use std::io::Write;
    println!("EVAL {request}");
    std::io::stdout().flush().unwrap();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[tokio::test]
async fn fixture_turns() {
    loop {
        let case = exchange(json!({"next":true}));
        if case.is_null() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let model = case["model"].as_str().unwrap();
        let prompt = case["prompt"].as_str().unwrap();
        let mcp = Mcp::new(json!({})).unwrap();
        if case.get("catalog").is_some_and(|c| !c.is_null()) {
            mcp.fixture_catalog(&case["catalog"]);
        } else {
            mcp.fixture_tools(&case["tools"]);
        }
        let session = Rc::new(RefCell::new(
            Session::new(
                Workspace::new(dir.path(), &[]).unwrap().into(),
                case["provider"].as_str().unwrap(),
                model,
                ApprovalMode::WorkspaceEdits,
                Access::Off,
                "default",
            )
            .unwrap(),
        ));
        let complete: Complete = Rc::new(|body, _| {
            Box::pin(async move {
                let response = exchange(json!({"request":body}));
                if response.is_null() {
                    return fail("provider error");
                }
                Ok(response)
            })
        });
        let result = run_configured(
            &session,
            prompt,
            &complete,
            Some(&mcp),
            6,
            TurnProfile {
                instructions: None,
                model,
                task: Task::classify(prompt, false),
                attachments: vec![],
                replace: None,
                verified_desktop: true,
                context_tokens: None,
            },
        )
        .await;
        exchange(json!({"messages":session.borrow().messages,"error":result.err().map(|e|e.0)}));
    }
}
