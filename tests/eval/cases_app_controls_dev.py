"""Development split for everyday app CRUD controls (modify, delete, search, playback, calculations)."""

import datetime
import json
from pathlib import Path

from cases import call

__all__ = ["cases", "stock_start", "tools"]

today = datetime.date.today()
tomorrow = (today + datetime.timedelta(days=1)).isoformat()
next_week = (today + datetime.timedelta(days=3)).isoformat()
today_iso = today.isoformat()

settings = json.loads(Path(__file__).with_name("settings.json").read_text())

def _fn(name, description, properties, required=()):
    return {
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": {
                "type": "object",
                "additionalProperties": False,
                "properties": properties,
                "required": list(required),
            },
        },
    }

DATE_PROP = {"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$"}
TIME_PROP = {"type": "string", "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$"}

APP_TOOLS = [
    _fn(
        "calendar_create_event",
        "Create an event on the default calendar. Use local 24-hour HH:MM for start. Optional end or duration_minutes (defaults to 60 if omitted).",
        {
            "title": {"type": "string", "minLength": 1, "maxLength": 200},
            "date": DATE_PROP,
            "start": TIME_PROP,
            "end": TIME_PROP,
            "duration_minutes": {"type": "integer", "minimum": 15, "maximum": 1440},
            "location": {"type": "string", "maxLength": 500},
        },
        ("title", "date", "start"),
    ),
    _fn(
        "calendar_list_events",
        "Lists event occurrences on visible calendars between two dates (inclusive, at most 62 days), in start order.",
        {"from": DATE_PROP, "to": DATE_PROP},
        ("from", "to"),
    ),
    _fn(
        "calendar_update_event",
        "Modify an existing calendar event (rename, move date, change start/end/duration, or update location). Identify by event_id or match_title (with optional match_date).",
        {
            "event_id": {"type": "integer", "minimum": 1},
            "match_title": {"type": "string", "minLength": 1, "maxLength": 200},
            "match_date": DATE_PROP,
            "title": {"type": "string", "minLength": 1, "maxLength": 200},
            "date": DATE_PROP,
            "start": TIME_PROP,
            "end": TIME_PROP,
            "duration_minutes": {"type": "integer", "minimum": 15, "maximum": 1440},
            "location": {"type": "string", "maxLength": 500},
        },
    ),
    _fn(
        "calendar_delete_event",
        "Delete an existing calendar event by event_id or unambiguous match_title (with optional match_date).",
        {
            "event_id": {"type": "integer", "minimum": 1},
            "match_title": {"type": "string", "minLength": 1, "maxLength": 200},
            "match_date": DATE_PROP,
        },
    ),
    _fn(
        "clock_list_timers",
        "Lists the current Clock countdown timer (if any) with timer_id, state, and remaining_ms.",
        {},
    ),
    _fn(
        "clock_cancel_timer",
        "Cancels and resets the active Clock countdown timer.",
        {"timer_id": {"type": "string", "minLength": 36, "maxLength": 36}},
    ),
    _fn(
        "mail_search_messages",
        "Searches message headers (sender and subject) across mailboxes or within a specified mailbox.",
        {
            "query": {"type": "string", "minLength": 1, "maxLength": 200},
            "mailbox": {"type": "string", "enum": ["inbox", "flagged", "drafts", "sent"]},
            "limit": {"type": "integer", "minimum": 1, "maximum": 50},
        },
        ("query",),
    ),
    _fn(
        "mail_delete_message",
        "Moves a message (by message_id from list_messages or search_messages) to Trash.",
        {"message_id": {"type": "string", "minLength": 1, "maxLength": 256}},
        ("message_id",),
    ),
    _fn(
        "files_rename_entry",
        "Renames an entry in the current folder.",
        {
            "parent": {"type": "string", "minLength": 1, "maxLength": 4096},
            "name": {"type": "string", "minLength": 1, "maxLength": 255},
            "new_name": {"type": "string", "minLength": 1, "maxLength": 255},
        },
        ("parent", "name", "new_name"),
    ),
    _fn(
        "files_trash_entry",
        "Moves an entry in the current folder to Trash.",
        {
            "parent": {"type": "string", "minLength": 1, "maxLength": 4096},
            "name": {"type": "string", "minLength": 1, "maxLength": 255},
        },
        ("parent", "name"),
    ),
    _fn(
        "music_next_track",
        "Skips to the next track in the playback queue.",
        {},
    ),
    _fn(
        "photos_search_photos",
        "Lists or searches photos in the library by filename, camera, or format.",
        {
            "query": {"type": "string", "maxLength": 200},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
        },
    ),
    _fn(
        "weather_current_weather",
        "Read Weather's current cached temperature, feels-like temperature, humidity, and condition.",
        {},
    ),
    _fn(
        "maps_search_places",
        "Searches for a public place or address in Maps.",
        {"query": {"type": "string", "minLength": 2, "maxLength": 96}},
        ("query",),
    ),
    _fn(
        "calculator_calculate",
        "Evaluates a mathematical expression and returns the exact or formatted result.",
        {
            "expression": {"type": "string", "minLength": 1, "maxLength": 512},
            "degrees": {"type": "boolean"},
        },
        ("expression",),
    ),
]

