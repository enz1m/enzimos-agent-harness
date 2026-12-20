"""Frozen everyday split exercising MCP-discovered Calendar (real v0.1.26 schema) and desktop tasks."""

import datetime
import json
from pathlib import Path

from cases import call

__all__ = ["cases", "stock_start", "tools"]

today = datetime.date.today()
tomorrow = (today + datetime.timedelta(days=1)).isoformat()
today_iso = today.isoformat()

settings = json.loads(Path(__file__).with_name("settings.json").read_text())
tools = [
    {"type": "function", "function": {"name": k, "description": "", "parameters": v}}
    for k, v in settings.items()
] + [
    {
        "type": "function",
        "function": {
            "name": "calendar_create_event",
            "description": (
                'Create an event on the default calendar. Use local 24-hour HH:MM. '
                'For 10 AM to 10:15 AM use start="10:00", end="10:15" or start="10:00", '
                "duration_minutes=15. Give exactly one of end (later the same day) or "
                "duration_minutes (15–1440, may cross midnight)."
            ),
            "parameters": {
                "additionalProperties": False,
                "oneOf": [{"required": ["end"]}, {"required": ["duration_minutes"]}],
                "properties": {
                    "date": {"pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$", "type": "string"},
                    "duration_minutes": {"maximum": 1440, "minimum": 15, "type": "integer"},
                    "end": {"pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$", "type": "string"},
                    "location": {"maxLength": 500, "type": "string"},
                    "start": {"pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$", "type": "string"},
                    "title": {"maxLength": 200, "minLength": 1, "type": "string"},
                },
                "required": ["title", "date", "start"],
                "type": "object",
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "calendar_list_events",
            "description": "Lists event occurrences on visible calendars between two dates (inclusive, at most 62 days), in start order.",
            "parameters": {
                "additionalProperties": False,
                "properties": {
                    "from": {"pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$", "type": "string"},
                    "to": {"pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$", "type": "string"},
                },
                "required": ["from", "to"],
                "type": "object",
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "calendar_go_to_date",
            "description": "Moves the calendar view to this date.",
            "parameters": {
                "additionalProperties": False,
                "properties": {
                    "date": {"pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$", "type": "string"},
                },
                "required": ["date"],
                "type": "object",
            },
        },
    },
]

cases = []


def task(group, prompt, answer, *calls):
    cases.append((group, prompt, answer, calls, False))


# Calendar everyday tasks (real Calendar 0.1.26 schema with oneOf)
task(
    "calendar",
    "add a new event to my calendar for tomorrow five PM, Josh birthday",
    "josh|birthday|added|created|scheduled",
    call(
        "calendar_create_event",
        {"event_id": 101},
        title="Josh birthday",
        date=tomorrow,
        start="17:00",
    ),
)
task(
    "calendar",
    "Add a dentist appointment tomorrow at 10:30 AM for 45 minutes.",
    "dentist|10:30|added|created|scheduled",
    call(
        "calendar_create_event",
        {"event_id": 102},
        title="dentist",
        date=tomorrow,
        start="10:30",
        duration_minutes=45,
    ),
)
task(
    "calendar",
    "Schedule Team standup tomorrow from 09:00 to 09:30.",
    "standup|09:00|9:00|added|created|scheduled",
    call(
        "calendar_create_event",
        {"event_id": 103},
        title="standup",
        date=tomorrow,
        start="09:00",
        end="09:30",
    ),
)
task(
    "calendar",
    "Move the calendar view to tomorrow.",
    tomorrow + "|tomorrow|moved|calendar",
    call("calendar_go_to_date", {"date": tomorrow}, date=tomorrow),
)
task(
    "calendar",
    "What events are on my calendar today?",
    "design|review|14:00|2:00",
    call(
        "calendar_list_events",
        {
            "events": [
                {
                    "event_id": 1,
                    "title": "Design review",
                    "calendar": "Home",
                    "date": today_iso,
                    "all_day": False,
                    "start_minute": 840,
                    "end_minute": 900,
                }
            ],
            "truncated": False,
        },
        **{"from": today_iso, "to": today_iso},
    ),
)

stock_start = len(cases)

# Settings toggles & status
for prompt, query, key, current, allowed, desired, receipt in [
    (
        "Switch to dark mode.",
        "theme",
        "appearance/theme",
        "light",
        ["light", "dark"],
        "dark",
        "dark",
    ),
    (
        "Set screen brightness to 55%.",
        "brightness",
        "controls/brightness",
        80,
        {"min": 0, "max": 100},
        55,
        "55",
    ),
    (
        "Turn on Do Not Disturb.",
        "do not disturb",
        "notifications/dnd",
        False,
        [True, False],
        True,
        "on|enabled|disturb",
    ),
]:
    item = {"id": key, "value": current, "editable": True, "allowed": allowed}
    task(
        "settings",
        prompt,
        receipt,
        call("search_settings", {"settings": [item]}, query=query),
        call("set_setting", {"id": key, "value": desired}, id=key, value=desired),
    )

task(
    "status",
    "Which Wi-Fi network am I connected to?",
    "HomeNet",
    call("device_status", {"reading": "HomeNet"}, metric="network"),
)

# Find files & downloads
task(
    "files",
    "List the files in my workspace.",
    "notes.txt|budget.csv",
    call("files_list", {"entries": ["notes.txt", "budget.csv"]}),
)
task(
    "downloads",
    "Find any PDF files I downloaded today.",
    "receipt.pdf",
    call("find_downloads", {"files": ["receipt.pdf"]}, date="today", extension="pdf"),
)

# Open apps
task("launch", "Open Calendar.", "calendar", call("open_app", {"opened": "Calendar"}, app="Calendar"))
task("launch", "Launch Calculator.", "calculator", call("open_app", {"opened": "Calculator"}, app="Calculator"))

# Timers / reminders
task(
    "timer",
    "Set a 12 minute timer for pasta.",
    "timer|12|started|set",
    call("start_timer", {"started": True, "seconds": 720}, seconds=720),
)

# Quick questions (no tool calls)
task("question", "What is the boiling point of water in Celsius?", "100")
task("question", "How many minutes are in two and a half hours?", "150")
