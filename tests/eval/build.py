"""Compile a disposable copy with all tool dispatch replaced by fixture IPC."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

here = Path(__file__).resolve().parent
source = Path(sys.argv[1]).resolve()
target = Path(os.environ.get("CARGO_TARGET_DIR", source / "target")).resolve() / "desktop-eval"
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copy(source / name, root)
    shutil.copytree(source / "src", root / "src")
    runtime = root / "src/runtime.rs"
    text = runtime.read_text()
    start = text.index("    let arguments = match arguments {", text.index("async fn invoke("))
    end = text.index("\n}", start)
    mcp_src = (root / "src/mcp.rs").read_text()
    has_center_route = "struct CenterRoute" in mcp_src
    has_select_app_tools = "fn select_app_tools(" in mcp_src
    one_of_guard = (
        """
    if let Some(mcp) = mcp
        && let Some(msg) = mcp.check_fixture_one_of(name, &arguments)
    {
        return Err(ToolError(msg));
    }"""
        if has_center_route
        else ""
    )
    text = (
        text[:start]
        + one_of_guard
        + """
    let reply = exchange(json!({"invoke":name,"args":arguments}));
    if reply["declined"] == true { return fail(ACTION_DECLINED); }
    if reply["error"] == true { return fail("invalid fixture arguments"); }
    Ok(reply["result"].clone())"""
        + text[end:]
    )
    text = text.replace(
        'chrono::Local::now().format("%A, %Y-%m-%d").to_string()',
        'std::env::var("EVAL_DATE").ok().and_then(|day| day.parse::<chrono::NaiveDate>().ok())'
        '.unwrap_or_else(|| chrono::Local::now().date_naive()).format("%A, %Y-%m-%d").to_string()',
    )
    runtime.write_text(text + (here / "driver.rs").read_text())
    with (root / "src/mcp.rs").open("a") as out:
        if has_center_route and has_select_app_tools:
            fixture = """
impl Mcp {
    pub(crate) fn fixture_tools(&self, tools: &Value) {
        for tool in tools.as_array().unwrap() {
            let mut tool = tool.clone();
            let name = tool["function"]["name"].as_str().unwrap().to_owned();
            if let Some((_, _, description)) = CENTER_TOOLS.iter().find(|t| t.0 == name) {
                tool["function"]["description"] = json!(description);
            }
            let (params, one_of_required) = simplify_tool_schema(&tool["function"]["parameters"]);
            tool["function"]["parameters"] = params;
            self.center_routes.borrow_mut().insert(
                name,
                CenterRoute {
                    app_id: "fixture".into(),
                    function_id: "fixture".into(),
                    manifest: None,
                    one_of_required,
                },
            );
            self.schemas.borrow_mut().push(tool);
        }
    }

    pub(crate) fn fixture_catalog(&self, catalog: &Value) {
        let mut schemas = Vec::new();
        let mut routes = BTreeMap::new();
        if let Some(settings) = catalog["settings"].as_array() {
            for tool in settings {
                let mut tool = tool.clone();
                let name = tool["function"]["name"].as_str().unwrap().to_owned();
                if let Some((_, _, description)) = CENTER_TOOLS.iter().find(|t| t.0 == name) {
                    tool["function"]["description"] = json!(description);
                }
                let (params, one_of_required) = simplify_tool_schema(&tool["function"]["parameters"]);
                tool["function"]["parameters"] = params;
                routes.insert(
                    name,
                    CenterRoute {
                        app_id: SETTINGS_APP.into(),
                        function_id: "fixture".into(),
                        manifest: None,
                        one_of_required,
                    },
                );
                schemas.push(tool);
            }
        }
        let mut app_catalog = Vec::new();
        if let Some(apps) = catalog["apps"].as_array() {
            for app in apps {
                let app_id = app["app_id"].as_str().unwrap().to_owned();
                let mut functions = Vec::new();
                for f in app["functions"].as_array().into_iter().flatten() {
                    functions.push(DiscoveredFunction {
                        id: f["id"].as_str().unwrap().to_owned(),
                        title: f["title"].as_str().unwrap_or_default().to_owned(),
                        description: f["description"].as_str().unwrap_or_default().to_owned(),
                        input_schema: f["input_schema"].clone(),
                        manifest: Some("fixture".to_owned()),
                    });
                }
                app_catalog.push((app_id, functions));
            }
        }
        let existing: HashSet<String> = routes.keys().cloned().collect();
        let (direct_schemas, overflow_tools, app_routes, overflow) =
            select_app_tools(&app_catalog, &existing);
        schemas.extend(direct_schemas);
        routes.extend(app_routes);
        schemas.extend(app_schemas());
        self.schemas.borrow_mut().extend(schemas);
        self.center_routes.replace(routes);
        self.center_overflow_tools.replace(overflow_tools);
        self.center_overflow.set(overflow);
    }

