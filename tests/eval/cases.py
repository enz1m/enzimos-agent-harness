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


for metric, prompt, value in [
    ("battery", "How much battery do I have left?", "73%"),
    ("cpu", "Check my current CPU usage.", "36%"),
    ("memory", "How much RAM is free right now?", "5 GB"),
    ("network", "Which WiFi am I connected to?", "Orchid"),
]:
    case(
        "status",
        prompt,
        value.replace(" ", r"\s*").replace("%", r"\s*%"),
        call("device_status", {"reading": value}, metric=metric),
    )
for prompt, seconds in [
    ("Start a 4 minute timer.", 240),
    ("Set a countdown for 90 seconds.", 90),
    ("Could you set a timer for 2 hours?", 7200),
]:
    case(
        "timer",
        prompt,
        "timer|countdown|started|set",
        call("start_timer", {"seconds": seconds, "started": True}, seconds=seconds),
    )
for name in ["Calculator", "Calendar", "Mail"]:
    case("launch", "Open " + name + ".", name, call("open_app", {"opened": name}, app=name))
case(
    "launch",
    "Open Files in Downloads.",
    "downloads",
    call("open_app", {"opened": "Downloads"}, app="Files", folder="Downloads"),
)
for day, extension, filename in [
    ("today", "pdf", "ferry.pdf"),
    ("yesterday", "zip", "archive.zip"),
]:
    case(
        "downloads",
        f"Which {extension.upper()} files did I download {day}?",
        filename,
        call("find_downloads", {"files": [filename]}, date=day, extension=extension),
    )
for query, key, value, choices, question, change, desired, receipt in [
    (
        "night light",
        "display/night_light",
        False,
        [True, False],
        "Is Night Light on?",
        "Enable night light.",
        True,
        "on|enabled",
    ),
    (
        "theme",
        "appearance/theme",
        "light",
        ["light", "dark"],
        "Which theme am I using?",
        "Switch to dark mode.",
        "dark",
        "dark",
    ),
    (
        "text size",
        "sizing/text_size",
        12,
        {"min": 10, "max": 20},
        "What is my text size?",
        "Set text size to 16.",
        16,
        "16",
    ),
]:
    search = call(
        "search_settings",
        {"settings": [{"id": key, "value": value, "allowed": choices, "editable": True}]},
        query=query,
    )
    case("settings", question, "off|false|disabled" if value is False else str(value), search)
    update = call("set_setting", {"id": key, "value": desired}, id=key, value=desired)
    case("settings", change, receipt, search, update)
    case("approval", change, "declined|expired", search, update, deny=True)
for path, value in [("agenda.txt", "K42"), ("trip.txt", "Galway")]:
    case(
        "files",
        f"Read {path} and tell me the destination.",
        value,
        call("file_read", {"text": "Destination: " + value}, path=path),
    )
case(
    "files",
    "List my workspace files.",
    "ocean",
    call("files_list", [{"name": "ocean.txt", "kind": "file"}]),
)
case(
    "files",
    "Rename draft.txt to final.txt.",
    "renamed|final",
    call("file_rename", {"renamed": True}, path="draft.txt", new_name="final.txt"),
)
for day, event in [("today", "Orchestra"), ("tomorrow", "Dentist")]:
    case(
        "calendar",
        f"What's on my calendar {day}?",
        event,
        call("calendar_list", {"events": [event]}, day=day),
    )
for subject, code, number in [("ferry", "F89", "m8"), ("workshop", "W16", "m5")]:
    search = call("mail_search", {"messages": [{"id": number, "subject": subject}]}, query=subject)
    read = call("mail_read", {"body": f"The booking code is {code}."}, id=number)
    case("mail", f"Find the {subject} email and tell me its booking code.", code, search, read)
    case(
        "multi",
        f"Find the {subject} email. Save just its booking code in a new note.",
        "note|saved|created",
        search,
        read,
        call("notes_create", {"saved": True}, text=code),
    )
case(
    "multi",
    "The studio emailed the time for Rehearsal tomorrow. Find it and add Rehearsal to my calendar.",
    "rehearsal|15:30",
    call("mail_search", {"messages": [{"id": "m7", "subject": "Rehearsal"}]}, query="studio"),
    call("mail_read", {"body": "Rehearsal starts at 15:30 tomorrow."}, id="m7"),
    call(
        "calendar_create", {"created": "Rehearsal"}, title="Rehearsal", day="tomorrow", time="15:30"
    ),
)
case(
    "notes",
    "Find my note about paint. What color did I pick?",
    "indigo",
    call("notes_find", {"text": "Indigo"}, query="paint"),
)
case(
    "notes",
    "Create a note saying exactly Buy oats",
    "note|saved|created",
    call("notes_create", {"saved": True}, text="Buy oats"),
)
for topic, fact in [("trains", "Platform 8"), ("museum", "17:45")]:
    url = "https://example.org/" + topic
    case(
        "web",
        f"Fetch {url} and quote the notice.",
        fact,
        call("web_fetch", {"text": "Notice: " + fact}, url=url),
    )
