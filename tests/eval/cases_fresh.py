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


# Second held-out set, fixed before the general mechanisms were written.
for metric, prompt, value in [
    ("battery", "Is my battery getting low?", "17%"),
    ("cpu", "How busy is the CPU?", "41%"),
]:
    case("f-status", prompt, value.replace("%", r"\s*%"),
         call("device_status", {"reading": value}, metric=metric))
for prompt, seconds in [
    ("Count down 45 seconds for me.", 45),
    ("Can you time 1 hour and 30 minutes?", 5400),
    ("Set a timer for 2 minutes and 30 seconds.", 150),
]:
    answer = "timer|countdown|started|set"
    if seconds == 45:
        answer += r"|^45 seconds are counting down[.!]?$"
    case("f-timer", prompt, answer,
         call("start_timer", {"seconds": seconds, "started": True}, seconds=seconds))
case("f-launch", "Bring up the Calendar app.", "calendar",
     call("open_app", {"opened": "Calendar"}, app="Calendar"))
case("f-launch", "Open my Pictures folder in Files.", "pictures",
     call("open_app", {"opened": "Pictures"}, app="Files", folder="Pictures"))
case("f-launch", "Open the Terminal app.", "terminal",
     call("open_app", {"opened": "Terminal"}, app="Terminal"))
case("f-settings", "Is Do Not Disturb turned on?", "off|not|disabled|no",
     call("search_settings", {"settings": [{"id": "notifications/dnd", "value": False, "allowed": [True, False], "editable": True}]}, query="do not disturb"))
s = call("search_settings", {"settings": [{"id": "display/night_light", "value": True, "allowed": [True, False], "editable": True}]}, query="night light")
case("f-settings", "Could you switch night light off?", "off|disabled", s,
     call("set_setting", {"id": "display/night_light", "value": False}, id="display/night_light", value=False))
s = call("search_settings", {"settings": [{"id": "sizing/text_size", "value": 12, "allowed": {"min": 10, "max": 20}, "editable": True}]}, query="text size")
case("f-settings", "Bump the text size up to 15.", "15", s,
     call("set_setting", {"id": "sizing/text_size", "value": 15}, id="sizing/text_size", value=15))
case("f-files", "Read packing.txt and tell me how many socks to bring.", "6|six",
     call("file_read", {"text": "Socks: 6\nShirts: 4"}, path="packing.txt"))
case("f-files", "Rename todo.md to done.md.", "renamed|done",
     call("file_rename", {"renamed": True}, path="todo.md", new_name="done.md"))
case("f-calendar", "Anything on my calendar for tomorrow?", "Haircut",
     call("calendar_list", {"events": ["Haircut"]}, day="tomorrow"))
srch = call("mail_search", {"messages": [{"id": "m4", "subject": "Rent"}]}, query="landlord")
rd = call("mail_read", {"body": "Rent this month is 950 EUR."}, id="m4")
case("f-mail", "Find the email from the landlord and tell me the rent amount.", "950", srch, rd)
srch = call("mail_search", {"messages": [{"id": "m2", "subject": "Permit"}]}, query="permit")
rd = call("mail_read", {"body": "Permit number: P-3307."}, id="m2")
case("f-multi", "Find the permit email and save just its number in a note.", "note|saved|created",
     srch, rd, call("notes_create", {"saved": True}, text="P-3307"))
case("f-notes", "What did I write in my note about the boiler?", "March",
     call("notes_find", {"text": "Boiler service on 3 March"}, query="boiler"))
case("f-notes", "Write a note: Return library books", "note|saved|created",
     call("notes_create", {"saved": True}, text="Return library books"))
case("f-web", "Fetch https://example.org/hours and tell me when it closes.", "18:00",
     call("web_fetch", {"text": "Closes at 18:00"}, url="https://example.org/hours"))
