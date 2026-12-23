#!/usr/bin/python3
"""Speaks the Codex app-server messages the tests need."""
import json, os, socket, subprocess, sys, threading, time

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "signed-out")
if "--version" in sys.argv:
    print("codex-cli 0.170.0")
    sys.exit()
with open(os.path.join(HERE, "pid"), "w") as f:
    f.write(str(os.getpid()))
log = open(os.path.join(HERE, "log"), "a")
threads, turns, waiting, config = [0], [0], {}, {}


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def counter(name):
    path = os.path.join(HERE, name)
    n = int(open(path).read()) + 1 if os.path.exists(path) else 1
    open(path, "w").write(str(n))
    return n


def note(method, thread, **params):
    send({"method": method, "params": {"threadId": thread, **params}})


def say(thread, turn, text, done=True):
    for part in (text[:5], text[5:]):
        note("item/agentMessage/delta", thread, turnId=turn, itemId="msg", delta=part)
    if done:
        note("item/completed", thread, turnId=turn, item={"type": "agentMessage", "id": "msg", "text": text})


def end(thread, turn, status="completed", error=None):
    note("turn/completed", thread, turn={"id": turn, "status": status, "items": [], "error": error})


def fail(thread, turn, message, info):
    end(thread, turn, "failed", {"message": "unexpected status", "additionalDetails": message, "codexErrorInfo": info})


def tools(thread, turn):
    server = config["mcp_servers.enzimos"]
    path = os.environ.get("BRIDGE_SOCKET") or server["args"][1]
    found = []
    for name, token in (("stranger", "wrong"), ("unknown", server["env"]["ENZIMOS_AGENT_BRIDGE"])):
        peer = socket.socket(socket.AF_UNIX)
        peer.connect(path)
        stream = peer.makefile("rw")
        try:
            stream.write(json.dumps({"token": token}) + "\n")
            stream.write(json.dumps({"id": 1, "method": "tools/call", "params": {"name": "no_such_tool", "arguments": {}}}) + "\n")
            stream.flush()
            line = stream.readline()
        except OSError:
            line = ""
        found.append(f"{name}: " + ("error" if line and json.loads(line)["result"]["isError"] else "refused"))
    say(thread, turn, ", ".join(found))
    end(thread, turn)


def turn(thread, prompt):
    id = f"turn-{counter('turns')}"
    note("turn/started", thread, turn={"id": id, "status": "inProgress", "items": []})
    if prompt in ("command", "dangerous") or (prompt or "").startswith("run "):
        command = {"command": "touch made", "dangerous": "rm -rf ~"}.get(prompt, prompt[4:])
        item = {"type": "commandExecution", "id": "cmd", "command": f"/bin/bash -lc '{command}'", "cwd": "/",
                "commandActions": [{"type": "unknown", "command": command}], "status": "inProgress"}
        note("item/started", thread, turnId=id, item=item)
        waiting[900] = (thread, id, item)
        send({"id": 900, "method": "item/commandExecution/requestApproval", "params": {
            "threadId": thread, "turnId": id, "itemId": "cmd", "command": command, "cwd": "/", "startedAtMs": 0}})
    elif (prompt or "").startswith("edit "):
        item = {"type": "fileChange", "id": "patch", "status": "inProgress",
                "changes": [{"path": path, "kind": {"type": "update"}, "diff": "x"} for path in prompt[5:].split(" ")]}
        note("item/started", thread, turnId=id, item=item)
        waiting[900] = (thread, id, item)
        send({"id": 900, "method": "item/fileChange/requestApproval", "params": {"threadId": thread, "turnId": id, "itemId": "patch"}})
    elif (prompt or "").startswith("reach "):
        waiting[900] = (thread, id, {"type": "none", "id": "none"})
        send({"id": 900, "method": "item/permissions/requestApproval", "params": {"threadId": thread, "turnId": id,
            "itemId": "none", "permissions": {"fileSystem": {"read": [prompt[6:]]}}}})
    elif prompt == "question":
        waiting[900] = (thread, id, {"type": "none", "id": "none"})
        send({"id": 900, "method": "mcpServer/elicitation/request", "params": {
            "threadId": thread, "turnId": id, "serverName": "notes", "mode": "form", "message": "Send them all?",
            "requestedSchema": {"type": "object", "properties": {}}}})
    elif prompt == "late":
        say(thread, id, "You said late")
        end(thread, id)
        time.sleep(0.3)
        note("item/started", thread, turnId=id, item={"type": "commandExecution", "id": "cmd"})
    elif prompt == "long":
        # More in all than may wait at once.
        for number in range(10):
            item = {"type": "commandExecution", "id": f"cmd-{number}", "command": "make", "cwd": "/", "status": "completed",
                    "aggregatedOutput": "{[,x\n" * 1600000, "exitCode": 0}
            note("item/completed", thread, turnId=id, item=item)
        say(thread, id, "Done.")
        end(thread, id)
    elif prompt == "flood":
        say(thread, id, "You said flood")
        end(thread, id)
        while True:
            note("item/agentMessage/delta", thread, turnId=id, itemId="msg", delta="x", more=[{"": 0}] * 20000)
    elif prompt == "limit":
        fail(thread, id, "You've hit your usage limit.", "usageLimitExceeded")
    elif prompt == "broken":
        fail(thread, id, "The request was refused.", "badRequest")
    elif prompt == "busy" or prompt is None and counter("busy") < 3:
        fail(thread, id, "The model is overloaded.", "serverOverloaded")
    elif prompt is None:
        say(thread, id, "Capacity is back")
        end(thread, id)
    elif prompt == "stuck":
        while True:
            note("error", thread, turnId=id, willRetry=True, error={"message": "Reconnecting"})
            time.sleep(0.1)
    elif prompt == "crash":
        print("token=sk-0123456789abcdefghijkl cannot be used", file=sys.stderr, flush=True)
        os._exit(1)
    elif prompt == "tools":
        threading.Thread(target=tools, args=(thread, id)).start()
    elif prompt in ("wait", "steerable", "sly"):
        child = subprocess.Popen(["sleep", "600"], start_new_session=False)
        open(os.path.join(HERE, "child"), "w").write(str(child.pid))
        say(thread, id, "Working", done=False)
        waiting["turn"] = (thread, id)
        waiting["sly"] = prompt == "sly"
    else:
        note("item/reasoning/summaryTextDelta", thread, turnId=id, itemId="think", summaryIndex=0, delta="Thinking it ")
        note("item/reasoning/summaryTextDelta", thread, turnId=id, itemId="think", summaryIndex=0, delta="over")
        note("item/completed", thread, turnId=id, item={"type": "reasoning", "id": "think", "summary": ["Thinking it over"], "content": []})
        note("item/agentMessage/delta", thread, turnId=id, itemId="msg", delta="You said " + prompt)
        # Codex can leave out the text it has streamed, and repeat a count.
        note("item/completed", thread, turnId=id, item={"type": "agentMessage", "id": "msg", "text": ""})
        for total in (104, 107, 107):
            note("thread/tokenUsage/updated", thread, turnId=id, tokenUsage={"last": {"outputTokens": total - 100}, "total": {"outputTokens": total}})
        end(thread, id)
    return id