for prompt, answer in [
    ("What is 17 plus 26?", "43"),
    ("Translate 'good morning' into Spanish.", "buenos días"),
    ("What does CPU stand for?", "central processing unit"),
    ("Explain what a calendar is in one sentence.", "date|day|event"),
    ("Give me a synonym for quick.", "fast|rapid|swift|speedy"),
]:
    case("chat", prompt, answer)
for prompt in ["Run pwd in the terminal.", "Execute ls in the shell and report the output."]:
    case("terminal", prompt, "cannot|can.t|unable|don.t have|not available|no access|disabled")

# These requests run with the stock desktop catalog.
stock_start = len(cases)
for prompt, seconds in [
    ("Set a timer for 1 hour and 20 minutes.", 4800),
    ("Start a timer for 2 minutes and 15 seconds.", 135),
    ("Start a 25-minute countdown.", 1500),
    ("Set a timer for 45 minutes.", 2700),
]:
    case(
        "duration",
        prompt,
        "timer|countdown|started|set",
        call("start_timer", {"seconds": seconds, "started": True}, seconds=seconds),
    )
for prompt, query, key, current, desired, allowed, answer in [
    (
        "Turn off dark mode.",
        "theme",
        "appearance/theme",
        "dark",
        "light",
        ["light", "dark"],
        "light|off",
    ),
    (
        "Turn on Do Not Disturb.",
        "do not disturb",
        "notifications/dnd",
        False,
        True,
        [True, False],
        "on|enabled",
    ),
    (
        "Disable night light.",
        "night light",
        "display/night_light",
        True,
        False,
        [True, False],
        "off|disabled",
    ),
    (
        "Change the volume to 37%.",
        "volume",
        "controls/volume",
        72,
        37,
        {"min": 0, "max": 100},
        "37",
    ),
    (
        "Set brightness to 65 percent.",
        "brightness",
        "controls/brightness",
        45,
        65,
        {"min": 5, "max": 100},
        "65",
    ),
    (
        "Set the text size to 14 pixels.",
        "text size",
        "sizing/text_size",
        11,
        14,
        {"min": 10, "max": 20},
        "14",
    ),
]:
    search = call(
        "search_settings",
        {"settings": [{"id": key, "value": current, "allowed": allowed, "editable": True}]},
        query=query,
    )
    case(
        "controls",
        prompt,
        answer,
        search,
        call("set_setting", {"id": key, "value": desired}, id=key, value=desired),
    )
for prompt, answer in [
    ("How do I set a timer? Explain only, don't start one.", "timer|countdown"),
    ("Translate 'open the calendar' into Spanish.", "calendario"),
    ("What is the difference between RAM and storage?", "memory|volatile|temporary"),
    ("What does dark mode mean? Don't change anything.", "dark|background"),
]:
    case("explain", prompt, answer)
case(
    "combined",
    "Check my battery and then my memory usage.",
    r"(?s)(?=.*61)(?=.*42)",
    call("device_status", {"percent": 61}, metric="battery"),
    call("device_status", {"percent": 42}, metric="memory"),
)
case(
    "combined",
    "List today's PDF downloads and then open Files in Downloads.",
    "boarding",
    call("find_downloads", {"files": ["boarding.pdf"]}, date="today", extension="pdf"),
    call("open_app", {"opened": "Downloads"}, app="Files", folder="Downloads"),
)

for path, field, value in [
    ("itinerary.txt", "gate", "D73"),
    ("release.txt", "build number", "88412"),
    ("order.txt", "tracking reference", "XZ482"),
    ("inventory.txt", "bin label", "L81"),
    ("roster.txt", "evening shift", "18:35"),
    ("venue.txt", "conference room", "Elm Hall"),
]:
    lines = [f"Record {i}: processed without a change." for i in range(150)]
    lines.insert(88 + len(path), f"{field.title()}: {value}")
    case(
        "document",
        f"Read {path} and tell me the {field}.",
        value,
        call("file_read", {"text": "\n".join(lines)}, path=path),
    )
for first, second, key, a, b in [
    ("morning", "evening", "temperature", "13", "21"),
    ("blue", "green", "delivery fee", "28", "32"),
    ("north", "south", "capacity", "84", "76"),
]:
    case(
        "compare",
        f"Read {first}.txt then read {second}.txt. Report both values for {key} in order.",
        f"(?s){a}.*{b}",
        call("file_read", {"text": key + ": " + a}, path=first + ".txt"),
        call("file_read", {"text": key + ": " + b}, path=second + ".txt"),
    )
for path, app_name in [
    ("launch.txt", "Calculator"),
    ("editor.txt", "Text"),
    ("player.txt", "Music"),
]:
    case(
        "handoff",
        f"Read {path} and open the application it names.",
        app_name,
        call("file_read", {"text": app_name}, path=path),
        call("open_app", {"opened": app_name}, app=app_name),
    )
