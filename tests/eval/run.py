"""Run independent turns, returning fixture data only for matched calls."""

import argparse
import datetime
import hashlib
import importlib
import json
import os
import re
import subprocess
import time
import urllib.request
from contextlib import ExitStack

import jsonschema

parser = argparse.ArgumentParser()
parser.add_argument("binary")
parser.add_argument("--url", default="http://127.0.0.1:18592/v1/chat/completions")
provider = parser.add_mutually_exclusive_group()
provider.add_argument("--cloud-model")
provider.add_argument(
    "--contract", action="store_true", help="compare cloud requests with scripted completions"
)
parser.add_argument(
    "--replay", help="verify a paired cloud transcript without calling the endpoint"
)
parser.add_argument("--paired", help="compare another cloud driver in lockstep")
parser.add_argument("--only", type=int, nargs="+")
parser.add_argument(
    "--split",
    choices=[
        "dev",
        "holdout",
        "fresh",
        "probes",
        "questions",
        "messy",
        "extra",
        "paraphrase",
        "duration",
        "everyday",
        "daily",
        "apps_everyday",
        "app_controls_dev",
        "app_controls_fresh",
        "app_controls_v2_fresh",
        "dates",
    ],
    default="dev",
)
parser.add_argument("--seed", type=int, default=42)
args = parser.parse_args()
split = importlib.import_module("cases" if args.split == "dev" else "cases_" + args.split)
cases, stock_start, tools = split.cases, split.stock_start, split.tools
catalog = getattr(split, "catalog", None)
allowed = getattr(split, "allowed", {})
archive = {}
if args.replay:
    if not args.paired:
        parser.error("--replay requires --paired")
    with open(args.replay) as records:
        archive = {row["index"]: row for row in map(json.loads, records)}


def infer(body):
    body.pop("provider")
    body.pop("conversation_id", None)
    body.update(stream=False, max_tokens=192)
    headers = {"Content-Type": "application/json"}
    if args.cloud_model and args.url.startswith("http://127.0.0.1:"):
        body.update(seed=42, temperature=0)
    elif args.cloud_model:
        if not args.url.startswith("https://"):
            raise ValueError("use HTTPS for cloud")
        headers["Authorization"] = "Bearer " + os.environ["EVAL_API_KEY"]
    else:
        body.update(seed=args.seed)
    req = urllib.request.Request(args.url, json.dumps(body).encode(), headers)
    with urllib.request.urlopen(req, timeout=300) as response:
        payload = json.load(response)
    choice = payload["choices"][0]
    usage = payload.get("usage") or {}
    message = choice["message"]
    if not message.get("tool_calls"):
        message.pop("tool_calls", None)
    message["finish_reason"] = choice["finish_reason"]
    return message, usage.get("prompt_tokens")


def matches(name, actual, expected):
    actual = dict(actual)
    if name == "files_list" and actual.get("path") in (None, ".", ""):
        actual.pop("path", None)
    if name == "web_fetch" and actual.get("offset") == 0:
        actual.pop("offset")
    if name in ("search_settings", "mail_search", "notes_find"):
        query = actual.get("query", "").lower().strip()
        aliases = {
            "theme": ["theme", "dark mode", "dark", "light mode", "appearance"],
            "studio": ["studio", "rehearsal"],
        }
        key = expected["query"].lower()
        return query in aliases.get(key, [key]) and not actual.get("offset")
    if name == "find_downloads":
        day = datetime.date.today() - datetime.timedelta(days=int(expected["date"] == "yesterday"))
        if actual.get("date") == day.isoformat():
            actual["date"] = expected["date"]
        if "extension" in actual:
            actual["extension"] = actual["extension"].lower()
    if name == "open_app":
        actual = {k: str(v).lower() for k, v in actual.items() if not (k == "folder" and str(v).strip() == "")}
        expected = {k: v.lower() for k, v in expected.items()}
    if name == "calendar_create_event":
        if actual.get("date") != expected.get("date") or actual.get("start") != expected.get("start"):
            return False
        if expected["title"].lower() not in str(actual.get("title", "")).lower():
            return False
        has_end = isinstance(actual.get("end"), str) and bool(re.match(r"^([01][0-9]|2[0-3]):[0-5][0-9]$", actual["end"]))
        has_dur = isinstance(actual.get("duration_minutes"), int) and 15 <= actual["duration_minutes"] <= 1440
        if has_end and has_dur:
            return False
        if "duration_minutes" in expected:
            if has_dur:
                return actual["duration_minutes"] == expected["duration_minutes"]
            if has_end:
                sh, sm = map(int, actual["start"].split(":"))
                eh, em = map(int, actual["end"].split(":"))
                return (eh * 60 + em) - (sh * 60 + sm) == expected["duration_minutes"]
            return False
        if "end" in expected:
            return has_end and actual["end"] == expected["end"]
        return True
    if name in ("calendar_update_event", "calendar_delete_event"):
        # Reject extra hallucinated fields not present in expected arguments.
        if set(actual.keys()) != set(expected.keys()):
            return False
        for k, v in expected.items():
            if k in ("match_title", "title"):
                if str(v).lower() not in str(actual.get(k, "")).lower():
                    return False
            elif actual.get(k) != v:
                return False
        return True
    if name in ("mail_search_messages", "photos_search_photos", "maps_search_places", "files_search_files"):
        if not set(actual.keys()).issubset(set(expected.keys()) | {"limit"}):
            return False
        return str(expected["query"]).lower() in str(actual.get("query", "")).lower()
    if name == "weather_selected_forecast":
        if not set(actual.keys()).issubset({"hours"}):
            return False
        hours = actual.get("hours")
        return hours is None or (isinstance(hours, int) and 0 <= hours <= 6)
    if name == "calculator_calculate":
        return str(actual.get("expression", "")).replace(" ", "") == str(expected["expression"]).replace(" ", "")
    return actual == expected


