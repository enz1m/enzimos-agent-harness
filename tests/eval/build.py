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
    runtime.write_text(text + (here / "driver.rs").read_text())
    with (root / "src/mcp.rs").open("a") as out:
        if has_center_route:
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