    pub(crate) fn check_fixture_one_of(&self, alias: &str, arguments: &Value) -> Option<String> {
        let route = self.center_routes.borrow().get(alias).cloned()?;
        check_one_of_required(&route.one_of_required, arguments)
    }
}
"""
            if "struct Described" in mcp_src:
                fixture = fixture.replace(
                    "CenterRoute {",
                    """CenterRoute {
                        described: Described {
                            description: tool["function"]["description"].as_str().unwrap_or_default().into(),
                            schema: tool["function"]["parameters"].clone(),
                            read_only: reads_only(&tool["function"]),
                        },""",
                ).replace("DiscoveredFunction {", "DiscoveredFunction { read_only: reads_only(f),")
            out.write(fixture)
        elif has_center_route:
            out.write("""
impl Mcp {
    pub(crate) fn fixture_tools(&self, tools: &Value) {
        for tool in tools.as_array().unwrap() {
            let mut tool = tool.clone();
            let name = tool["function"]["name"].as_str().unwrap().to_owned();
            if let Some((_, _, description)) = CENTER_TOOLS.iter().find(|t| t.0 == name) {
                tool["function"]["description"] = json!(description);
            }
            let (params, one_of_required) = simplify_tool_schema(&tool["function"]["parameters"]);
            tool["function"]["parameters"] = params;
            self.center_routes.borrow_mut().insert(
                name,
                CenterRoute {
                    app_id: "fixture".into(),
                    function_id: "fixture".into(),
                    manifest: None,
                    one_of_required,
                },
            );
            self.schemas.borrow_mut().push(tool);
        }
    }

    pub(crate) fn fixture_catalog(&self, catalog: &Value) {
        let mut schemas = Vec::new();
        let mut routes = BTreeMap::new();
        if let Some(settings) = catalog["settings"].as_array() {
            for tool in settings {
                let mut tool = tool.clone();
                let name = tool["function"]["name"].as_str().unwrap().to_owned();
                if let Some((_, _, description)) = CENTER_TOOLS.iter().find(|t| t.0 == name) {
                    tool["function"]["description"] = json!(description);
                }
                let (params, one_of_required) = simplify_tool_schema(&tool["function"]["parameters"]);
                tool["function"]["parameters"] = params;
                routes.insert(
                    name,
                    CenterRoute {
                        app_id: SETTINGS_APP.into(),
                        function_id: "fixture".into(),
                        manifest: None,
                        one_of_required,
                    },
                );
                schemas.push(tool);
            }
        }
        let mut apps: Vec<(String, Vec<Value>)> = catalog["apps"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| {
                (
                    a["app_id"].as_str().unwrap().to_owned(),
                    a["functions"].as_array().cloned().unwrap_or_default(),
                )
            })
            .collect();
        apps.sort_by(|(a, _), (b, _)| {
            (!a.starts_with(FIRST_PARTY_PREFIX))
                .cmp(&(!b.starts_with(FIRST_PARTY_PREFIX)))
                .then_with(|| a.cmp(b))
        });
        let app_ids: Vec<String> = apps.iter().map(|(id, _)| id.clone()).collect();
        let slugs = resolve_app_slugs(&app_ids);
        let mut direct_app_functions = 0usize;
        let mut overflow = false;
        for (app_id, mut funcs) in apps {
            if direct_app_functions >= MAX_DIRECT_APP_FUNCTIONS {
                overflow = true;
                break;
            }
            let slug = slugs.get(&app_id).map_or("", String::as_str);
            funcs.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
            if funcs.len() > MAX_FUNCTIONS_PER_APP {
                overflow = true;
            }
            for f in funcs.into_iter().take(MAX_FUNCTIONS_PER_APP) {
                if direct_app_functions >= MAX_DIRECT_APP_FUNCTIONS {
                    overflow = true;
                    break;
                }
                let func_id = f["id"].as_str().unwrap().to_owned();
                let Some(alias) = app_tool_alias_for_slug(slug, &func_id) else {
                    overflow = true;
                    continue;
                };
                if routes.contains_key(&alias) || is_reserved_tool_alias(&alias) {
                    overflow = true;
                    continue;
                }
                let raw_desc = f["description"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| f["title"].as_str())
                    .unwrap_or("");
                let description = sanitize_description(raw_desc, 300);
                let (parameters, one_of_required) = simplify_tool_schema(&f["input_schema"]);
                schemas.push(json!({"type": "function", "function": {
                    "name": alias,
                    "description": description,
                    "parameters": parameters,
                }}));
                routes.insert(
                    alias,
                    CenterRoute {
                        app_id: app_id.clone(),
                        function_id: func_id,
                        manifest: Some("fixture".to_owned()),
                        one_of_required,
                    },
                );
                direct_app_functions += 1;
            }
        }
        schemas.extend(app_schemas());
        self.schemas.borrow_mut().extend(schemas);
        self.center_routes.replace(routes);
        self.center_overflow.set(overflow);
    }

    pub(crate) fn check_fixture_one_of(&self, alias: &str, arguments: &Value) -> Option<String> {
        let route = self.center_routes.borrow().get(alias).cloned()?;
        check_one_of_required(&route.one_of_required, arguments)
    }
}
""")
        else:
            out.write("""
impl Mcp {
    pub(crate) fn fixture_tools(&self, tools: &Value) {
        for tool in tools.as_array().unwrap() {
            let mut tool = tool.clone();
            let name = tool["function"]["name"].as_str().unwrap().to_owned();
            if let Some((_, _, description)) = CENTER_TOOLS.iter().find(|t| t.0 == name) {
                tool["function"]["description"] = json!(description);
            }
            self.center_routes.borrow_mut().insert(name, ("fixture", "fixture"));
            self.schemas.borrow_mut().push(tool);
        }
    }
}
""")
    cmd = [
        "cargo",
        "test",
        "--lib",
        "--no-run",
        "--message-format=json",
        "--target-dir",
        str(target),
    ]
    build = subprocess.run(cmd, check=False, cwd=root, text=True, stdout=subprocess.PIPE)
    binary = None
    for line in build.stdout.splitlines():
        obj = json.loads(line)
        if obj.get("reason") == "compiler-message" and obj["message"]["level"] == "error":
            print(obj["message"]["rendered"], file=sys.stderr)
        if obj.get("executable"):
            binary = obj["executable"]
    build.check_returncode()
    if not binary:
        raise RuntimeError("no test binary")
    shutil.copy(binary, sys.argv[2])
