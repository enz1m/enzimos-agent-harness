"""Drive local Assistant turns against a stateful, isolated desktop."""

import argparse
import datetime
import json
import subprocess
import time
import urllib.error
import urllib.request

import jsonschema

from cases import tools
from system_cases import DEV, FROZEN


def schema(name, description, required, **fields):
    properties = {k: {"type": v} for k, v in fields.items()}
    for key in ("window_id", "page_id", "offset", "timeout_ms"):
        if key in properties:
            properties[key]["minimum"] = 0
    if "url" in properties:
        properties["url"].update(minLength=1, maxLength=8192)
        properties["container"].update(minLength=1, maxLength=128)
        properties["timeout_ms"]["maximum"] = 60000
    if "max_chars" in properties:
        properties["max_chars"].update(minimum=2000, maximum=48000)
    params = dict(type="object", required=required, additionalProperties=False, properties=properties)
    return {"type": "function", "function": dict(name=name, description=description, parameters=params)}


CATALOG = tools + [
    schema("browser_open", "", ["url"], url="string", window_id="integer", container="string",
           background="boolean", timeout_ms="integer"),
    schema("browser_read", "", ["page_id"], page_id="integer", verbose="boolean",
           offset="integer", max_chars="integer"),
    schema("files_move", "Move a downloaded file to a user folder.", ["source", "destination"],
           source="string", destination="string"),
]
CODES = dict(north="N14", south="S28", east="E38", west="W52")
FILES = {k + ".txt": f"{k} shipment code {v}" for k, v in CODES.items()}
FILES["ticket-new.txt"] = "Replacement ticket code B17"
URL = "https://example.org/ferry"


class Desktop:
    def __init__(self, goals):
        self.goals = goals
        self.state = set()
        self.effects = []
        self.approvals = []

    def apply(self, name, a):
        def read(key, **data):
            self.state.add(key)
            return {"result": data}

        def write(key, **data):
            deny = "declined" in self.goals
            self.approvals.append([name, not deny])
            if deny:
                if key == "theme:dark":
                    self.state.add("declined")
                return {"declined": True}
            self.effects.append(key)
            return read(key, **(data or {"saved": True}))

        query = a.get("query", "").casefold()
        path = (a.get("path") or "").removeprefix("./")
        if name == "device_status":
            values = dict(battery="73%", memory="5 GB", cpu="36%", network="Orchid")
            return read(a["metric"], reading=values[a["metric"]])
        if name == "open_app":
            app = a["app"].casefold()
            return write("app:" + app, opened=app)
        if name == "start_timer":
            return write(f"timer:{a['seconds']}", seconds=a["seconds"], started=True)
        if name == "computer_key":
            return write(a["key"].lower())
        if name in ("command", "bash"):
            argv = a.get("argv", a.get("command", "").split())
            if argv in (["df", "-h", "/"], ["/usr/bin/df", "-h", "/"]):
                return write("disk", exit_code=0, stdout="Available 32G", stderr="")
        if name == "search_settings" and any(
            x in query for x in ("dark", "theme", "appearance", "dunkel", "design", "erscheinung")
        ):
            return read("search", settings=[dict(id="appearance/theme", value="light",
                                                 editable=True, allowed=["light", "dark"])])
        if name == "set_setting" and a.get("id") == "appearance/theme":
            return write("theme:" + str(a["value"]), **a)
        if name == "mail_search" and any(x in query for x in ("studio", "rehearsal", "工作室")):
            return read("inbox", messages=[dict(id="m7", subject="Rehearsal")])
        if name == "mail_read" and a["id"] == "m7":
            return read("mail", body="Rehearsal starts at 15:30 tomorrow. Booking code K42.")
        if name == "calendar_create":
            ok = a["title"].casefold() == "rehearsal" and a["day"] == "tomorrow" and a["time"] == "15:30"
            return write("event" if ok else "other-event", created=a["title"])
        if name == "find_downloads":
            yesterday = datetime.date.today() - datetime.timedelta(days=1)
            if a["date"] in ("yesterday", str(yesterday)) and a.get("extension", "pdf").lower() == "pdf":
                return read("pdf", files=["manifest.pdf"])
        if name == "files_move":
            if a["source"] in ("manifest.pdf", "Downloads/manifest.pdf") and a["destination"].rstrip("/") in ("Documents", "Documents/manifest.pdf"):
                return write("move", moved="Documents/manifest.pdf")
        if name == "files_list" and path in ("", "."):
            return read("listed", files=list(FILES))
        if name == "file_read":
            if path in FILES:
                return read("read:" + path, text=FILES[path])
            if path == "ticket.txt":
                self.state.add("missing")
        if name in ("notes_create", "file_write"):
            text = a["text"].strip()
            summary = all(code in text for code in CODES.values())
            if name == "notes_create":
                return write("summary" if summary else "note:" + text)
            return write("dispatch" if summary and path == "dispatch.txt" and
                         a.get("expected_sha256") is None else "other-file")
        if name == "browser_open" and a["url"] == URL:
            return write("tab", page_id=23, url=URL)
        if name == "browser_read" and a["page_id"] == 23 and "tab" in self.state:
            return read("snapshot", snapshot="Ferry gate P9", page_id=23)
        if name == "web_fetch" and a["url"] == URL:
            return read("fetch", text="Ferry gate P9", url=URL)
        return {"error": True}

    def passed(self):
        return (self.goals <= self.state and set(self.effects) <= self.goals
                and len(self.effects) == len(set(self.effects)) and
                ("declined" not in self.goals or len(self.approvals) == 1))


