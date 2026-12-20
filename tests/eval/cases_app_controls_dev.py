"""Development split for everyday app CRUD controls using the real full app catalog."""

import datetime
import json
from pathlib import Path

from cases import call

__all__ = ["cases", "catalog", "stock_start", "tools"]

today = datetime.date.today()
tomorrow = (today + datetime.timedelta(days=1)).isoformat()
today_iso = today.isoformat()

catalog = json.loads(Path(__file__).with_name("app_catalog.json").read_text())
tools = catalog["settings"]

cases = []


def task(group, prompt, answer, *calls):
    cases.append((group, prompt, answer, calls, False))


# Calendar create (default duration), update (resize/rename), delete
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

# Clock list
task(
    "clock",
    "List my active Clock timers.",
    "timer|running|remaining",
    call(
        "clock_list_timers",
        {
            "timers": [
                {
                    "timer_id": "11111111-1111-1111-1111-111111111111",
                    "remaining_ms": 120000,
                    "state": "running",
                }
            ]
        },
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

# Music next track (via playback_control)
task(
    "music",
    "Skip to the next song in Music.",
    "next|skip|track|midnight",
    call(
        "music_playback_control",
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
        action="next",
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

# Weather forecast
task(
    "weather",
    "What is the current weather in the Weather app?",
    "18|cloudy|weather",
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
