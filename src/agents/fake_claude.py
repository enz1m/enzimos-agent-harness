#!/usr/bin/python3
"""Speaks the Claude Code stream-json messages the tests need."""
import json, os, socket, subprocess, sys, time, uuid

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "signed-out")
log = open(os.path.join(HERE, "log"), "a")


def note(entry):
    log.write(json.dumps(entry) + "\n")
    log.flush()


args = sys.argv[1:]
if "--version" in args:
    print("2.1.300 (Claude Code)")
    sys.exit()
if args[:1] == ["auth"]:
    if args[1] == "status":
        out = os.path.exists(OUT)
        print(json.dumps({"loggedIn": not out, "authMethod": "none" if out else "claude.ai"}))
        sys.exit(1 if out else 0)
    if args[1] == "logout":
        open(OUT, "w").close()
        sys.exit()
    note({"method": "login", "params": args[2:]})
    back = "http%3A%2F%2Flocalhost%3A4545%2Fcallback"
    subprocess.run([os.environ["BROWSER"], "https://claude.ai/oauth/authorize?code=true&redirect_uri=" + back])
    time.sleep(1)
    os.remove(OUT)
    sys.exit()
note({"method": "start", "params": args})
options = dict(arg[2:].split("=", 1) for arg in args if arg.startswith("--") and "=" in arg)
session = options.get("session-id") or options.get("resume")
known = os.path.join(HERE, "conversations")
if "resume" in options and options["resume"] not in (open(known).read() if os.path.exists(known) else ""):
    print("No conversation found with session ID", file=sys.stderr)
    sys.exit(1)
if "no-session-persistence" not in " ".join(args):
    open(os.path.join(HERE, "pid"), "w").write(str(os.getpid()))
servers, waiting, unread, running = {}, {}, [], [False]


def send(message):
    sys.stdout.write(json.dumps({"session_id": session, "uuid": str(uuid.uuid4()), **message}) + "\n")
    sys.stdout.flush()


def delta(kind, key, text):
    send({"type": "stream_event", "parent_tool_use_id": None,
          "event": {"type": "content_block_delta", "index": 0, "delta": {"type": kind, key: text}}})


def assistant(block, **more):
    send({"type": "assistant", "parent_tool_use_id": None, "message": {"role": "assistant", "content": [block]}, **more})


def say(text):
    for part in (text[:5], text[5:]):
        delta("text_delta", "text", part)
    assistant({"type": "text", "text": text})


def end(**more):
    running[0] = False
    send({"type": "result", "subtype": "success", "is_error": False, "result": "", "usage": {"output_tokens": 7},
          "user_message_uuids": list(unread), **more})
    unread.clear()


def fail(kind, status, text):
    assistant({"type": "text", "text": text}, error=kind)
    end(is_error=True, api_error_status=status, result=text)


def use(name, input, reason=None, **more):
    assistant({"type": "tool_use", "id": "call-1", "name": name, "input": input})
    waiting["ask-1"] = True
    send({"type": "control_request", "request_id": "ask-1", "request": {
        "subtype": "can_use_tool", "tool_name": name, "input": input, "tool_use_id": "call-1", **more}})


def hooked(folder, command):
    waiting["hook-1"] = command
    send({"type": "control_request", "request_id": "hook-1", "request": {
        "subtype": "hook_callback", "callback_id": "private", "tool_use_id": "call-1", "input": {
            "tool_name": "Bash", "tool_input": {"command": command}, "tool_use_id": "call-1", "cwd": folder}}})


def tools():
    server = servers["enzimos"]
    found = []
    for name, token in (("stranger", "wrong"), ("unknown", server["env"]["ENZIMOS_AGENT_BRIDGE"])):
        peer = socket.socket(socket.AF_UNIX)
        peer.connect(os.environ.get("BRIDGE_SOCKET") or server["args"][1])
        stream = peer.makefile("rw")
        try:
            stream.write(json.dumps({"token": token}) + "\n")
            stream.write(json.dumps({"id": 1, "method": "tools/call", "params": {"name": "no_such_tool", "arguments": {}}}) + "\n")
            stream.flush()
            line = stream.readline()
        except OSError:
            line = ""
        found.append(f"{name}: " + ("error" if line and json.loads(line)["result"]["isError"] else "refused"))
    say(", ".join(found))
    end()