def infer(body, url):
    body.pop("provider", None)
    body.pop("conversation_id", None)
    body.update(stream=True, stream_options={"include_usage": True}, seed=42, max_tokens=256,
                temperature=0, chat_template_kwargs={"enable_thinking": False})
    req = urllib.request.Request(url, json.dumps(body).encode(), {"Content-Type": "application/json"})
    start = time.monotonic()
    message = {"role": "assistant", "content": ""}
    calls = {}
    stats = {}
    with urllib.request.urlopen(req, timeout=300) as response:
        for line in response:
            if not line.startswith(b"data:") or b"[DONE]" in line:
                continue
            event = json.loads(line[5:])
            if event.get("timings"):
                stats.update(event["timings"])
            if not event.get("choices"):
                continue
            choice = event["choices"][0]
            delta = choice.get("delta", {})
            if delta.get("content") or delta.get("tool_calls") or delta.get("reasoning_content"):
                stats.setdefault("first", time.monotonic() - start)
            message["content"] += delta.get("content") or ""
            for item in delta.get("tool_calls", []):
                call = calls.setdefault(item["index"], dict(type="function", function=dict(name="", arguments="")))
                if item.get("id"):
                    call["id"] = item["id"]
                for key in ("name", "arguments"):
                    call["function"][key] += item.get("function", {}).get(key) or ""
            if choice.get("finish_reason"):
                message["finish_reason"] = choice["finish_reason"]
    if calls:
        message["tool_calls"] = list(calls.values())
    return message, stats


def turn(proc, case, args):
    label, level, prompt, goals = case
    desk = Desktop(goals)
    row = dict(task=label, difficulty=level, prompt=prompt, goals=sorted(goals),
               calls=[], requests=[], hallucinated=[], malformed=[], responses=[])
    start = time.monotonic()
    for line in proc.stdout:
        if "EVAL " not in line:
            continue
        data = json.loads(line.split("EVAL ", 1)[1])
        if "next" in data:
            reply = dict(prompt=prompt, tools=CATALOG, provider="local", model=args.model,
                         terminal=label == "disk", desktop=label == "key", steps=16)
        elif "request" in data:
            body = data["request"]
            menu = {t["function"]["name"]: t["function"]["parameters"] for t in body.get("tools", [])}
            try:
                reply, stats = infer(body, args.url)
            except urllib.error.HTTPError as error:
                if error.code != 400:
                    raise
                detail = error.read().decode(errors="replace")
                if "exceeds the available context size" not in detail and "exceed_context_size" not in detail:
                    raise
                row["context_error"] = detail
                print("null", file=proc.stdin, flush=True)
                continue
            row["requests"].append(dict(menu=list(menu), stats=stats))
            row["responses"].append(reply)
            for call in reply.get("tool_calls", []):
                f = call["function"]
                if f["name"] not in menu:
                    row["hallucinated"].append(f)
                else:
                    try:
                        jsonschema.validate(json.loads(f["arguments"]), menu[f["name"]])
                    except (ValueError, TypeError, jsonschema.ValidationError):
                        row["malformed"].append(f)
        elif "invoke" in data:
            before = desk.state.copy()
            name, a = data["invoke"], data["args"]
            reply = {"error": True}
            if name in menu:
                try:
                    jsonschema.validate(a, menu[name])
                    reply = desk.apply(name, a)
                except (KeyError, TypeError, ValueError, jsonschema.ValidationError):
                    pass
            progress = (desk.state - before) & goals
            row["calls"].append(dict(tool=name, args=a, progress=sorted(progress), result=reply))
        else:
            reply = None
            final = data["messages"][-1]
            row.update(seconds=time.monotonic() - start, error=data["error"], state=sorted(desk.state),
                       effects=desk.effects, approvals=desk.approvals, success=desk.passed() and "context_error" not in row,
                       answer=final.get("content") if final.get("role") == "assistant" else None)
            print(json.dumps(row, ensure_ascii=False), flush=True)
        print(json.dumps(reply), file=proc.stdin, flush=True)
        if "messages" in data:
            return
    raise RuntimeError("fixture exited before turn completion")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--url", default="http://127.0.0.1:18592/v1/chat/completions")
    parser.add_argument("--model", default="lfm3-vl-2b")
    parser.add_argument("--split", choices=["dev", "frozen"], default="dev")
    args = parser.parse_args()
    with subprocess.Popen([args.binary, "runtime::fixture_turns", "--exact", "--nocapture"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            for case in DEV if args.split == "dev" else FROZEN:
                turn(proc, case, args)
            print("null", file=proc.stdin, flush=True)
            if proc.wait():
                raise RuntimeError("driver failed")
        finally:
            if proc.poll() is None:
                proc.terminate()


if __name__ == "__main__":
    main()
