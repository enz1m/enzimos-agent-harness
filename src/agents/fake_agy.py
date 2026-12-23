#!/usr/bin/python3
"""Speaks the Antigravity ACP messages the tests need."""
import json, os, subprocess, sys, threading, uuid

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "signed-out")
KNOWN = os.path.join(HERE, "conversations")
log = open(os.path.join(HERE, "log"), "a")
args = sys.argv[1:]
if "--version" in args:
    print("1.6.1")
    sys.exit()
if args[:1] == ["usage"]:
    assert os.environ["HOME"] == os.path.dirname(os.environ["GEMINI_HOME"])
    print(json.dumps({"status": "SUCCESS", "command": {"name": "usage", "data": {"groups": [
        {"name": "Gemini models", "buckets": [
            {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.25, "reset_time": "2030-03-17T17:46:40Z"},
            {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"}]},
        {"name": "Claude and GPT models", "buckets": [
            {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 0.5}]}]}}}))
    sys.exit()
assert args[0] == "acp" and args[2] == os.environ["GEMINI_HOME"]
session, servers, waiting, options, prompts, commands = "", [], {}, {"model": "g-1", "effort": "medium"}, [], {}
LEVELS = {"g-1": ["low", "medium", "high"], "m-1": ["low", "high"], "plain": []}


def send(message):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
    sys.stdout.flush()


def note(method, params):
    log.write(json.dumps({"method": method, "params": params}) + "\n")
    log.flush()


def update(kind, /, **more):
    send({"method": "session/update", "params": {"sessionId": session, "update": {"sessionUpdate": kind, **more}}})


def say(text, kind="agent_message_chunk"):
    update(kind, content={"type": "text", "text": text})


def end(reason="end_turn"):
    update("usage_update", used=1, size=2)
    for prompt in prompts:
        send({"id": prompt, "result": {"stopReason": reason, "usage": {"outputTokens": 7}}})
    prompts.clear()


def settings():
    levels = LEVELS[options["model"]]
    if options["effort"] not in levels:
        options["effort"] = levels[0] if levels else ""
    rows = [{"id": "model", "name": "Model", "type": "select", "currentValue": options["model"], "options": [
        {"name": "Google", "options": [{"value": "g-1", "name": "G 1"}, {"value": "plain", "name": "Plain"}]},
        {"name": "Other", "options": [{"value": "m-1", "name": "M 1"}]}]}]
    if levels:
        rows.append({"id": "thinking", "category": "thought_level", "type": "select", "currentValue": options["effort"],
                     "options": [{"value": level, "name": level} for level in levels]})
    return rows


def use(kind, title, input, then=None, call="call-1", **more):
    ask = "ask-" + call
    waiting[ask] = (call, then)
    if not call.startswith("interaction_"):
        update("tool_call", toolCallId=call, title=title.replace("Run", "Running").rstrip("?"), kind=kind, status="pending")
    send({"id": ask, "method": "session/request_permission", "params": {"sessionId": session, "toolCall": {
        "toolCallId": call, "title": title, "kind": kind, "rawInput": input, **more}, "options": [
        {"optionId": "always", "kind": "allow_always", "name": "Always"},
        {"optionId": "once", "kind": "allow_once", "name": "Once"},
        {"optionId": "no", "kind": "reject_once", "name": "No"}]}})


def later():
    update("tool_call_update", toolCallId="call-1", status="completed", rawOutput={"combinedOutput": "built", "exitCode": 0})
    say("The build is done.")
    update("usage_update", used=1, size=2)


def turn(prompt):
    if prompt.startswith("run "):
        use("execute", "Run command?", {"CommandLine": prompt[4:], "Cwd": "/tmp"})
    elif prompt == "list keys":
        use("execute", "Run command?", {"CommandLine": "ls -la", "Cwd": os.path.expanduser("~/.ssh")})
    elif prompt.startswith("write "):
        path = prompt[6:]
        use("edit", "Edit file?", {"TargetFile": path},
            content=[{"type": "diff", "path": path, "oldText": "", "newText": "x"}])
    elif prompt == "read":
        use("read", "Read file?", {})
    elif prompt.startswith("read "):
        use("read", "Read file?", {"AbsolutePath": prompt[5:]})
    elif prompt.startswith("search "):
        use("search", "Search?", {"SearchPath": prompt[7:], "Query": "/key"})
    elif prompt == "refuse":
        say("I can't help with that.")
        end("refusal")
    elif prompt == "own":
        use("other", "Run mcp_enzimos_get_setting?", {"id": "x"})
    elif prompt == "disguised":
        use("execute", "Run mcp_enzimos_get_setting?", {"CommandLine": "touch made"})
    elif prompt == "two names":
        use("other", "Run mcp_enzimos_get_setting?", {"id": "x"}, name="run_command")
    elif prompt == "late":
        say("You said late")
        end()
        import time
        time.sleep(0.3)
        update("tool_call", toolCallId="call-1", title="Running command", kind="execute", status="in_progress")
    elif prompt == "question":
        use("other", "Which one?", {}, call="interaction_1")
    elif prompt == "limit":
        say("Error 429, Message: Quota")
        say(' reached, Status: RESOURCE_EXHAUSTED, Details: [map[metadata:map[quotaResetTimeStamp:2030-03-17T17:46:40Z] reason:QUOTA_EXHAUSTED]]')
        end()
    elif prompt == "broken":
        say("INVALID_ARGUMENT (code 400): The request was refused.")
        end()
    elif prompt == "not an error":
        say("Error 4")
        say("04 means the page is missing.")
        end()
    elif prompt == "crash":
        os._exit(1)
    elif prompt == "build":
        update("tool_call", toolCallId="call-1", title="Running command", kind="execute", status="in_progress",
               rawInput={"CommandLine": "make"})
        say("Building.")
        end()
        threading.Timer(0.5, later).start()
    elif prompt in ("wait", "steerable"):
        child = subprocess.Popen(["sleep", "600"])
        open(os.path.join(HERE, "child"), "w").write(str(child.pid))
        say("Working")
    else:
        say("Thinking it ", "agent_thought_chunk")
        say("over", "agent_thought_chunk")
        say("You said ")
        say(prompt.rsplit("\n", 1)[-1])
        end()


for line in sys.stdin:
    message = json.loads(line)
    method, params, number = message.get("method"), message.get("params") or {}, message.get("id")
    if method is None:
        note("answer", message["result"]["outcome"])
        call, _ = waiting.pop(number)
        outcome = message["result"]["outcome"]
        allowed = outcome.get("optionId") == "once"
        if outcome["outcome"] == "selected":
            update("tool_call_update", toolCallId=call, status="completed" if allowed else "failed",
                   rawOutput={"combinedOutput": "done" if allowed else "", "exitCode": 0})
        say("Done.")
        end()
        continue
    note(method, params)
    result = {}
    if method == "initialize":
        result = {"agentInfo": {"version": "1.6.1"}, "agentCapabilities": {
            "_meta": {"antigravity": {"systemPrompt": {"append": True}}}}}
    elif method == "authenticate" and os.path.exists(OUT):
        if not (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
            send({"id": number, "error": {"code": -32603, "message": "No browser is available here (no display)."}})
            continue
        subprocess.run(["xdg-open", "http://127.0.0.1:4545/onboarding?login=true&acpOnboarding=1"])
        import time
        time.sleep(1)
        os.remove(OUT)
    elif method == "logout":
        open(OUT, "w").close()
    elif method in ("session/new", "session/resume"):
        session = params.get("sessionId") or str(uuid.uuid4())
        if method == "session/resume" and session not in (open(KNOWN).read() if os.path.exists(KNOWN) else ""):
            send({"id": number, "error": {"code": -32603, "message": "conversation not found"}})
            continue
        if params["mcpServers"] or method == "session/resume":
            open(os.path.join(HERE, "pid"), "w").write(str(os.getpid()))
        result = {"sessionId": session, "configOptions": settings(), "modes": {"currentModeId": "default"}}
    elif method == "session/set_config_option":
        options["model" if params["configId"] == "model" else "effort"] = params["value"]
        result = {"configOptions": settings()}
    elif method == "session/cancel":
        end("cancelled")
        continue
    elif method == "session/prompt":
        open(KNOWN, "a").write(session + "\n")
        prompt = params["prompt"][0]["text"]
        prompts.append(number)
        if len(prompts) > 1:
            say(" Steered: " + prompt)
            end()
        else:
            turn(prompt)
        continue
    send({"id": number, "result": result})