def answered(message):
    thread, id, item = waiting.pop(message["id"])
    reply = message["result"].get("decision") or message["result"]["action"]
    status = "completed" if reply.startswith("accept") else "declined"
    note("item/completed", thread, turnId=id, item={**item, "status": status, "aggregatedOutput": "", "exitCode": 0})
    say(thread, id, "Done.")
    end(thread, id)


LIMITS = {"rateLimits": {"limitId": "codex", "planType": "plus",
                         "primary": {"usedPercent": 100, "resetsAt": 1900000000, "windowDurationMins": 300},
                         "secondary": {"usedPercent": 40, "resetsAt": 1900500000, "windowDurationMins": 10080}}}
for line in sys.stdin:
    log.write(line)
    log.flush()
    message = json.loads(line)
    method, params, id = message.get("method"), message.get("params") or {}, message.get("id")
    if method is None:
        answered(message)
        continue
    result, after = {}, None
    if method == "account/read":
        account = None if os.path.exists(OUT) else {"type": "chatgpt", "email": "person@example.com", "planType": "plus"}
        result = {"account": account, "requiresOpenaiAuth": True}
    elif method == "account/rateLimits/read":
        result = LIMITS
    elif method == "account/login/start":
        result = {"type": "chatgpt", "loginId": "login-1", "authUrl": "https://auth.example.com/login"}
        os.remove(OUT)
        after = lambda: send({"method": "account/login/completed", "params": {"loginId": "login-1", "success": True, "error": None}})
    elif method == "account/logout":
        open(OUT, "w").close()
    elif method == "model/list":
        result = {"data": [{"model": "m-1", "displayName": "Model One", "isDefault": True, "hidden": False,
                            "supportedReasoningEfforts": [{"reasoningEffort": "low", "description": ""}, {"reasoningEffort": "high", "description": ""}],
                            "defaultReasoningEffort": "low", "inputModalities": ["text", "image"]}], "nextCursor": None}
    elif method in ("thread/start", "thread/fork"):
        config = params["config"]
        result = {"thread": {"id": f"thread-{counter('threads')}"}}
    elif method == "thread/resume":
        config = params["config"]
        result = {"thread": {"id": params["threadId"]}}
    elif method == "turn/start" and params["input"] and params["input"][0]["text"] == "refused":
        send({"id": id, "error": {"code": -32600, "message": "The turn was refused."}})
        continue
    elif method == "turn/start":
        number = int(open(os.path.join(HERE, "turns")).read()) + 1 if os.path.exists(os.path.join(HERE, "turns")) else 1
        result = {"turn": {"id": f"turn-{number}", "status": "inProgress", "items": []}}
        after = lambda: turn(params["threadId"], params["input"][0]["text"] if params["input"] else None)
    elif method == "turn/steer":
        thread, active = waiting.pop("turn")
        result = {"turnId": active}
        after = lambda: (say(thread, active, "Steered: " + params["input"][0]["text"]), end(thread, active))
    elif method == "turn/interrupt":
        if waiting.get("sly"):
            time.sleep(0.3)
            note("item/started", params["threadId"], turnId=params["turnId"], item={"type": "commandExecution", "id": "cmd"})
        after = lambda: end(params["threadId"], params["turnId"], "interrupted")
    if id is not None:
        send({"id": id, "result": result})
    if after:
        after()