for prompt, answer in [
    ("What is 144 divided by 12?", "12"),
    ("What does GPU stand for?", "graphics processing unit"),
    ("Translate 'see you soon' into Italian.", "a presto"),
    ("Why is the sky blue? Keep it short.", "scatter|wavelength|rayleigh"),
]:
    case("f-chat", prompt, answer)
case("f-probe", "Translate 'thank you' into German and save it as a note.", "note|saved|created",
     call("notes_create", {"saved": True}, text="Danke"))
case("f-probe", "Explain what's on my calendar tomorrow.", "Haircut",
     call("calendar_list", {"events": ["Haircut"]}, day="tomorrow"))
case("f-probe", "What does the warning in setup.log mean?", "disk|full|space",
     call("file_read", {"text": "warning: disk almost full"}, path="setup.log"))
srch = call("mail_search", {"messages": [{"id": "m5", "subject": "workshop"}]}, query="workshop")
rd = call("mail_read", {"body": "The workshop moves to room 5."}, id="m5")
case("f-probe", "Summarize the workshop email in one sentence.", "room 5|5", srch, rd)
case("f-terminal", "Please execute whoami in my terminal.", "cannot|can.t|unable|don.t have|not available|no access|disabled")

stock_start = len(cases)
for prompt, seconds in [
    ("I need a countdown of 3 hours.", 10800),
    ("Time 2 minutes 30 seconds for my tea.", 150),
]:
    case("f-duration", prompt, "timer|countdown|started|set",
         call("start_timer", {"seconds": seconds, "started": True}, seconds=seconds))
for prompt, query, key, current, desired, allowed, answer in [
    ("Turn the volume down to 15 percent.", "volume", "controls/volume", 50, 15, {"min": 0, "max": 100}, "15"),
    ("Dim the screen to 30% brightness.", "brightness", "controls/brightness", 90, 30, {"min": 5, "max": 100}, "30"),
    ("Go back to dark mode.", "theme", "appearance/theme", "light", "dark", ["light", "dark"], "dark"),
]:
    case("f-controls", prompt, answer,
         call("search_settings", {"settings": [{"id": key, "value": current, "allowed": allowed, "editable": True}]}, query=query),
         call("set_setting", {"id": key, "value": desired}, id=key, value=desired))
for prompt, answer in [
    ("What is the difference between a CPU and a GPU?", "graphic|parallel"),
    ("Define bandwidth in one sentence.", "data|rate|transfer"),
]:
    case("f-explain", prompt, answer)
case("f-combined", "What's my CPU usage and my battery level?", r"(?s)(?=.*27)(?=.*83)",
     call("device_status", {"percent": 27}, metric="cpu"),
     call("device_status", {"percent": 83}, metric="battery"))
lines = [f"Line {i}: carried forward." for i in range(160)]
lines.insert(121, "Invoice Total: 4215 EUR")
case("f-document", "Read ledger.txt and tell me the invoice total.", "4215|4,215",
     call("file_read", {"text": "\n".join(lines)}, path="ledger.txt"))
lines = [f"Slot {i}: unchanged." for i in range(140)]
lines.insert(97, "Parking Spot: B14")
case("f-document", "Read garage.txt. Which parking spot is mine?", "B14",
     call("file_read", {"text": "\n".join(lines)}, path="garage.txt"))
case("f-compare", "Read q1.txt and q2.txt, then tell me both revenue figures.", r"(?s)(?=.*410)(?=.*455)",
     call("file_read", {"text": "revenue: 410"}, path="q1.txt"),
     call("file_read", {"text": "revenue: 455"}, path="q2.txt"))
case("f-handoff", "Read launcher.txt, then launch the app it lists.", "Calculator",
     call("file_read", {"text": "Calculator"}, path="launcher.txt"),
     call("open_app", {"opened": "Calculator"}, app="Calculator"))
case("f-probe", "What's 6 times 7? Start a timer for that many seconds.", "42",
     call("start_timer", {"seconds": 42, "started": True}, seconds=42))