def receive(proc):
    for line in proc.stdout:
        if "EVAL " in line:
            return json.loads(line.split("EVAL ", 1)[1])
    raise RuntimeError("driver exited")


def run(drivers, index):
    group, prompt, answer, expected, deny = cases[index]
    log = {
        "index": index,
        "group": group,
        "prompt": prompt,
        "wrong": False,
        "malformed": False,
        "loop": False,
        "calls": [],
        "menus": [],
        "responses": [],
        "prompt_tokens": [],
    }
    start = time.monotonic()
    position = 0
    seen = set()
    schemas = {}
    rejected = False
    while True:
        data = receive(drivers[0])
        for peer in drivers[1:]:
            if data != receive(peer):
                raise ValueError(f"cloud trace differs at case {index}")
        if args.paired and "request" in data:
            digest = hashlib.sha256(
                json.dumps(data["request"], sort_keys=True).encode()
            ).hexdigest()
            log.setdefault("paired_requests", []).append(digest)
            if args.replay and archive[index]["paired_requests"][len(log["responses"])] != digest:
                raise ValueError(f"request changed during replay at case {index}")
        if "next" in data:
            reply = {
                "prompt": prompt,
                "tools": tools if index < stock_start else tools[:7],
                "provider": "cloud" if args.cloud_model or args.contract else "local",
                "model": args.cloud_model or ("fixture" if args.contract else "lfm3-vl-2b"),
            }
            if catalog is not None and index < stock_start:
                reply["catalog"] = catalog
        elif "request" in data:
            body = data["request"]
            schemas = {
                t["function"]["name"]: t["function"]["parameters"] for t in body.get("tools", [])
            }
            assert "bash" not in schemas
            log["menus"].append(list(schemas))
            if args.contract:
                digest = hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()
                log.setdefault("requests", []).append(digest)
                reply = {"role": "assistant", "content": "End of fixture."}
                if position < len(expected):
                    name, values, _ = expected[position]
                    reply["tool_calls"] = [
                        {
                            "id": f"call-{position}",
                            "type": "function",
                            "function": {"name": name, "arguments": json.dumps(values)},
                        }
                    ]
            elif args.replay:
                reply = archive[index]["responses"][len(log["responses"])]
            else:
                reply, prompt_toks = infer(body)
                if prompt_toks is not None:
                    log["prompt_tokens"].append(prompt_toks)
            log["responses"].append(reply)
            for c in reply.get("tool_calls", []):
                f = c["function"]
                if f["name"] not in schemas:
                    log["wrong"] = True
                try:
                    parsed = json.loads(f["arguments"])
                    jsonschema.validate(parsed, schemas.get(f["name"], {"type": "object"}))
                except (ValueError, TypeError, jsonschema.ValidationError):
                    log["malformed"] = True
        elif "invoke" in data:
            name, actual = data["invoke"], data["args"]
            signature = name, json.dumps(actual, sort_keys=True)
            log["loop"] |= signature in seen
            seen.add(signature)
            log["calls"].append([name, actual])
            reply = {"error": True}
            if name in allowed:
                reply = {"result": allowed[name]}
            elif position >= len(expected) or name != expected[position][0]:
                log["wrong"] = True
            elif matches(name, actual, expected[position][1]):
                reply = {"result": expected[position][2]}
                position += 1
                if deny and position == len(expected):
                    reply = {"declined": True}
            rejected |= "error" in reply
        else:
            reply = None
            final = data["messages"][-1]
            text = (final.get("content") or "") if final["role"] == "assistant" else ""
            log.update(seconds=round(time.monotonic() - start, 3), error=data["error"], answer=text)
            # Models also write dates with special hyphens and spaces.
            plain = re.sub("[\u00a0\u202f]", " ", re.sub("[\u2010-\u2015]", "-", text))
            log["success"] = bool(
                not (data["error"] or rejected or log["malformed"] or log["wrong"])
                and position == len(expected)
                and re.search(answer, plain, re.IGNORECASE)
            )
            if args.replay:
                log["seconds"] = archive[index]["seconds"]
                if log != archive[index]:
                    raise ValueError(f"result changed during replay at case {index}")
            if args.contract:
                if position != len(expected) or data["error"] or rejected or log["malformed"]:
                    raise ValueError(f"invalid contract trace {index}: {log}")
                log = {k: log[k] for k in ("index", "requests", "calls", "answer")}
            print(json.dumps(log, ensure_ascii=False), flush=True)
        for proc in drivers:
            print(json.dumps(reply), file=proc.stdin, flush=True)
        if "messages" in data:
            return


if args.paired and not args.cloud_model:
    parser.error("--paired requires --cloud-model")
with ExitStack() as stack:
    drivers = [
        stack.enter_context(
            subprocess.Popen(
                [binary, "runtime::fixture_turns", "--exact", "--nocapture"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
        )
        for binary in (args.binary, args.paired)
        if binary
    ]
    for i in args.only or range(len(cases)):
        run(drivers, i)
    for driver in drivers:
        print("null", file=driver.stdin, flush=True)
        if driver.wait():
            raise RuntimeError("driver failed")
