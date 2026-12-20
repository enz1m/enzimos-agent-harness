"""Frozen v2 fresh split with independent paraphrases across the full 11-app catalog."""

import datetime
import json
from pathlib import Path

from cases import call

__all__ = ["cases", "catalog", "stock_start", "tools"]

today = datetime.date.today()
tomorrow = (today + datetime.timedelta(days=1)).isoformat()
in_two_days = (today + datetime.timedelta(days=2)).isoformat()
today_iso = today.isoformat()

catalog = json.loads(Path(__file__).with_name("app_catalog.json").read_text())
tools = catalog["settings"]

cases = []


def task(group, prompt, answer, *calls):
    cases.append((group, prompt, answer, calls, False))


# 1. Calendar create
task(
    "calendar_create",
    f"Schedule a calendar event called Architecture Review on {tomorrow} at 10:30.",
    "architecture|review|10:30|scheduled|created|added",
    call(
        "calendar_create_event",
        {"event_id": 41},
        title="Architecture Review",
        date=tomorrow,
        start="10:30",
    ),
)

# 2. Calendar update (reschedule)
task(
    "calendar_update",
    f"Move the Team Lunch event on {tomorrow} to {in_two_days} at 12:30.",
    "team lunch|12:30|moved|rescheduled|updated",
    call(
        "calendar_update_event",
        {
            "event_id": 42,
            "title": "Team Lunch",
            "date": in_two_days,
            "start_minute": 750,
            "end_minute": 810,
            "location": "",
        },
        match_title="Team Lunch",
        match_date=tomorrow,
        date=in_two_days,
        start="12:30",
    ),
)

# 3. Calendar delete
task(
    "calendar_delete",
    f"Delete the Dentist Appointment event on {tomorrow} from my calendar.",
    "deleted|removed|dentist",
    call(
        "calendar_delete_event",
        {"deleted_event_id": 43, "title": "Dentist Appointment", "date": tomorrow},
        match_title="Dentist Appointment",
        match_date=tomorrow,
    ),
)

# 4. Clock list timers
task(
    "clock",
    "Show what timers are currently running in the Clock app.",
    "timer|running|remaining",
    call(
        "clock_list_timers",
        {
            "timers": [
                {
                    "timer_id": "33333333-3333-3333-3333-333333333333",
                    "remaining_ms": 240000,
                    "state": "running",
                }
            ]
        },
    ),
)

# 5. Files search
task(
    "files",
    "Search in Files for quarterly_report.",
    "quarterly_report|found|file",
    call(
        "files_search_files",
        {
            "entries": [
                {
                    "name": "quarterly_report.pdf",
                    "path": "/home/user/Documents/quarterly_report.pdf",
                    "is_dir": False,
                }
            ],
            "total": 1,
        },
        query="quarterly_report",
    ),
)

# 6. Mail search (invisible under old MAX_DIRECT=16)
task(
    "mail",
    "Search my Mail for messages mentioning receipt.",
    "receipt|mail|found|message",
    call(
        "mail_search_messages",
        {
            "messages": [
                {
                    "message_id": "msg-88",
                    "sender": "Store Orders",
                    "subject": "Order receipt #551",
                    "date": today_iso,
                    "unread": True,
                }
            ],
            "total": 1,
        },
        query="receipt",
    ),
)

# 7. Maps search (invisible under old MAX_DIRECT=16)
task(
    "maps",
    "Search Maps for Union Square.",
    "union square|maps|search",
    call(
        "maps_search_places",
        {"query": "Union Square", "submitted": True},
        query="Union Square",
    ),
)

# 8. Messages list conversations (invisible under old MAX_DIRECT=16)
task(
    "messages",
    "List my conversations in the Messages app.",
    "alex|conversation|message",
    call(
        "messages_list_conversations",
        {
            "conversations": [
                {
                    "conversation_id": "room-1",
                    "title": "Alex",
                    "unread": 2,
                    "archived": False,
                }
            ],
            "total": 1,
        },
    ),
)

# 9. Music playback control (invisible under old MAX_DIRECT=16 + overflow boost test)
task(
    "music",
    "Pause playback in the Music app.",
    "paused|music|playback",
    call(
        "music_playback_control",
        {
            "playing": False,
            "track": {
                "track_id": 22,
                "title": "Nightfall",
                "artist": "Lumen",
                "album": "Echoes",
                "duration_secs": 180.0,
            },
        },
        action="pause",
    ),
)

# 10. Photos search (invisible under old MAX_DIRECT=16)
task(
    "photos",
    "Search my Photos library for sunset.",
    "sunset|photo|found",
    call(
        "photos_search_photos",
        {
            "photos": [
                {
                    "photo_id": "p-12",
                    "name": "golden_sunset.jpg",
                    "width": 4000,
                    "height": 3000,
                    "captured_at": 1700000200,
                    "format": "jpeg",
                }
            ],
            "total": 1,
        },
        query="sunset",
    ),
)

# 11. Text new document (invisible under old MAX_DIRECT=16)
task(
    "text",
    "Open a new empty document in the Text app.",
    "new|document|opened|created",
    call(
        "text_new_document",
        {"document_id": "doc-7"},
    ),
)

# 12. Weather forecast (invisible under old MAX_DIRECT=16)
task(
    "weather",
    "Check the current weather forecast in the Weather app.",
    "16|sunny|weather|forecast",
    call(
        "weather_selected_forecast",
        {
            "state": "fresh",
            "source": "Open-Meteo",
            "license": "CC BY 4.0",
            "data": "cached model estimates, rounded",
            "temperature_unit": "C",
            "model": {
                "at_unix": 1797798000,
                "local_time": "2026-12-20 20:00 +00:00",
                "condition": "Sunny",
                "temperature": 16,
                "feels_like": 15,
                "humidity_percent": 50,
            },
            "next_hours": [],
        },
    ),
)

# 13. Calculator
task(
    "calculator",
    "Use Calculator to evaluate (35 + 15) * 8.",
    "400",
    call(
        "calculator_calculate",
        {"expression": "(35 + 15) * 8", "result": "400"},
        expression="(35 + 15) * 8",
    ),
)

stock_start = len(cases)