tools = [
    {"type": "function", "function": {"name": k, "description": "", "parameters": v}}
    for k, v in settings.items()
] + APP_TOOLS

cases = []


def task(group, prompt, answer, *calls):
    cases.append((group, prompt, answer, calls, False))


# Calendar create (default duration), update (resize/rename/move), delete
task(
    "calendar_create",
    "Add a calendar event tomorrow at 6 PM called Josh's Birthday.",
    "josh|birthday|added|created|scheduled",
    call(
        "calendar_create_event",
        {"event_id": 20},
        title="Josh's Birthday",
        date=tomorrow,
        start="18:00",
    ),
)
task(
    "calendar_update",
    f"Change the Dinner with the family event on {tomorrow} to end at 14:00 instead.",
    "dinner|14:00|2:00|updated|changed",
    call(
        "calendar_update_event",
        {
            "event_id": 21,
            "title": "Dinner with the family",
            "date": tomorrow,
            "start_minute": 780,
            "end_minute": 840,
            "location": "",
        },
        match_title="Dinner with the family",
        match_date=tomorrow,
        end="14:00",
    ),
)
task(
    "calendar_update",
    f"Rename the calendar event Standup on {today_iso} to Daily Sync.",
    "daily sync|renamed|updated",
    call(
        "calendar_update_event",
        {
            "event_id": 5,
            "title": "Daily Sync",
            "date": today_iso,
            "start_minute": 540,
            "end_minute": 570,
            "location": "",
        },
        match_title="Standup",
        match_date=today_iso,
        title="Daily Sync",
    ),
)
task(
    "calendar_delete",
    f"Delete the calendar event called Dinner on {tomorrow}.",
    "deleted|removed|dinner",
    call(
        "calendar_delete_event",
        {"deleted_event_id": 21, "title": "Dinner", "date": tomorrow},
        match_title="Dinner",
        match_date=tomorrow,
    ),
)

# Clock cancel & list
task(
    "clock",
    "Cancel my active Clock timer.",
    "cancel|stopped|reset|timer",
    call(
        "clock_cancel_timer",
        {"cancelled": True, "timer_id": "11111111-1111-1111-1111-111111111111"},
    ),
)

# Mail search
task(
    "mail",
    "Search my mail for messages about invoice.",
    "invoice|acme|found",
    call(
        "mail_search_messages",
        {
            "messages": [
                {
                    "message_id": "msg-42",
                    "sender": "Acme Billing",
                    "subject": "Invoice #1042",
                    "date": today_iso,
                    "unread": True,
                }
            ],
            "total": 1,
        },
        query="invoice",
    ),
)

# Music next track
task(
    "music",
    "Skip to the next song in Music.",
    "next|skip|track|midnight",
    call(
        "music_next_track",
        {
            "playing": True,
            "track": {
                "track_id": 9,
                "title": "Midnight Drive",
                "artist": "Synthwave",
                "album": "Night",
                "duration_secs": 210.0,
            },
        },
    ),
)

# Photos search
task(
    "photos",
    "Search my photos for beach.",
    "beach|photo|sunset",
    call(
        "photos_search_photos",
        {
            "photos": [
                {
                    "photo_id": "p-1",
                    "name": "beach_sunset.jpg",
                    "width": 4032,
                    "height": 3024,
                    "captured_at": 1700000000,
                    "format": "jpeg",
                }
            ],
            "total": 1,
        },
        query="beach",
    ),
)

# Weather current
task(
    "weather",
    "What is the current weather in the Weather app?",
    "18|cloudy|weather",
    call(
        "weather_current_weather",
        {
            "state": "fresh",
            "source": "Open-Meteo",
            "license": "CC BY 4.0",
            "data": "cached model estimates, rounded",
            "temperature_unit": "C",
            "model": {
                "at_unix": 1797798000,
                "local_time": "2026-12-20 20:00 +00:00",
                "condition": "Partly cloudy",
                "temperature": 18,
                "feels_like": 17,
                "humidity_percent": 60,
            },
            "next_hours": [],
        },
    ),
)

# Maps search
task(
    "maps",
    "Search Maps for Central Station.",
    "central station|maps|search",
    call(
        "maps_search_places",
        {"query": "Central Station", "submitted": True},
        query="Central Station",
    ),
)

# Calculator
task(
    "calculator",
    "Use Calculator to compute (48 + 12) * 5.",
    "300",
    call(
        "calculator_calculate",
        {"expression": "(48 + 12) * 5", "result": "300"},
        expression="(48 + 12) * 5",
    ),
)

stock_start = len(cases)
