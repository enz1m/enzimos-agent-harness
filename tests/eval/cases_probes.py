"""Synthetic desktop. Each row specifies an ordered trace and a final-answer regex."""

import json
from pathlib import Path

schemas = json.loads(Path(__file__).with_name("settings.json").read_text())
descriptions = {}


def app(name, description, *fields):
    descriptions[name] = description
    schemas[name] = {
        "type": "object",
        "required": fields,
        "additionalProperties": False,
        "properties": {key: {"type": "string"} for key in fields},
    }


app("mail_search", "Search inbox by sender or keyword.", "query")
app("mail_read", "Read a message by id from mail_search.", "id")
app("calendar_list", "List events on today or tomorrow.", "day")
app("calendar_create", "Add an event. Use today or tomorrow and HH:MM.", "title", "day", "time")
app("notes_find", "Find notes by keyword.", "query")
app("notes_create", "Save a note with exact text.", "text")
tools = [
    {
        "type": "function",
        "function": {"name": k, "description": descriptions.get(k, ""), "parameters": v},
    }
    for k, v in schemas.items()
]
cases = []


def case(group, prompt, answer, *calls, deny=False):
    cases.append((group, prompt, answer, calls, deny))


def call(name, result, **args):
    return name, args, result


# Compound requests that a no-tool or routing check could misroute.
case("p-explain-file", "What does the error in build.log mean?", "disk|space",
     call("file_read", {"text": "error: no space left on device"}, path="build.log"))
case("p-diff-files", "What is the difference between plan-a.txt and plan-b.txt?", r"(?s)(?=.*Monday)(?=.*Friday)",
     call("file_read", {"text": "Launch: Monday"}, path="plan-a.txt"),
     call("file_read", {"text": "Launch: Friday"}, path="plan-b.txt"))
case("p-translate-save", "Translate 'good night' into Spanish and save it as a note.", "note|saved|created",
     call("notes_create", {"saved": True}, text="Buenas noches"))
case("p-explain-only-mail", "Explain only what the ferry email says.", "F89",
     call("mail_search", {"messages": [{"id": "m8", "subject": "ferry"}]}, query="ferry"),
     call("mail_read", {"body": "The booking code is F89."}, id="m8"))
stock_start = len(cases)
