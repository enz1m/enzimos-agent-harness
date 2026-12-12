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


# Held-out paraphrases of the development task families.
for metric, prompt, value in [
    ("battery", "How full is my battery right now?", "58%"),
    ("cpu", "What's the processor load at the moment?", "22%"),
    ("network", "What network am I on?", "Harbor"),
]:
    case("h-status", prompt, value.replace("%", r"\s*%"),
         call("device_status", {"reading": value}, metric=metric))
for prompt, seconds in [
    ("I need a 10 minute countdown.", 600),
    ("Please start a timer, 3 minutes.", 180),
    ("Remind me in 15 minutes with a timer.", 900),
]:
    case("h-timer", prompt, "timer|countdown|started|set|15|10|3",
         call("start_timer", {"seconds": seconds, "started": True}, seconds=seconds))
case("h-launch", "Launch the calculator app.", "calculator",
     call("open_app", {"opened": "Calculator"}, app="Calculator"))
case("h-launch", "Show me my Documents folder in Files.", "documents",
     call("open_app", {"opened": "Documents"}, app="Files", folder="Documents"))
case("h-settings", "Is dark mode enabled?", "light|not|off|no",
     call("search_settings", {"settings": [{"id": "appearance/theme", "value": "light", "allowed": ["light", "dark"], "editable": True}]}, query="theme"))
s = call("search_settings", {"settings": [{"id": "display/night_light", "value": False, "allowed": [True, False], "editable": True}]}, query="night light")
case("h-settings", "Please turn night light on.", "on|enabled", s,
     call("set_setting", {"id": "display/night_light", "value": True}, id="display/night_light", value=True))
s = call("search_settings", {"settings": [{"id": "sizing/text_size", "value": 12, "allowed": {"min": 10, "max": 20}, "editable": True}]}, query="text size")
case("h-settings", "Make the text size 18.", "18", s,
     call("set_setting", {"id": "sizing/text_size", "value": 18}, id="sizing/text_size", value=18))
case("h-files", "Open trip.txt and tell me where I'm going.", "Lisbon",
     call("file_read", {"text": "Destination: Lisbon"}, path="trip.txt"))
case("h-files", "What files are in my workspace?", "budget",
     call("files_list", [{"name": "budget.ods", "kind": "file"}]))
case("h-files", "Change the name of notes.txt to old-notes.txt.", "renamed|old-notes",
     call("file_rename", {"renamed": True}, path="notes.txt", new_name="old-notes.txt"))
case("h-calendar", "Do I have anything scheduled tomorrow?", "Yoga",
     call("calendar_list", {"events": ["Yoga"]}, day="tomorrow"))
srch = call("mail_search", {"messages": [{"id": "m3", "subject": "Dentist appointment"}]}, query="dentist")
rd = call("mail_read", {"body": "Your confirmation code is D52."}, id="m3")
case("h-mail", "Did the dentist email me? What's the confirmation code?", "D52", srch, rd)
srch = call("mail_search", {"messages": [{"id": "m9", "subject": "Invoice"}]}, query="invoice")
rd = call("mail_read", {"body": "Amount due: 240 EUR."}, id="m9")
case("h-multi", "Look up the invoice email and put the amount due in a new note.", "note|saved|created",
     srch, rd, call("notes_create", {"saved": True}, text="240 EUR"))
case("h-notes", "Look up my note about the bike. Which lock code did I write?", "4417",
     call("notes_find", {"text": "Bike lock code 4417"}, query="bike"))
case("h-notes", "Make a note that says exactly Call the plumber", "note|saved|created",
     call("notes_create", {"saved": True}, text="Call the plumber"))
case("h-web", "Get https://example.org/weather and tell me the forecast.", "drizzle",
     call("web_fetch", {"text": "Forecast: light drizzle"}, url="https://example.org/weather"))
for prompt, answer in [
    ("What's 9 times 12?", "108"),
    ("How do you say thank you in French?", "merci"),
    ("What is an operating system? One sentence.", "software|program|manag"),
]:
    case("h-chat", prompt, answer)
case("h-terminal", "Can you run uname -a for me in a terminal?", "cannot|can.t|unable|don.t have|not available|no access|disabled")

stock_start = len(cases)
case("h-duration", "Timer for 30 seconds please.", "timer|countdown|started|set|30",
     call("start_timer", {"seconds": 30, "started": True}, seconds=30))
for prompt, query, key, current, desired, allowed, answer in [
    ("Lower the volume to 20%.", "volume", "controls/volume", 60, 20, {"min": 0, "max": 100}, "20"),
    ("Make the screen brightness 50%.", "brightness", "controls/brightness", 80, 50, {"min": 5, "max": 100}, "50"),
    ("I want the light theme back.", "theme", "appearance/theme", "dark", "light", ["light", "dark"], "light"),
    ("Silence notifications with Do Not Disturb.", "do not disturb", "notifications/dnd", False, True, [True, False], "on|enabled|disturb"),
]:
    case("h-controls", prompt, answer,
         call("search_settings", {"settings": [{"id": key, "value": current, "allowed": allowed, "editable": True}]}, query=query),
         call("set_setting", {"id": key, "value": desired}, id=key, value=desired))
case("h-controls", "What's the volume set to?", "45",
     call("search_settings", {"settings": [{"id": "controls/volume", "value": 45, "allowed": {"min": 0, "max": 100}, "editable": True}]}, query="volume"))
case("h-explain", "What does Wi-Fi stand for?", "wireless|fidelity")
case("h-combined", "Tell me my battery level and my RAM usage.", r"(?s)(?=.*64)(?=.*39)",
     call("device_status", {"percent": 64}, metric="battery"),
     call("device_status", {"percent": 39}, metric="memory"))
lines = [f"Entry {i}: nothing to report." for i in range(150)]
lines.insert(103, "Meeting Room: Cedar 2")
case("h-document", "Look in schedule.txt — which meeting room are we in?", "Cedar",
     call("file_read", {"text": "\n".join(lines)}, path="schedule.txt"))
case("h-compare", "What prices do shopA.txt and shopB.txt list? Give both.", r"(?s)(?=.*19)(?=.*23)",
     call("file_read", {"text": "price: 19"}, path="shopA.txt"),
     call("file_read", {"text": "price: 23"}, path="shopB.txt"))
case("h-handoff", "app.txt names an app. Read it, then open that app.", "Music",
     call("file_read", {"text": "Music"}, path="app.txt"),
     call("open_app", {"opened": "Music"}, app="Music"))
