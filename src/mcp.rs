// SPDX-License-Identifier: MIT
//! Bounded explicit stdio MCP host, including the enrolled Center adapter, and
//! the per-turn aggregation of configured servers' tools.
use crate::{Result, ToolError, fail, http_mcp::HttpClient, sha256_hex};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashSet},
    process::Stdio,
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
};

const MAX_FRAME: usize = 1024 * 1024;
pub const PROTOCOL: &str = "2025-11-25";

struct Process {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

pub struct StdioClient {
    argv: Vec<String>,
    environment: BTreeMap<String, String>,
    process: tokio::sync::Mutex<Option<Process>>,
    group: Cell<Option<i32>>,
    request_id: Cell<u64>,
}

impl Drop for StdioClient {
    #[allow(unsafe_code, reason = "Linux syscall ABI (kill).")]
    fn drop(&mut self) {
        // Disconnect is authoritative even if a server ignores cancellation.
        if let Some(group) = self.group.take() {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

impl StdioClient {
    pub fn new(argv: &Value, environment: &Value) -> Result<Rc<Self>> {
        let argv = argv
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 64)
            .and_then(|a| {
                a.iter()
                    .map(|v| {
                        v.as_str()
                            .filter(|s| !s.contains('\0') && s.len() <= 4096)
                            .map(str::to_owned)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|a| a[0].starts_with('/'))
            .ok_or_else(|| {
                ToolError("MCP requires explicit existing executable arguments".into())
            })?;
        let environment = match environment {
            Value::Null => BTreeMap::new(),
            Value::Object(map) => map
                .iter()
                .map(|(k, v)| {
                    if k.is_empty()
                        || k.len() > 128
                        || k.starts_with("LD_")
                        || !k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        return fail("MCP environment requires an explicit supported key");
                    }
                    let value = v
                        .as_str()
                        .filter(|value| value.len() <= 4096 && !value.contains('\0'))
                        .ok_or_else(|| {
                            ToolError("MCP environment values must be strings".into())
                        })?;
                    Ok((k.clone(), value.to_owned()))
                })
                .collect::<Result<_>>()?,
            _ => return fail("MCP environment requires an explicit supported key"),
        };
        Ok(Rc::new(Self {
            argv,
            environment,
            process: tokio::sync::Mutex::new(None),
            group: Cell::new(None),
            request_id: Cell::new(0),
        }))
    }

    pub async fn start(self: &Rc<Self>) -> Result<()> {
        let mut command = tokio::process::Command::new(&self.argv[0]);
        command
            .args(&self.argv[1..])
            .env_clear()
            .env("PATH", "/usr/bin")
            .env("LANG", "C.UTF-8")
            .envs(&self.environment)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|_| ToolError("MCP transport unavailable".into()))?;
        self.group.set(child.id().map(|p| p as i32));
        let (stdin, stdout) = (
            child.stdin.take().unwrap(),
            BufReader::new(child.stdout.take().unwrap()),
        );
        *self.process.lock().await = Some(Process {
            child,
            stdin,
            stdout,
        });
        let result = async {
            let response = self.request("initialize", json!({"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "enzimos-agent-harness", "version": "0.2.0"}})).await?;
            if ![PROTOCOL, "2025-06-18", "2025-03-26", "2024-11-05"].contains(&response["protocolVersion"].as_str().unwrap_or_default()) {
                return fail("unsupported MCP protocol");
            }
            let mut guard = self.process.lock().await;
            let process = guard.as_mut().ok_or_else(|| ToolError("MCP not started".into()))?;
            send(&mut process.stdin, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await
        }
        .await;
        if result.is_err() {
            self.close().await;
        }
        result
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let mut guard = self.process.lock().await;
        let process = guard
            .as_mut()
            .ok_or_else(|| ToolError("MCP not started".into()))?;
        let id = self.request_id.get() + 1;
        self.request_id.set(id);
        let exchange = async {
            send(
                &mut process.stdin,
                &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            )
            .await?;
            let mut consumed = 0;
            for _ in 0..128 {
                let mut line = Vec::new();
                let n = crate::provider::read_line(&mut process.stdout, &mut line, MAX_FRAME)
                    .await
                    .map_err(|_| ToolError("MCP transport unavailable".into()))?;
                consumed += n;
                if n == 0 || n > MAX_FRAME || consumed > 2 * MAX_FRAME {
                    return fail("MCP response unavailable or exceeds limit");
                }
                let body: Value = serde_json::from_slice(&line)
                    .map_err(|_| ToolError("invalid MCP frame".into()))?;
                if body["jsonrpc"] != "2.0" {
                    return fail("invalid MCP frame");
                }
                if body.get("id") == Some(&json!(id)) && body.get("method").is_none() {
                    if body.get("error").is_some() {
                        return fail("MCP call refused");
                    }
                    return body
                        .get("result")
                        .filter(|r| r.is_object())
                        .cloned()
                        .ok_or_else(|| ToolError("invalid MCP result".into()));
                }
                if body.get("method").is_some() && body.get("id").is_some() {
                    // Sampling, roots and elicitation are never silently granted.
                    send(&mut process.stdin, &json!({"jsonrpc": "2.0", "id": body["id"], "error": {"code": -32601, "message": "Client capability not enabled"}})).await?;
                }
            }
            fail("MCP notification budget exceeded")
        };
        let result = tokio::time::timeout(Duration::from_secs(60), exchange)
            .await
            .unwrap_or_else(|_| fail("MCP transport unavailable"));
        if result.is_err() {
            drop(guard);
            self.close().await;
        }
        result
    }

    async fn close_center(&self) {
        let process = self.process.lock().await.take();
        if let Some(Process {
            mut child,
            stdin,
            stdout: _stdout,
        }) = process
        {
            drop(stdin);
            if tokio::time::timeout(Duration::from_millis(300), child.wait())
                .await
                .is_ok()
            {
                self.group.set(None);
            }
        }
        self.close().await;
    }

    #[allow(unsafe_code, reason = "Linux syscall ABI (kill).")]
    pub async fn close(&self) {
        if let Some(group) = self.group.take() {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
        if let Some(mut process) = self.process.lock().await.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), process.child.wait()).await;
        }
    }
}

async fn send(stdin: &mut ChildStdin, body: &Value) -> Result<()> {
    let mut raw = body.to_string().into_bytes();
    raw.push(b'\n');
    if raw.len() > MAX_FRAME {
        return fail("MCP request exceeds limit");
    }
    stdin
        .write_all(&raw)
        .await
        .map_err(|_| ToolError("MCP transport unavailable".into()))?;
    stdin
        .flush()
        .await
        .map_err(|_| ToolError("MCP transport unavailable".into()))
}

pub enum Client {
    Stdio(Rc<StdioClient>),
    Http(Rc<HttpClient>),
}

impl Client {
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        match self {
            Client::Stdio(c) => c.request(method, params).await,
            Client::Http(c) => c.request(method, params).await,
        }
    }
    async fn close(&self) {
        match self {
            Client::Stdio(c) => c.close().await,
            Client::Http(c) => c.close().await,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CenterRoute {
    app_id: String,
    function_id: String,
    manifest: Option<String>,
    one_of_required: Vec<Vec<String>>,
    described: Described,
}

#[derive(Clone, Debug)]
struct OverflowTool {
    slug: String,
    schema: Value,
}

/// How an app describes one of its functions, for a model with room for all of it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Described {
    description: String,
    schema: Value,
    read_only: bool,
}

#[derive(Clone, Debug)]
struct DiscoveredFunction {
    id: String,
    title: String,
    description: String,
    input_schema: Value,
    read_only: bool,
    manifest: Option<String>,
}

/// Explicitly enabled servers for one turn; every call needs harness approval.
pub struct Mcp {
    servers: Value,
    clients: RefCell<Vec<Rc<Client>>>,
    routes: RefCell<BTreeMap<String, (Rc<Client>, String)>>,
    pub schemas: RefCell<Vec<Value>>,
    center: RefCell<Option<Rc<StdioClient>>>,
    center_routes: RefCell<BTreeMap<String, CenterRoute>>,
    center_overflow_tools: RefCell<Vec<OverflowTool>>,
    center_overflow: Cell<bool>,
    inspected: RefCell<BTreeMap<(String, String), String>>,
    approval_identities: RefCell<BTreeMap<String, String>>,
}

pub(crate) fn server_name(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=24).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn tool_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// A function as an MCP tool.
pub(crate) fn listed(function: &Value, read_only: bool) -> Value {
    json!({"name": function["name"], "description": function["description"],
        "inputSchema": function["parameters"], "annotations": {"readOnlyHint": read_only}})
}

fn reads_only(function: &Value) -> bool {
    matches!(
        function["risk"].as_str(),
        Some("read_only" | "sensitive_read")
    )
}

/// Looking comes before changing and deleting when not every function fits.
/// The Center lists functions by name.
fn offer_rank(function: &Value) -> u8 {
    match function["risk"].as_str() {
        _ if reads_only(function) => 0,
        Some("mutating") => 1,
        _ => 2,
    }
}

impl Mcp {
    pub fn new(servers: Value) -> Result<Self> {
        if servers.as_object().is_some_and(|s| s.len() > 8) {
            return fail("MCP server limit exceeded");
        }
        Ok(Self {
            servers,
            clients: RefCell::new(vec![]),
            routes: RefCell::new(BTreeMap::new()),
            schemas: RefCell::new(vec![]),
            center: RefCell::default(),
            center_routes: RefCell::default(),
            center_overflow_tools: RefCell::default(),
            center_overflow: Cell::new(false),
            inspected: RefCell::default(),
            approval_identities: RefCell::default(),
        })
    }

    /// The function of the same app that covers a choice this one does not have.
    fn takes_instead(&self, alias: &str, route: &CenterRoute, sent: &Value) -> Option<String> {
        let refused = sent.as_object()?.iter().find_map(|(field, value)| {
            let choices = route.described.schema["properties"][field]["enum"].as_array()?;
            (!choices.contains(value)).then(|| value.as_str()).flatten()
        })?;
        let refused = refused.trim().to_lowercase();
        let routes = self.center_routes.borrow();
        let (other, found) = routes.iter().find(|(other, known)| {
            *other != alias
                && known.app_id == route.app_id
                && known
                    .described
                    .description
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word == refused)
        })?;
        Some(format!(
            " For \"{refused}\" there is {other}: {}",
            sanitize_description(&found.described.description, 160)
        ))
    }

    pub fn has(&self, alias: &str) -> bool {
        self.routes.borrow().contains_key(alias) || self.uses_center(alias)
    }

    pub(crate) fn uses_center(&self, alias: &str) -> bool {
        self.center_routes.borrow().contains_key(alias)
            || (self.center.borrow().is_some() && APP_TOOLS.contains(&alias))
    }

    pub(crate) fn reads_only(&self, alias: &str) -> bool {
        self.center_routes
            .borrow()
            .get(alias)
            .is_some_and(|route| route.described.read_only)
    }

    pub(crate) fn has_center_overflow(&self) -> bool {
        self.center_overflow.get()
    }

    /// `recent` is the function called last, whose app the person may still mean by "it".
    pub(crate) fn boosted_center_schemas(&self, prompt: &str, recent: Option<&str>) -> Vec<Value> {
        let overflow = self.center_overflow_tools.borrow();
        if overflow.is_empty() {
            return Vec::new();
        }
        let words = prompt_words(prompt);
        if words.is_empty() {
            return Vec::new();
        }
        overflow
            .iter()
            .filter(|tool| {
                prompt_matches_app_slug(&tool.slug, &words)
                    || recent
                        .and_then(|name| name.strip_prefix(tool.slug.as_str()))
                        .is_some_and(|rest| rest.starts_with('_'))
            })
            .take(MAX_BOOST_APP_FUNCTIONS)
            .map(|tool| tool.schema.clone())
            .collect()
    }

    pub(crate) fn overflow_schemas(&self) -> Vec<Value> {
        self.center_overflow_tools
            .borrow()
            .iter()
            .map(|t| t.schema.clone())
            .collect()
    }

    /// Every tool as an MCP server lists it. An agent program has room for all app
    /// functions and for their full descriptions.
    pub(crate) fn listing(&self) -> Vec<Value> {
        let routes = self.center_routes.borrow();
        let overflow = self.center_overflow_tools.borrow();
        self.schemas
            .borrow()
            .iter()
            .chain(overflow.iter().map(|tool| &tool.schema))
            .map(|tool| {
                let function = &tool["function"];
                let name = function["name"].as_str().unwrap_or_default();
                let Some(route) = routes.get(name) else {
                    let read_only = APP_TOOLS.contains(&name) && name != "enzui_call";
                    return listed(function, read_only);
                };
                let mut description = sanitize_description(&route.described.description, 1024);
                let mut schema = route.described.schema.clone();
                if let Some(schema) = schema.as_object_mut() {
                    // Model services refuse these at the top of a schema.
                    for key in ["oneOf", "anyOf", "allOf"] {
                        schema.remove(key);
                    }
                }
                if !route.one_of_required.is_empty() {
                    description.push_str(&format!(
                        " Give exactly one of {}.",
                        alternatives(&route.one_of_required)
                    ));
                }
                listed(
                    &json!({"name": name, "description": description, "parameters": schema}),
                    route.described.read_only,
                )
            })
            .collect()
    }

    pub(crate) fn take_center(&self) -> Option<Rc<StdioClient>> {
        self.center
            .take()
            .filter(|client| client.group.get().is_some())
    }

    pub(crate) async fn start_center(
        &self,
        browser: bool,
        previous: Option<Rc<StdioClient>>,
    ) -> Result<()> {
        let client = match previous {
            Some(client) => client,
            None => Self::connect_center().await?,
        };
        self.discover_center(client, browser).await
    }

    async fn connect_center() -> Result<Rc<StdioClient>> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| ToolError(CENTER_UNAVAILABLE.into()))?;
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home.map(|path| path.join(".local/state")))
            .ok_or_else(|| ToolError(CENTER_UNAVAILABLE.into()))?;
        let credential = state.join("enzui/agents/dev.enzim.Assistant.credential.json");
        let socket = runtime.join("enzui/center.sock");
        if !credential.is_file() || !socket.exists() {
            return fail(CENTER_UNAVAILABLE);
        }
        let binary = std::env::current_exe()
            .ok()
            .map(|path| path.with_file_name("enzui-mcp"))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| "/usr/bin/enzui-mcp".into());
        let client = StdioClient::new(
            &json!([binary, "--socket", socket, "--credential", credential]),
            &Value::Null,
        )?;
        client.start().await?;
        Ok(client)
    }

    async fn discover_center(&self, client: Rc<StdioClient>, browser: bool) -> Result<()> {
        let mut schemas = Vec::new();
        let mut routes = BTreeMap::new();
        // Inspection is independent of the prompt and preserves the order of the model prefix.
        let apps = [(SETTINGS_APP, CENTER_TOOLS), (BROWSER_APP, BROWSER_TOOLS)];
        for (app, tools) in apps {
            if app == BROWSER_APP && !browser {
                continue;
            }
            for (alias, id, description) in tools {
                let reply = client
                    .request(
                        "tools/call",
                        json!({
                            "name":"enzui_function",
                            "arguments":{"app_id":app, "function_id":id}
                        }),
                    )
                    .await;
                let result = reply.and_then(|reply| center_result(&reply));
                let Ok(result) = result else {
                    continue;
                };
                let function = &result["function"];
                if result["app_id"] != app
                    || function["id"] != *id
                    || function["input_schema"]["type"] != "object"
                {
                    continue;
                }
                if self.has(alias) || routes.contains_key(*alias) {
                    return fail("duplicate MCP tool alias");
                }
                let manifest = result["manifest"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .map(str::to_owned);
                let (parameters, one_of_required) = simplify_tool_schema(&function["input_schema"]);
                schemas.push(json!({"type":"function","function":{
                    "name":alias,"description":description,"parameters":parameters
                }}));
                routes.insert(
                    (*alias).to_owned(),
                    CenterRoute {
                        app_id: app.to_owned(),
                        function_id: (*id).to_owned(),
                        manifest,
                        one_of_required,
                        described: Described {
                            description: (*description).to_owned(),
                            schema: function["input_schema"].clone(),
                            read_only: reads_only(function),
                        },
                    },
                );
            }
        }
        // Dynamically discover all other installed/connected MCP Center apps so
        // models can call their functions directly without multi-step meta-tool chains.
        let mut overflow = false;
        let mut app_ids = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..4 {
            let mut arguments = json!({});
            if let Some(next) = cursor.as_deref() {
                arguments["cursor"] = json!(next);
            }
            let reply = client
                .request(
                    "tools/call",
                    json!({"name": "enzui_apps", "arguments": arguments}),
                )
                .await;
            let Ok(result) = reply.and_then(|reply| center_result(&reply)) else {
                break;
            };
            if let Some(list) = result["apps"].as_array() {
                for entry in list {
                    if let Some(id) = entry["id"].as_str().filter(|id| !id.is_empty())
                        && id != SETTINGS_APP
                        && id != BROWSER_APP
                    {
                        app_ids.push(id.to_owned());
                    }
                }
            }
            cursor = result["next_cursor"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        if cursor.is_some() {
            overflow = true;
        }
        app_ids.sort_by(|a, b| {
            (!a.starts_with(FIRST_PARTY_PREFIX))
                .cmp(&(!b.starts_with(FIRST_PARTY_PREFIX)))
                .then_with(|| a.cmp(b))
        });
        app_ids.dedup();

        let mut app_catalog: Vec<(String, Vec<DiscoveredFunction>)> = Vec::new();
        for app_id in app_ids {
            let reply = client
                .request(
                    "tools/call",
                    json!({"name": "enzui_functions", "arguments": {"app_id": app_id}}),
                )
                .await;
            let Ok(result) = reply.and_then(|reply| center_result(&reply)) else {
                continue;
            };
            if result["next_cursor"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            {
                overflow = true;
            }
            let mut seen_ids = HashSet::new();
            let mut func_ids = Vec::new();
            for f in result["functions"].as_array().into_iter().flatten() {
                if let Some(id) = f["id"].as_str().filter(|id| !id.is_empty())
                    && seen_ids.insert(id.to_owned())
                {
                    func_ids.push((offer_rank(f), id.to_owned()));
                }
            }
            func_ids.sort_by_key(|(rank, _)| *rank);
            if func_ids.len() > MAX_FUNCTIONS_PER_APP {
                overflow = true;
            }
            let mut functions = Vec::new();
            for (_, func_id) in func_ids.into_iter().take(MAX_FUNCTIONS_PER_APP) {
                let reply = client
                    .request(
                        "tools/call",
                        json!({
                            "name": "enzui_function",
                            "arguments": {"app_id": app_id, "function_id": func_id}
                        }),
                    )
                    .await;
                let Ok(result) = reply.and_then(|reply| center_result(&reply)) else {
                    continue;
                };
                let function = &result["function"];
                if result["app_id"] != app_id
                    || function["id"] != func_id
                    || function["input_schema"]["type"] != "object"
                {
                    continue;
                }
                let Some(manifest) = result["manifest"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .map(str::to_owned)
                else {
                    continue;
                };
                functions.push(DiscoveredFunction {
                    id: func_id,
                    title: function["title"].as_str().unwrap_or_default().to_owned(),
                    description: function["description"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    input_schema: function["input_schema"].clone(),
                    read_only: reads_only(function),
                    manifest: Some(manifest),
                });
            }
            if !functions.is_empty() {
                app_catalog.push((app_id, functions));
            }
        }
        let existing: HashSet<String> = self
            .routes
            .borrow()
            .keys()
            .chain(routes.keys())
            .cloned()
            .collect();
        let (direct_schemas, overflow_tools, app_routes, app_overflow) =
            select_app_tools(&app_catalog, &existing);
        overflow |= app_overflow;
        schemas.extend(direct_schemas);
        routes.extend(app_routes);
        schemas.extend(app_schemas());
        self.schemas.borrow_mut().extend(schemas);
        self.center_routes.replace(routes);
        self.center_overflow_tools.replace(overflow_tools);
        self.center_overflow.set(overflow);
        self.center.replace(Some(client));
        Ok(())
    }

    pub(crate) fn approval_identity(&self, alias: &str) -> String {
        self.approval_identities.borrow()[alias].clone()
    }

    pub async fn start(&self) -> Result<()> {
        let result = self.discover().await;
        if result.is_err() {
            self.close().await;
        }
        result
    }

    async fn discover(&self) -> Result<()> {
        for (name, config) in self.servers.as_object().cloned().unwrap_or_default() {
            if !server_name(&name) {
                return fail("invalid MCP server identity");
            }
            if config.get("enabled") != Some(&json!(true)) {
                continue;
            }
            if config["managed"] == true {
                let (clients, schemas) = (self.clients.borrow().len(), self.schemas.borrow().len());
                let existing = self.routes.borrow().keys().cloned().collect::<HashSet<_>>();
                let result = tokio::time::timeout(
                    Duration::from_secs(8),
                    self.discover_server(&name, &config),
                )
                .await;
                if !result.is_ok_and(|result| result.is_ok()) {
                    self.schemas.borrow_mut().truncate(schemas);
                    self.routes
                        .borrow_mut()
                        .retain(|alias, _| existing.contains(alias));
                    self.approval_identities
                        .borrow_mut()
                        .retain(|alias, _| existing.contains(alias));
                    let failed = self.clients.borrow_mut().split_off(clients);
                    for client in failed {
                        client.close().await;
                    }
                }
            } else {
                self.discover_server(&name, &config).await?;
            }
        }
        Ok(())
    }

    async fn discover_server(&self, name: &str, config: &Value) -> Result<()> {
        let client = Rc::new(
            match config
                .get("transport")
                .and_then(Value::as_str)
                .unwrap_or("stdio")
            {
                "stdio" => {
                    let c = StdioClient::new(
                        &config["argv"],
                        config.get("environment").unwrap_or(&Value::Null),
                    )?;
                    self.clients
                        .borrow_mut()
                        .push(Rc::new(Client::Stdio(Rc::clone(&c))));
                    c.start().await?;
                    Client::Stdio(c)
                }
                "http" => {
                    let c = HttpClient::with_headers(
                        config["url"].as_str().unwrap_or_default(),
                        config.get("authorization").and_then(Value::as_str),
                        &config["headers"],
                    )?;
                    self.clients
                        .borrow_mut()
                        .push(Rc::new(Client::Http(Rc::clone(&c))));
                    c.start().await?;
                    Client::Http(c)
                }
                _ => return fail("unsupported MCP transport"),
            },
        );
        // Explicit selection keeps large catalogs out of the model context.
        let selected = match config.get("selected_tools") {
            None | Some(Value::Null) => None,
            Some(Value::Array(list)) if list.len() <= 32 => {
                let names = list
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| ToolError("invalid MCP tool selection".into()))?;
                if names.iter().collect::<HashSet<_>>().len() != names.len() {
                    return fail("invalid MCP tool selection");
                }
                Some(names)
            }
            _ => return fail("invalid MCP tool selection"),
        };
        let mut tools = Vec::new();
        let mut cursors = HashSet::new();
        let mut cursor: Option<String> = None;
        let mut catalog_bytes = 0;
        let mut complete = false;
        for _ in 0..8 {
            let result = client
                .request(
                    "tools/list",
                    cursor
                        .as_ref()
                        .map_or_else(|| json!({}), |c| json!({"cursor": c})),
                )
                .await?;
            let rows = result["tools"]
                .as_array()
                .ok_or_else(|| ToolError("invalid MCP tool catalog".into()))?;
            catalog_bytes += json!(rows).to_string().len();
            tools.extend(rows.iter().cloned());
            if tools.len() > 256 || catalog_bytes > 2 * MAX_FRAME {
                return fail("MCP catalog exceeds discovery limit");
            }
            match result.get("nextCursor") {
                None | Some(Value::Null) => {
                    complete = true;
                    break;
                }
                Some(Value::String(c)) if c.is_empty() => {
                    complete = true;
                    break;
                }
                Some(Value::String(c)) if c.len() <= 4096 && cursors.insert(c.clone()) => {
                    cursor = Some(c.clone());
                }
                _ => return fail("invalid MCP pagination cursor"),
            }
        }
        if !complete {
            return fail("MCP catalog page budget exceeded");
        }
        let names = tools
            .iter()
            .map(|t| t["name"].as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| ToolError("invalid duplicate MCP catalog names".into()))?;
        if names.iter().collect::<HashSet<_>>().len() != names.len() {
            return fail("invalid duplicate MCP catalog names");
        }
        if let Some(selected) = &selected {
            if !selected.iter().all(|s| names.contains(s)) {
                return fail("selected MCP tool unavailable");
            }
            tools.retain(|t| selected.iter().any(|s| t["name"] == s.as_str()));
        }
        if tools.len() > 32 {
            return fail("select at most32 tools from this MCP server");
        }
        for tool in tools {
            let original = tool["name"].as_str().unwrap_or_default().to_owned();
            if !tool_name(&original) {
                return fail("unsupported MCP tool name");
            }
            let mut alias = format!("mcp_{name}_{original}");
            if alias.len() > 64 {
                alias = format!(
                    "{}_{}",
                    alias.get(..53).unwrap_or_default(),
                    sha256_hex(alias.as_bytes()).get(..10).unwrap_or_default()
                );
            }
            if self.routes.borrow().contains_key(&alias) {
                return fail("duplicate MCP tool alias");
            }
            let schema = tool
                .get("inputSchema")
                .filter(|s| s["type"] == "object")
                .cloned()
                .ok_or_else(|| ToolError("invalid MCP schema".into()))?;
            let description = tool
                .get("description")
                .map(|d| d.as_str().map_or_else(|| d.to_string(), str::to_owned))
                .unwrap_or_default();
            let description = description.chars().take(1024).collect::<String>();
            let identity =
                crate::runtime::fingerprint(&json!([name, original, schema, description]));
            self.approval_identities
                .borrow_mut()
                .insert(alias.clone(), format!("mcp:{identity}"));
            self.routes
                .borrow_mut()
                .insert(alias.clone(), (Rc::clone(&client), original));
            self.schemas.borrow_mut().push(json!({"type": "function", "function": {"name": alias, "description": description, "parameters": schema}}));
        }
        if json!(*self.schemas.borrow()).to_string().len() > 65536 {
            return fail("MCP discovery context exceeds limit");
        }
        Ok(())
    }

    fn remember_function(&self, args: &Value, result: &Value) -> Result<()> {
        let (app, id) = app_target(args)?;
        if result["app_id"] != app
            || result["function"]["id"] != id
            || result["function"]["input_schema"]["type"] != "object"
        {
            return fail("invalid app function");
        }
        let manifest = result["manifest"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or_else(|| ToolError("invalid app manifest".into()))?;
        self.inspected
            .borrow_mut()
            .insert((app, id), manifest.to_owned());
        Ok(())
    }

    fn inspected_route(&self, args: &Value) -> Result<(String, String, String)> {
        let key = app_target(args)?;
        if !args["arguments"].is_object() {
            return fail("invalid app arguments");
        }
        let manifest = self
            .inspected
            .borrow()
            .get(&key)
            .cloned()
            .ok_or_else(|| ToolError(INSPECT_FIRST.into()))?;
        Ok((key.0, key.1, manifest))
    }

    /// Calls one discovered tool.
    ///
    /// # Errors
    /// Returns an error for an unknown tool, a refused call or transport failure.
    pub async fn call(&self, alias: &str, arguments: Value) -> Result<Value> {
        self.call_with_review(alias, arguments, false, &|| false).await
    }

    pub(crate) async fn call_with_review(
        &self,
        alias: &str,
        arguments: Value,
        require_once: bool,
        held: &dyn Fn() -> bool,
    ) -> Result<Value> {
        if APP_TOOLS.contains(&alias) {
            let client = self
                .center
                .borrow()
                .clone()
                .ok_or_else(|| ToolError(CENTER_UNAVAILABLE.into()))?;
            if alias == "enzui_call" {
                let (app, id, manifest) = self.inspected_route(&arguments)?;
                return call_center(
                    &client,
                    &app,
                    &id,
                    arguments["arguments"].clone(),
                    Some(&manifest),
                    require_once,
                    held,
                )
                .await;
            }
            if arguments.get("commit_reports").is_some() {
                return fail("invalid app discovery arguments");
            }
            let reply = client
                .request("tools/call", json!({"name":alias,"arguments":arguments}))
                .await?;
            let result = center_result(&reply)?;
            if alias == "enzui_function" {
                self.remember_function(&arguments, &result)?;
            }
            return Ok(result);
        }
        let center_route = self.center_routes.borrow().get(alias).cloned();
        if let Some(route) = center_route {
            let client = self
                .center
                .borrow()
                .clone()
                .ok_or_else(|| ToolError(CENTER_UNAVAILABLE.into()))?;
            let mut arguments = arguments;
            if route.app_id == SETTINGS_APP
                && route.function_id == "desktop.open"
                && let Some(obj) = arguments.as_object_mut()
                && obj
                    .get("folder")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.trim().is_empty())
            {
                obj.remove("folder");
            }
            fit_arguments(&route.described.schema, &mut arguments);
            if let Some(msg) = check_one_of_required(&route.one_of_required, &arguments) {
                return Err(ToolError(msg));
            }
            let sent = arguments.clone();
            return call_center(
                &client,
                &route.app_id,
                &route.function_id,
                arguments,
                route.manifest.as_deref(),
                require_once,
                held,
            )
            .await
            .map_err(|error| {
                if error.0 == REFUSED_ARGUMENTS {
                    let mut told = argument_problems(&route.described.schema, &sent);
                    if let Some(other) = self.takes_instead(alias, &route, &sent) {
                        told.push_str(&other);
                    }
                    ToolError(told)
                } else {
                    error
                }
            });
        }
        let route = self.routes.borrow().get(alias).cloned();
        let (client, name) = route.ok_or_else(|| ToolError("unknown MCP tool".into()))?;
        client
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await
    }

    pub async fn close(&self) {
        let clients = std::mem::take(&mut *self.clients.borrow_mut());
        for client in clients {
            client.close().await;
        }
        let center = self.center.take();
        if let Some(center) = center {
            center.close_center().await;
        }
        self.center_routes.borrow_mut().clear();
        self.center_overflow_tools.borrow_mut().clear();
        self.center_overflow.set(false);
        self.inspected.borrow_mut().clear();
        self.routes.borrow_mut().clear();
        self.schemas.borrow_mut().clear();
        self.approval_identities.borrow_mut().clear();
    }
}

// Holds every function of the installed core apps, so one prompt prefix serves all requests.
const MAX_DIRECT_APP_FUNCTIONS: usize = 40;
const MAX_FUNCTIONS_PER_APP: usize = 8;
const MAX_BOOST_APP_FUNCTIONS: usize = 8;
const MAX_TOOL_DESCRIPTION_BYTES: usize = 176;
/// Two tools can sound alike: the workspace and the folder a window shows, a draft and
/// a sent message, a saved file and an open document. These name the scope and the effect.
fn distinct_description(app: &str, function: &str) -> Option<&'static str> {
    Some(match (app.strip_prefix(FIRST_PARTY_PREFIX)?, function) {
        ("Files", "current_folder") => {
            "Lists the folder open in the Files window: name, kind and size of each entry. The workspace is separate."
        }
        ("Files", "search_files") => {
            "Finds entries by name in the folder open in the Files window. The workspace is separate."
        }
        ("Files", "rename_entry") => {
            "Renames an entry in the folder open in the Files window. Takes parent from current_folder, the exact name and new_name. The workspace is separate."
        }
        ("Mail", "prepare_send") => {
            "Drafts an email or reply and opens it in Mail for the person to review. Never sends it."
        }
        ("Text", "new_document") => {
            "Opens a new empty document in Text. It is not saved to a file."
        }
        ("Text", "append_text") => {
            "Adds text at the end of a document open in Text, by document_id from list_documents or new_document. It is not saved to a file."
        }
        ("Text", "insert_text") => {
            "Inserts text at the cursor of the document open in Text. It is not saved to a file."
        }
        _ => return None,
    })
}
const MAX_PARAM_DESCRIPTION_BYTES: usize = 64;
const FIRST_PARTY_PREFIX: &str = "dev.enzim.";

fn prompt_words(prompt: &str) -> HashSet<String> {
    let mut words = HashSet::new();
    let mut current = String::new();
    for ch in prompt.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            words.insert(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.insert(current);
    }
    words
}

fn app_boost_keywords(slug: &str) -> &'static [&'static str] {
    match slug {
        "calendar" => &[
            "calendar", "event", "events", "meeting", "meetings", "appointment", "appointments",
            "schedule", "reschedule", "agenda",
        ],
        "clock" => &[
            "clock", "timer", "timers", "alarm", "alarms", "countdown", "stopwatch",
        ],
        "files" => &[
            "file", "files", "folder", "folders", "directory", "trash", "rename", "downloads",
            "documents",
        ],
        "mail" => &[
            "mail", "email", "emails", "inbox", "mailbox", "mailboxes", "unread", "draft",
            "reply", "subject", "archive",
        ],
        "maps" => &[
            "map", "maps", "directions", "route", "navigate", "navigation", "address", "nearby",
            "place", "places",
        ],
        "messages" => &[
            "message", "messages", "chat", "chats", "sms", "dm", "conversation", "conversations",
            "room", "rooms", "texting",
        ],
        "music" => &[
            "music", "song", "songs", "track", "tracks", "playlist", "playlists", "queue",
            "pause", "skip", "playback", "artist", "album",
        ],
        "photos" => &[
            "photo", "photos", "picture", "pictures", "image", "images", "gallery", "album",
            "albums",
        ],
        "recorder" => &[
            "studio", "record", "recording", "recordings", "screencast", "video", "videos", "clip",
            "clips", "captions", "subtitles", "zoom", "zooms", "trim", "export",
        ],
        "text" => &["note", "notes", "text", "document", "documents", "append", "editor"],
        "weather" => &["weather", "forecast", "temperature", "rain", "humidity", "wind"],
        "calculator" => &["calculator", "calculate", "compute", "math", "equation"],
        _ => &[],
    }
}

fn prompt_matches_app_slug(slug: &str, words: &HashSet<String>) -> bool {
    if slug.split('_').any(|part| part.len() >= 3 && words.contains(part)) {
        return true;
    }
    app_boost_keywords(slug)
        .iter()
        .any(|kw| words.contains(*kw))
}

/// Fills up to `MAX_DIRECT_APP_FUNCTIONS` slots round-robin across installed apps
/// so every app gets its core tools in the baseline prompt; remaining tools are
/// kept in `OverflowTool` order for additive keyword boosting.
fn select_app_tools(
    catalog: &[(String, Vec<DiscoveredFunction>)],
    existing: &HashSet<String>,
) -> (
    Vec<Value>,
    Vec<OverflowTool>,
    BTreeMap<String, CenterRoute>,
    bool,
) {
    let mut apps: Vec<(&String, &Vec<DiscoveredFunction>)> =
        catalog.iter().map(|(id, funcs)| (id, funcs)).collect();
    apps.sort_by(|(a, _), (b, _)| {
        (!a.starts_with(FIRST_PARTY_PREFIX))
            .cmp(&(!b.starts_with(FIRST_PARTY_PREFIX)))
            .then_with(|| a.cmp(b))
    });
    let app_ids: Vec<String> = apps.iter().map(|(id, _)| (*id).clone()).collect();
    let slugs = resolve_app_slugs(&app_ids);

    let mut direct_schemas = Vec::new();
    let mut overflow_tools = Vec::new();
    let mut routes = BTreeMap::new();
    let mut overflow = false;

    for round in 0..MAX_FUNCTIONS_PER_APP {
        let mut any_in_round = false;
        for (app_id, funcs) in &apps {
            if funcs.len() > MAX_FUNCTIONS_PER_APP {
                overflow = true;
            }
            let Some(func) = funcs.get(round) else {
                continue;
            };
            any_in_round = true;
            let slug = slugs.get(*app_id).map_or("", String::as_str);
            let Some(alias) = app_tool_alias_for_slug(slug, &func.id) else {
                overflow = true;
                continue;
            };
            if existing.contains(&alias)
                || routes.contains_key(&alias)
                || is_reserved_tool_alias(&alias)
            {
                overflow = true;
                continue;
            }
            let raw_desc = if !func.description.trim().is_empty() {
                func.description.as_str()
            } else {
                func.title.as_str()
            };
            let description = whole_sentences(
                &own_names(
                    distinct_description(app_id, &func.id).unwrap_or(raw_desc),
                    funcs,
                    slug,
                ),
                MAX_TOOL_DESCRIPTION_BYTES,
            );
            let (parameters, one_of_required) = simplify_tool_schema(&func.input_schema);
            let schema = json!({"type": "function", "function": {
                "name": alias,
                "description": description,
                "parameters": parameters,
            }});
            routes.insert(
                alias,
                CenterRoute {
                    app_id: (*app_id).clone(),
                    function_id: func.id.clone(),
                    manifest: func.manifest.clone(),
                    one_of_required,
                    described: Described {
                        description: raw_desc.to_owned(),
                        schema: func.input_schema.clone(),
                        read_only: func.read_only,
                    },
                },
            );
            if direct_schemas.len() < MAX_DIRECT_APP_FUNCTIONS {
                direct_schemas.push(schema);
            } else {
                overflow = true;
                overflow_tools.push(OverflowTool {
                    slug: slug.to_owned(),
                    schema,
                });
            }
        }
        if !any_in_round {
            break;
        }
    }
    (direct_schemas, overflow_tools, routes, overflow)
}

const RESERVED_BUILTIN_TOOLS: &[&str] = &[
    "web_fetch",
    "local_time",
    "files_list",
    "file_read",
    "file_write",
    "file_rename",
    "command",
    "bash",
    "add_extension",
    "scratch_list",
    "scratch_read",
    "scratch_write",
    "screenshot",
];

const RESERVED_TOOL_PREFIXES: &[&str] = &["computer_", "mcp_", "desktop_", "enzui_"];

pub(crate) fn is_app_meta_tool(name: &str) -> bool {
    APP_TOOLS.contains(&name)
}

fn is_reserved_tool_alias(alias: &str) -> bool {
    APP_TOOLS.contains(&alias)
        || RESERVED_BUILTIN_TOOLS.contains(&alias)
        || RESERVED_TOOL_PREFIXES
            .iter()
            .any(|prefix| alias.starts_with(prefix))
}

fn camel_to_snake(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in segment.chars() {
        if ch.is_ascii_uppercase() {
            if prev_lower_or_digit && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_lower_or_digit = true;
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
            prev_lower_or_digit = false;
        }
    }
    out.trim_matches('_').to_owned()
}

fn app_slug(app_id: &str) -> String {
    // The local model writes "studio_" twice, and the engine then settles for a
    // valid name that begins with "st", such as stop_recording.
    if app_id == "dev.enzim.Studio" {
        return "recorder".into();
    }
    camel_to_snake(app_id.rsplit('.').next().unwrap_or(app_id))
}

fn qualified_app_slug(app_id: &str) -> String {
    app_id
        .split('.')
        .map(camel_to_snake)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Resolves deterministic per-app tool prefixes. When multiple discovered apps
/// share the same trailing slug (e.g. `com.acme.Calendar` and `dev.enzim.Calendar`),
/// a unique first-party `dev.enzim.*` app keeps the short slug and colliding
/// third-party apps receive a qualified slug; otherwise all colliding apps are qualified.
fn resolve_app_slugs(app_ids: &[String]) -> BTreeMap<String, String> {
    let mut groups: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for app_id in app_ids {
        groups.entry(app_slug(app_id)).or_default().push(app_id);
    }
    let mut resolved = BTreeMap::new();
    for (short, ids) in groups {
        if ids.len() == 1 {
            resolved.insert(ids[0].to_owned(), short);
            continue;
        }
        let first_party_count = ids
            .iter()
            .filter(|id| id.starts_with(FIRST_PARTY_PREFIX))
            .count();
        for id in ids {
            let slug = if first_party_count == 1 && id.starts_with(FIRST_PARTY_PREFIX) {
                short.clone()
            } else {
                qualified_app_slug(id)
            };
            resolved.insert(id.to_owned(), slug);
        }
    }
    resolved
}

fn sanitize_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

fn app_tool_alias_for_slug(slug: &str, function_id: &str) -> Option<String> {
    let func = sanitize_ident(function_id);
    if func.is_empty() {
        return None;
    }
    let combined = if slug.is_empty() || func == slug || func.starts_with(&format!("{slug}_")) {
        func
    } else {
        format!("{slug}_{func}")
    };
    let mut alias = combined;
    if alias.len() > 64 {
        alias.truncate(64);
        alias = alias.trim_end_matches('_').to_owned();
    }
    (!alias.is_empty()).then_some(alias)
}

#[cfg(test)]
pub(crate) fn app_tool_alias(app_id: &str, function_id: &str) -> Option<String> {
    app_tool_alias_for_slug(&app_slug(app_id), function_id)
}

/// Function names in an app's text, as the names the model can call.
fn own_names(text: &str, functions: &[DiscoveredFunction], slug: &str) -> String {
    text.split_inclusive(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map(|piece| {
            let word = piece.trim_end_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            functions
                .iter()
                .filter(|function| function.id == word && word.contains('_'))
                .find_map(|function| app_tool_alias_for_slug(slug, &function.id))
                .map_or_else(
                    || piece.to_owned(),
                    |alias| format!("{alias}{}", &piece[word.len()..]),
                )
        })
        .collect()
}

/// The sentences that fit. A first sentence that alone is longer stays whole up to twice
/// the size, so that no instruction ends in the middle.
fn whole_sentences(raw: &str, max_bytes: usize) -> String {
    let text = sanitize_description(raw, usize::MAX);
    let mut kept = 0;
    for (at, _) in text.match_indices(". ") {
        let new_sentence = text[at + 2..].starts_with(|c: char| !c.is_lowercase());
        if new_sentence && (at < max_bytes || kept == 0) {
            kept = at + 1;
        }
    }
    if text.len() <= max_bytes || kept == 0 {
        kept = text.len();
    }
    sanitize_description(&text[..kept], 2 * max_bytes)
}

fn sanitize_description(raw: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut end = trimmed.floor_char_boundary(max_bytes);
    if let Some(space) = trimmed[..end].rfind(' ')
        && space > max_bytes / 2
    {
        end = space;
    }
    trimmed[..end].trim_end().to_owned()
}

pub(crate) const INVALID_PREFIX: &str = "Invalid arguments: ";
pub(crate) const APP_SAID: &str = "The app refused: ";

fn compact_schema_value(value: &mut Value, depth: usize) {
    if depth > 6 {
        return;
    }
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    for key in [
        "additionalProperties",
        "minLength",
        "maxLength",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "pattern",
        "minItems",
        "maxItems",
        "uniqueItems",
        "format",
        "title",
        "$schema",
        "default",
        "examples",
    ] {
        obj.remove(key);
    }
    if obj
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        obj.remove("required");
    }
    if depth > 0
        && let Some(desc) = obj.get("description").and_then(Value::as_str)
    {
        let compact = whole_sentences(desc, MAX_PARAM_DESCRIPTION_BYTES);
        if compact.is_empty() {
            obj.remove("description");
        } else {
            obj.insert("description".to_owned(), Value::String(compact));
        }
    }
    if let Some(props) = obj.get_mut("properties").and_then(Value::as_object_mut) {
        for prop in props.values_mut() {
            compact_schema_value(prop, depth + 1);
        }
    }
    if let Some(items) = obj.get_mut("items") {
        compact_schema_value(items, depth + 1);
    }
}

/// Removes top-level JSON Schema combinators (`oneOf`/`anyOf`/`allOf`) that
/// break local model tool-call grammars, strips non-essential validation
/// metadata from model-facing schemas (the broker still validates the full
/// manifest schema), and extracts simple `oneOf` required-field alternatives
/// so callers still receive exact feedback.
fn simplify_tool_schema(schema: &Value) -> (Value, Vec<Vec<String>>) {
    let mut cleaned = schema.clone();
    let mut one_of_required = Vec::new();
    if let Some(obj) = cleaned.as_object_mut() {
        if let Some(branches) = obj.remove("oneOf").and_then(|v| v.as_array().cloned()) {
            let mut parsed = Vec::new();
            let mut valid = !branches.is_empty();
            for branch in &branches {
                if let Some(req) = branch.get("required").and_then(Value::as_array) {
                    let fields: Vec<String> = req
                        .iter()
                        .filter_map(|v| {
                            v.as_str()
                                .filter(|s| {
                                    !s.is_empty()
                                        && s.len() <= 64
                                        && s.bytes()
                                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                                })
                                .map(str::to_owned)
                        })
                        .collect();
                    if fields.len() == req.len() && !fields.is_empty() {
                        parsed.push(fields);
                    } else {
                        valid = false;
                        break;
                    }
                } else {
                    valid = false;
                    break;
                }
            }
            if valid {
                one_of_required = parsed;
            }
        }
        obj.remove("anyOf");
        obj.remove("allOf");
    }
    compact_schema_value(&mut cleaned, 0);
    (cleaned, one_of_required)
}

fn check_one_of_required(groups: &[Vec<String>], arguments: &Value) -> Option<String> {
    if groups.is_empty() {
        return None;
    }
    let obj = arguments.as_object()?;
    let matched = groups
        .iter()
        .filter(|fields| {
            fields
                .iter()
                .all(|f| obj.get(f).is_some_and(|v| !v.is_null()))
        })
        .count();
    if matched == 1 {
        return None;
    }
    Some(format!(
        "{INVALID_PREFIX}provide exactly one of {}.",
        alternatives(groups)
    ))
}

/// Drops optional values the app would refuse as empty and caps a page size,
/// so a small slip does not cost the model a whole step.
fn fit_arguments(schema: &Value, arguments: &mut Value) {
    let (Some(properties), Some(fields)) =
        (schema["properties"].as_object(), arguments.as_object_mut())
    else {
        return;
    };
    let required = |name: &str| {
        schema["required"]
            .as_array()
            .is_some_and(|names| names.iter().any(|item| item == name))
    };
    fields.retain(|name, value| {
        let Some(property) = properties.get(name).filter(|_| !required(name)) else {
            return true;
        };
        let nullable = property["type"] == "null"
            || property["type"]
                .as_array()
                .is_some_and(|types| types.iter().any(|item| item == "null"));
        !(value.is_null() && property.get("type").is_some() && !nullable
            || value == ""
                && (property["minLength"]
                    .as_u64()
                    .is_some_and(|least| least > 0)
                    || property["enum"].is_array()
                    || property["type"] != "string" && property["type"].is_string()))
    });
    if let Some(limit) = fields.get_mut("limit")
        && let Some(most) = properties
            .get("limit")
            .and_then(|property| property["maximum"].as_u64())
        && limit.as_u64().is_some_and(|value| value > most)
    {
        *limit = json!(most);
    }
}

/// The form of a date or time when the value is not written as the schema asks.
fn expected_form(property: &Value, text: &str) -> Option<&'static str> {
    let shape = |form: &str| {
        text.len() == form.len()
            && text.bytes().zip(form.bytes()).all(|(a, b)| {
                if b == b'0' { a.is_ascii_digit() } else { a == b }
            })
    };
    let example = match property["pattern"].as_str()? {
        "^[0-9]{4}-[0-9]{2}-[0-9]{2}$" => "YYYY-MM-DD",
        "^([01][0-9]|2[0-3]):[0-5][0-9]$" => "HH:MM in 24-hour time",
        _ => return None,
    };
    let valid = shape("0000-00-00") && example.starts_with('Y')
        || shape("00:00") && example.starts_with('H') && text[..2] < *"24" && text[3..] < *"60";
    (!valid).then_some(example)
}

fn outside(property: &Value, number: i64) -> Option<String> {
    let least = property["minimum"].as_i64();
    let most = property["maximum"].as_i64();
    if least.is_some_and(|least| number < least) {
        least.map(|least| format!("at least {least}"))
    } else if most.is_some_and(|most| number > most) {
        most.map(|most| format!("at most {most}"))
    } else {
        None
    }
}

/// Names the first problems the app's own schema has with a refused call.
fn argument_problems(schema: &Value, arguments: &Value) -> String {
    let empty = serde_json::Map::new();
    let properties = schema["properties"].as_object().unwrap_or(&empty);
    let fields = arguments.as_object().unwrap_or(&empty);
    let mut problems = Vec::new();
    for name in schema["required"].as_array().into_iter().flatten() {
        if let Some(name) = name.as_str().filter(|name| !fields.contains_key(*name)) {
            problems.push(format!("{name} is missing"));
        }
    }
    for (name, value) in fields {
        let Some(property) = properties.get(name) else {
            let known = properties.keys().map(String::as_str).collect::<Vec<_>>();
            problems.push(format!(
                "there is no {}, only {}",
                name.chars().take(32).collect::<String>(),
                known.join(", ")
            ));
            continue;
        };
        let expected = property["type"].as_str().unwrap_or_default();
        let fits = match expected {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            _ => true,
        };
        if !fits {
            problems.push(format!("{name} must be of type {expected}"));
        } else if let Some(choices) = property["enum"].as_array()
            && !choices.contains(value)
        {
            let choices = choices.iter().map(Value::to_string).collect::<Vec<_>>();
            problems.push(format!("{name} must be one of {}", choices.join(", ")));
        } else if value == "" && property["minLength"].as_u64().is_some_and(|n| n > 0) {
            problems.push(format!("{name} is empty"));
        } else if let Some(example) = value
            .as_str()
            .and_then(|text| expected_form(property, text))
        {
            problems.push(format!("{name} must be written as {example}"));
        } else if let Some(number) = value.as_i64()
            && let Some(limit) = outside(property, number)
        {
            problems.push(format!("{name} must be {limit}"));
        }
    }
    problems.truncate(3);
    if problems.is_empty() {
        problems.push("check each value against the function's parameters".into());
    }
    let text = format!("{INVALID_PREFIX}{}.", problems.join("; "));
    text.chars().take(400).collect()
}

fn alternatives(groups: &[Vec<String>]) -> String {
    let labels: Vec<String> = groups.iter().map(|fields| fields.join("+")).collect();
    labels.join(" or ")
}

pub(crate) const INSPECT_FIRST: &str =
    "Inspect this app function with enzui_function before calling it.";
const APP_TOOLS: [&str; 4] = [
    "enzui_apps",
    "enzui_functions",
    "enzui_function",
    "enzui_call",
];

fn app_target(args: &Value) -> Result<(String, String)> {
    let field = |key: &str| {
        args[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| ToolError("invalid app target".into()))
    };
    Ok((field("app_id")?, field("function_id")?))
}

fn app_schemas() -> Vec<Value> {
    let text = json!({"type":"string"});
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "type":"function","function":{"name":name,"description":description,
            "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}
        })
    };
    vec![
        tool(
            "enzui_apps",
            "Discover available apps. Use next_cursor for more.",
            json!({"query":text,"cursor":text}),
            &[],
        ),
        tool(
            "enzui_functions",
            "List an app's functions. Use next_cursor for more.",
            json!({"app_id":text,"query":text,"cursor":text}),
            &["app_id"],
        ),
        tool(
            "enzui_function",
            "Inspect a function's input schema before calling it.",
            json!({"app_id":text,"function_id":text}),
            &["app_id", "function_id"],
        ),
        tool(
            "enzui_call",
            "Call an inspected app function with its required arguments.",
            json!({"app_id":text,"function_id":text,"arguments":{"type":"object"}}),
            &["app_id", "function_id", "arguments"],
        ),
    ]
}

const SETTINGS_APP: &str = "dev.enzim.Settings";
pub(crate) const CENTER_UNAVAILABLE: &str = "The desktop MCP Center is unavailable.";
const BROWSER_APP: &str = "dev.enzim.Browser";
const CENTER_TOOLS: &[(&str, &str, &str)] = &[
    (
        "search_settings",
        "settings.search",
        "Find a setting's id, current value and allowed values by short query.",
    ),
    (
        "get_setting",
        "settings.read",
        "Read a setting by id if search omitted its value.",
    ),
    (
        "set_setting",
        "settings.change",
        "Set a value using the id and allowed values from search_settings.",
    ),
    (
        "open_app",
        "desktop.open",
        "Open an installed app, or use Files and folder to open a folder.",
    ),
    (
        "start_timer",
        "desktop.timer",
        "Start a timer that shows a desktop notification.",
    ),
    (
        "device_status",
        "desktop.status",
        "Read live battery, CPU, memory or network status.",
    ),
    (
        "find_downloads",
        "desktop.downloads",
        "Find download filenames modified today, yesterday, or on a YYYY-MM-DD date.",
    ),
];
const BROWSER_TOOLS: &[(&str, &str, &str)] = &[
    (
        "browser_open",
        "new_page",
        "Open a URL in Browser. Returns a page ID.",
    ),
    (
        "browser_read",
        "take_snapshot",
        "Read text and headings from a Browser page ID.",
    ),
];

pub(crate) const TARGET_CHANGED: &str =
    "The open folder or document changed. Check the current target and try again.";

const REFUSED_ARGUMENTS: &str =
    "Invalid arguments: check each value against the function's parameters.";
pub(crate) const APP_TIMEOUT: &str = "The app refused: it did not answer in time. The action may still finish, so check before repeating it.";
pub(crate) const APP_GONE: &str = "The app closed before it answered. The action may have happened, so check before repeating it.";
pub(crate) const APP_CLOSED: &str = "The app refused: it is not running or not installed.";

/// Passes on what one of the project's own apps says about a refused call.
/// Other apps stay limited to the fixed messages.
fn app_reason(app: &str, error: &Value) -> Option<String> {
    let known = [
        "permission_required",
        "permission_denied",
        "schema_validation_failed",
        "invalid_app_result",
        "locked",
    ];
    if !app.starts_with(FIRST_PARTY_PREFIX)
        || error["code"]
            .as_str()
            .is_none_or(|code| known.contains(&code))
    {
        return None;
    }
    let message = error["message"].as_str()?;
    let line = message.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty() && line.len() <= 240 && !line.chars().any(char::is_control))
        .then(|| format!("{APP_SAID}{line}"))
}

fn center_result(reply: &Value) -> Result<Value> {
    if reply["isError"] == true {
        let error = reply["content"][0]["text"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .unwrap_or_default();
        return fail(match error["code"].as_str() {
            Some("permission_required") => "center-approval-pending",
            Some("permission_denied") => crate::runtime::ACTION_DECLINED,
            Some("invalid_arguments" | "invalid_value" | "invalid") => {
                "Invalid setting or tool arguments."
            }
            Some("schema_validation_failed") => REFUSED_ARGUMENTS,
            Some("deadline_exceeded" | "timeout") => APP_TIMEOUT,
            // The Center uses one code for an app that never got the call and one that did.
            Some("app_disconnected") => APP_GONE,
            Some("app_unavailable")
                if error["message"]
                    .as_str()
                    .is_some_and(|text| text.contains("before returning")) =>
            {
                APP_GONE
            }
            Some("app_unavailable" | "app_uninstalled") => APP_CLOSED,
            Some("document_changed" | "folder_changed") => TARGET_CHANGED,
            Some("unavailable") => crate::device::UNAVAILABLE,
            Some("locked") => crate::device::LOCKED,
            Some("no_backlight") => crate::device::NO_BACKLIGHT,
            Some("app") => crate::device::APP_UNAVAILABLE,
            Some("folder") => crate::device::FOLDER_UNAVAILABLE,
            Some("limit") => crate::device::TIMER_LIMIT,
            _ => CENTER_UNAVAILABLE,
        });
    }
    if let Some(result) = reply.get("structuredContent") {
        return Ok(result.clone());
    }
    reply["content"][0]["text"]
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .ok_or_else(|| ToolError(CENTER_UNAVAILABLE.into()))
}

async fn call_center(
    client: &StdioClient,
    app: &str,
    id: &str,
    arguments: Value,
    manifest: Option<&str>,
    require_once: bool,
    held: &dyn Fn() -> bool,
) -> Result<Value> {
    let mut request = json!({"name":"enzui_call","arguments":{
        "app_id":app, "function_id":id, "arguments":arguments,
    }});
    if require_once {
        request["arguments"]["require_once"] = json!(true);
    }
    if let Some(manifest) = manifest {
        request["arguments"]["expected_manifest"] = json!(manifest);
    }
    // Matches the MCP Center's longest call so the user has time to read the consent dialog.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        let reply = client.request("tools/call", request.clone()).await?;
        match center_result(&reply) {
            Err(error) if error.0 == "center-approval-pending" => {
                if tokio::time::Instant::now() >= deadline {
                    return fail(crate::runtime::ACTION_DECLINED);
                }
                tokio::time::sleep(Duration::from_millis(750)).await;
                // Asking again would run the call once the person has allowed it.
                if held() {
                    return fail(crate::receipt::NEW_MESSAGE);
                }
            }
            Err(error) => {
                let refused = reply["content"][0]["text"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .unwrap_or_default();
                return Err(match error.0.as_str() {
                    APP_TIMEOUT | APP_CLOSED | APP_GONE | REFUSED_ARGUMENTS => error,
                    known if app == SETTINGS_APP && known != CENTER_UNAVAILABLE => error,
                    _ => app_reason(app, &refused).map_or(error, ToolError),
                });
            }
            Ok(mut value) => return Ok(value["result"].take()),
        }
    }
}

#[test]
fn only_authenticated_center_routes_use_system_consent() {
    let mcp = Mcp::new(json!({})).unwrap();
    assert!(!mcp.uses_center("open_app"));
    assert!(!mcp.uses_center("enzui_call"));
    mcp.center_routes.borrow_mut().insert(
        "open_app".into(),
        CenterRoute {
            app_id: SETTINGS_APP.into(),
            function_id: "desktop.open".into(),
            manifest: None,
            one_of_required: Vec::new(),
            described: Described {
                description: String::new(),
                schema: json!({}),
                read_only: false,
            },
        },
    );
    assert!(mcp.uses_center("open_app"));
    assert!(!mcp.uses_center("custom_action"));
}

#[test]
fn app_tool_aliases_are_clean_and_non_stuttering() {
    assert_eq!(
        app_tool_alias("dev.enzim.Calendar", "create_event").as_deref(),
        Some("calendar_create_event")
    );
    assert_eq!(
        app_tool_alias("dev.enzim.Calendar", "calendar.list_events").as_deref(),
        Some("calendar_list_events")
    );
    assert_eq!(
        app_tool_alias("dev.enzim.TaskManager", "processes.list").as_deref(),
        Some("task_manager_processes_list")
    );
    assert_eq!(
        app_tool_alias("dev.enzim.Mail", "mail_search").as_deref(),
        Some("mail_search")
    );
}

#[test]
fn reserved_prefixes_and_builtins_cannot_be_claimed_by_app_tools() {
    for alias in [
        "computer_click",
        "computer_move",
        "computer_scroll",
        "computer_key",
        "computer_type",
        "mcp_custom_tool",
        "desktop_status",
        "enzui_call",
        "file_read",
        "bash",
        "screenshot",
    ] {
        assert!(is_reserved_tool_alias(alias), "expected {alias} reserved");
    }
    assert!(!is_reserved_tool_alias("calendar_create_event"));
    assert!(!is_reserved_tool_alias("com_acme_calendar_create_event"));
    // An app ending in ".Computer" with function "click" yields a reserved alias.
    let computer_alias = app_tool_alias("com.acme.Computer", "click").unwrap();
    assert_eq!(computer_alias, "computer_click");
    assert!(is_reserved_tool_alias(&computer_alias));
}

#[test]
fn slug_collisions_preserve_first_party_and_qualify_conflicting_apps() {
    let apps = vec![
        "com.acme.Calendar".to_owned(),
        "dev.enzim.Calendar".to_owned(),
        "com.acme.Notes".to_owned(),
        "org.other.Notes".to_owned(),
        "com.unique.Weather".to_owned(),
    ];
    let slugs = resolve_app_slugs(&apps);
    assert_eq!(slugs["dev.enzim.Calendar"], "calendar");
    assert_eq!(slugs["com.acme.Calendar"], "com_acme_calendar");
    assert_eq!(slugs["com.acme.Notes"], "com_acme_notes");
    assert_eq!(slugs["org.other.Notes"], "org_other_notes");
    assert_eq!(slugs["com.unique.Weather"], "weather");

    assert_eq!(
        app_tool_alias_for_slug(&slugs["dev.enzim.Calendar"], "create_event").as_deref(),
        Some("calendar_create_event")
    );
    assert_eq!(
        app_tool_alias_for_slug(&slugs["com.acme.Calendar"], "create_event").as_deref(),
        Some("com_acme_calendar_create_event")
    );
}

#[test]
fn app_calls_require_matching_inspection_in_the_current_turn() {
    let mcp = Mcp::new(json!({})).unwrap();
    let mut args =
        json!({"app_id":"dev.enzim.Calendar","function_id":"create_event","arguments":{}});
    let mut reply = json!({"app_id":"dev.enzim.Calendar","function":{"id":"list_events","input_schema":{"type":"object"}},"manifest":"version1"});
    assert!(mcp.remember_function(&args, &reply).is_err());
    assert!(mcp.inspected_route(&args).is_err());
    reply["function"]["id"] = json!("create_event");
    mcp.remember_function(&args, &reply).unwrap();
    args["expected_manifest"] = json!("forged");
    assert_eq!(mcp.inspected_route(&args).unwrap().2, "version1");
    args["app_id"] = json!("dev.enzim.Mail");
    assert!(mcp.inspected_route(&args).is_err());
    assert!(!mcp.has("enzui_call"));
    assert_eq!(
        app_schemas()
            .iter()
            .map(|s| s["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        APP_TOOLS
    );
}

#[test]
fn unavailable_settings_are_not_broker_outages() {
    let reply = json!({"isError":true,"content":[{"text":r#"{"code":"unavailable"}"#}]});
    assert_eq!(
        center_result(&reply).unwrap_err().0,
        crate::device::UNAVAILABLE
    );
}

#[test]
fn simplify_tool_schema_strips_one_of_and_validates_alternatives() {
    let raw = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["title", "date", "start"],
        "oneOf": [{"required": ["end"]}, {"required": ["duration_minutes"]}],
        "properties": {
            "title": {"type": "string"},
            "date": {"type": "string"},
            "start": {"type": "string"},
            "end": {"type": "string"},
            "duration_minutes": {"type": "integer"}
        }
    });
    let (cleaned, one_of) = simplify_tool_schema(&raw);
    assert!(cleaned.get("oneOf").is_none());
    assert_eq!(one_of, vec![vec!["end"], vec!["duration_minutes"]]);
    assert_eq!(
        check_one_of_required(
            &one_of,
            &json!({"title": "Josh", "date": "2026-12-21", "start": "17:00"})
        )
        .as_deref(),
        Some("Invalid arguments: provide exactly one of end or duration_minutes.")
    );
    assert!(
        check_one_of_required(
            &one_of,
            &json!({"title": "Josh", "date": "2026-12-21", "start": "17:00", "duration_minutes": 60})
        )
        .is_none()
    );
    assert!(
        check_one_of_required(
            &one_of,
            &json!({"title": "Josh", "date": "2026-12-21", "start": "17:00", "end": "18:00", "duration_minutes": 60})
        )
        .is_some()
    );
    assert!(cleaned.get("additionalProperties").is_none());
}

#[test]
fn simplify_tool_schema_strips_validation_metadata_and_compacts_descriptions() {
    let raw = json!({
        "type": "object",
        "additionalProperties": false,
        "title": "CreateEventArgs",
        "required": ["title"],
        "properties": {
            "title": {
                "type": "string",
                "minLength": 1,
                "maxLength": 200,
                "pattern": "^.+$",
                "description": "A very long parameter description that explains way more than sixty four bytes of detail for the model"
            },
            "duration_minutes": {
                "type": "integer",
                "minimum": 15,
                "maximum": 1440,
                "default": 60
            }
        }
    });
    let (cleaned, _) = simplify_tool_schema(&raw);
    assert!(cleaned.get("additionalProperties").is_none());
    assert!(cleaned.get("title").is_none());
    let title = &cleaned["properties"]["title"];
    assert_eq!(title["type"], "string");
    assert!(title.get("minLength").is_none());
    assert!(title.get("maxLength").is_none());
    assert!(title.get("pattern").is_none());
    assert!(
        title["description"].as_str().unwrap().ends_with("for the model")
    );
    let dur = &cleaned["properties"]["duration_minutes"];
    assert_eq!(dur["type"], "integer");
    assert!(dur.get("minimum").is_none());
    assert!(dur.get("maximum").is_none());
    assert!(dur.get("default").is_none());
}

#[test]
fn an_agent_program_gets_every_app_function_as_the_app_describes_it() {
    let long = "Adds an event to one of the user's calendars. ".repeat(6);
    let functions = (0..8)
        .map(|i| DiscoveredFunction {
            id: format!("fn_{i}"),
            title: String::new(),
            description: long.clone(),
            input_schema: json!({"type": "object", "additionalProperties": false,
                "oneOf": [{"required": ["end"]}, {"required": ["minutes"]}],
                "properties": {"end": {"type": "string"}, "minutes": {"type": "integer", "minimum": 5}}}),
            read_only: i == 0,
            manifest: Some("v1".into()),
        })
        .collect::<Vec<_>>();
    let catalog = (0..5)
        .map(|i| (format!("dev.enzim.App{i}"), functions.clone()))
        .collect::<Vec<_>>();
    let (direct, overflow, routes, _) = select_app_tools(&catalog, &HashSet::new());
    let mcp = Mcp::new(json!({})).unwrap();
    mcp.schemas.replace(direct);
    mcp.center_overflow_tools.replace(overflow);
    mcp.center_routes.replace(routes);

    let tools = mcp.listing();
    assert_eq!(tools.len(), 40);
    let tool = tools.iter().find(|tool| tool["name"] == "app0_fn_1").unwrap();
    assert_eq!(
        tool["description"],
        format!("{} Give exactly one of end or minutes.", long.trim())
    );
    assert_eq!(tool["inputSchema"]["properties"]["minutes"]["minimum"], 5);
    assert!(tool["inputSchema"].get("oneOf").is_none());
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
}

#[test]
fn a_description_keeps_whole_sentences_and_names_callable_tools() {
    let function = |id: &str| DiscoveredFunction {
        id: id.to_owned(),
        title: id.to_owned(),
        description: String::new(),
        input_schema: json!({}),
        read_only: false,
        manifest: None,
    };
    let text = own_names(
        "Moves a message to inbox or junk. Use delete_message for Trash.",
        &[function("move_message"), function("delete_message")],
        "mail",
    );
    assert_eq!(
        text,
        "Moves a message to inbox or junk. Use mail_delete_message for Trash."
    );
    assert_eq!(whole_sentences(&text, 90), text);
    assert_eq!(
        whole_sentences(&text, 60),
        "Moves a message to inbox or junk."
    );
    assert_eq!(
        whole_sentences(&text, 20),
        "Moves a message to inbox or junk."
    );
    assert_eq!(
        whole_sentences("Find files, e.g. pdf. More.", 21),
        "Find files, e.g. pdf."
    );
}

#[test]
fn round_robin_selection_gives_every_app_core_tools_and_boost_is_additive() {
    let make_func = |id: &str| DiscoveredFunction {
        id: id.to_owned(),
        title: id.to_owned(),
        description: format!("Function {id} with a reasonably descriptive sentence that is well under or over the ninety six byte compaction threshold for testing."),
        input_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        read_only: false,
        manifest: Some("v1".to_owned()),
    };
    // 10 apps x 5 functions = 50 total (> MAX_DIRECT_APP_FUNCTIONS).
    let apps = [
        "dev.enzim.Calendar",
        "dev.enzim.Clock",
        "dev.enzim.Files",
        "dev.enzim.Mail",
        "dev.enzim.Maps",
        "dev.enzim.Messages",
        "dev.enzim.Music",
        "dev.enzim.Photos",
        "dev.enzim.Text",
        "dev.enzim.Weather",
    ];
    let catalog: Vec<(String, Vec<DiscoveredFunction>)> = apps
        .iter()
        .map(|app| {
            (
                (*app).to_owned(),
                (1..=5).map(|i| make_func(&format!("fn_{i}"))).collect(),
            )
        })
        .collect();
    let (direct, overflow_tools, routes, overflow) = select_app_tools(&catalog, &HashSet::new());
    assert!(overflow);
    assert_eq!(direct.len(), MAX_DIRECT_APP_FUNCTIONS);
    assert_eq!(overflow_tools.len(), 50 - MAX_DIRECT_APP_FUNCTIONS);
    assert_eq!(routes.len(), 50);
    // Every app must have at least 3 direct functions in round-robin order.
    for slug in [
        "calendar", "clock", "files", "mail", "maps", "messages", "music", "photos", "text",
        "weather",
    ] {
        let count = direct
            .iter()
            .filter(|s| s["function"]["name"].as_str().unwrap().starts_with(slug))
            .count();
        assert!(count >= 3, "app {slug} only got {count} direct tools");
    }
    // Every advertised description is compacted to whole sentences.
    for schema in &direct {
        assert!(
            schema["function"]["description"].as_str().unwrap().len() <= 2 * MAX_TOOL_DESCRIPTION_BYTES
        );
    }
    // Additive keyword boost adds matching app's overflow tools without removing baseline tools.
    let mcp = Mcp::new(json!({})).unwrap();
    mcp.center_overflow_tools.replace(overflow_tools);
    let weather_boost = mcp.boosted_center_schemas("What is the weather forecast tomorrow?", None);
    assert!(!weather_boost.is_empty());
    assert!(weather_boost.len() <= MAX_BOOST_APP_FUNCTIONS);
    assert!(
        weather_boost
            .iter()
            .all(|s| s["function"]["name"].as_str().unwrap().starts_with("weather_"))
    );
    assert!(mcp.boosted_center_schemas("Hello there!", None).is_empty());
    let follow_up = mcp.boosted_center_schemas("Make it warmer", Some("weather_fn_1"));
    assert_eq!(follow_up, weather_boost);
}

#[test]
fn refused_app_calls_say_what_to_correct() {
    let schema = json!({
        "properties": {
            "query": {"type": "string", "minLength": 1},
            "limit": {"type": "integer", "maximum": 20},
            "place": {"type": "string"},
            "box": {"type": "string", "enum": ["inbox", "sent"]}
        },
        "required": ["query"]
    });
    let mut arguments = json!({"query": "", "limit": 100, "place": "", "box": ""});
    fit_arguments(&schema, &mut arguments);
    assert_eq!(arguments, json!({"query": "", "limit": 20, "place": ""}));
    assert_eq!(
        argument_problems(&schema, &json!({"limit": "9", "box": "spam"})),
        "Invalid arguments: query is missing; box must be one of \"inbox\", \"sent\"; limit must be of type integer."
    );
    let event = json!({"properties": {
        "date": {"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$"},
        "start": {"type": "string", "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$"},
        "minutes": {"type": "integer", "minimum": 15}
    }});
    assert_eq!(
        argument_problems(&event, &json!({"date": "2027-11-02", "minutes": 5, "start": "2027-11-02 15:40"})),
        "Invalid arguments: minutes must be at least 15; start must be written as HH:MM in 24-hour time."
    );
    let error = json!({"code": "not_found", "message": "No such\nfile."});
    assert_eq!(
        app_reason("dev.enzim.Files", &error).unwrap(),
        "The app refused: No such file."
    );
    assert!(app_reason("com.example.Files", &error).is_none());
}