def turn(prompt):
    running[0] = True
    open(known, "a").write(session + "\n")
    send({"type": "system", "subtype": "init", "tools": [f"mcp__{name}__status" for name in servers]})
    if prompt == "command":
        use("Bash", {"command": "touch made"})
    elif prompt == "moved":
        hooked(os.path.expanduser("~/.ssh"), "cat id")
    elif prompt.startswith("run "):
        use("Bash", {"command": prompt[4:], "description": str(uuid.uuid4())})
    elif prompt == "dangerous":
        use("Bash", {"command": "rm -rf ~"})
    elif prompt.startswith("write "):
        use("Write", {"file_path": prompt[6:], "content": "x"})
    elif prompt == "late":
        say("You said late")
        end()
        time.sleep(0.3)
        assistant({"type": "tool_use", "id": "call-1", "name": "Bash", "input": {"command": "ls"}})
    elif prompt == "limit":
        send({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": 1900000000}})
        fail("rate_limit", 429, "You've hit your limit")
    elif prompt == "broken":
        fail("unknown", 400, "The request was refused.")
    elif prompt == "expired":
        fail("authentication_failed", 401, "Please run /login")
    elif prompt == "stuck":
        while True:
            send({"type": "system", "subtype": "api_retry", "attempt": 1, "max_retries": 10})
            time.sleep(0.1)
    elif prompt == "crash":
        os._exit(1)
    elif prompt == "tools":
        tools()
    elif prompt in ("wait", "steerable"):
        child = subprocess.Popen(["sleep", "600"])
        open(os.path.join(HERE, "child"), "w").write(str(child.pid))
        delta("text_delta", "text", "Working")
    else:
        delta("thinking_delta", "thinking", "Thinking it ")
        delta("thinking_delta", "thinking", "over")
        assistant({"type": "thinking", "thinking": "Thinking it over"})
        say("You said " + prompt.rsplit("\n", 1)[-1])
        end()


USAGE = {"rate_limits": {"five_hour": {"utilization": 100, "resets_at": "2030-03-17T17:46:40Z"},
                         "seven_day": {"utilization": 40, "resets_at": None}}}
READY = {"account": {"email": "person@example.com", "subscriptionType": "Claude Pro"}, "models": [
    {"value": "default", "resolvedModel": "claude-m-1", "displayName": "Default"},
    {"value": "m-1", "resolvedModel": "claude-m-1", "displayName": "M 1", "supportsEffort": True,
     "supportedEffortLevels": ["low", "high"]}]}
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "control_request":
        request = message["request"]
        kind = request["subtype"]
        note({"method": kind, "params": request})
        answer = {}
        if kind == "initialize":
            answer = READY
        elif kind == "get_usage":
            answer = USAGE
        elif kind == "mcp_set_servers":
            servers.update(request["servers"])
        send({"type": "control_response",
              "response": {"subtype": "success", "request_id": message["request_id"], "response": answer}})
        # Claude waits for its open requests before it ends an interrupted turn.
        if kind == "interrupt" and running[0] and not waiting:
            end(subtype="error_during_execution", is_error=True, terminal_reason="aborted_streaming")
    elif message["type"] == "control_response":
        answer = message["response"]
        reply = answer.get("response") or {}
        command = waiting.pop(answer["request_id"])
        if answer["request_id"] == "hook-1":
            use("Bash", {"command": command})
            continue
        note({"method": "answer", "params": reply})
        if reply.get("interrupt"):
            end(subtype="error_during_execution", is_error=True, terminal_reason="aborted_tools")
            continue
        allowed = reply.get("behavior") == "allow"
        send({"type": "user", "parent_tool_use_id": None, "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "call-1", "is_error": not allowed,
             "content": "" if allowed else reply.get("message", "")}]}})
        say("Done.")
        end()
    elif message["type"] == "user":
        note({"method": "user", "params": message})
        unread.append(message["uuid"])
        prompt = message["message"]["content"][-1]["text"]
        if running[0]:
            say("Steered: " + prompt)
            end()
        else:
            turn(prompt)
