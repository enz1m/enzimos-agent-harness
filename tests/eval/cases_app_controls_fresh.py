"""Frozen fresh split with independent paraphrases for everyday app CRUD controls."""

import datetime

from cases import call
from cases_app_controls_dev import tools

__all__ = ["cases", "stock_start", "tools"]

today = datetime.date.today()
tomorrow = (today + datetime.timedelta(days=1)).isoformat()
in_two_days = (today + datetime.timedelta(days=2)).isoformat()
today_iso = today.isoformat()

cases = []


def task(group, prompt, answer, *calls):
    cases.append((group, prompt, answer, calls, False))


task(
    "calendar_create",
    f"Put Dentist visit on my calendar for {tomorrow} at 09:30.",
    "dentist|09:30|9:30|added|created|scheduled",
    call(
        "calendar_create_event",
        {"event_id": 31},
        title="Dentist visit",
        date=tomorrow,
        start="09:30",
    ),
)
task(
    "calendar_update",
    f"Reschedule the Project Kickoff event on {tomorrow} to {in_two_days} at 11:00.",
    "kickoff|11:00|rescheduled|moved|updated",
    call(
        "calendar_update_event",
        {
            "event_id": 32,
            "title": "Project Kickoff",
            "date": in_two_days,
            "start_minute": 660,
            "end_minute": 720,
            "location": "",
        },
        match_title="Project Kickoff",
        match_date=tomorrow,
        date=in_two_days,
        start="11:00",
    ),
)
task(
    "calendar_delete",
    f"Remove the Old Dentist event on {tomorrow} from my calendar.",
    "removed|deleted|dentist",
    call(
        "calendar_delete_event",
        {"deleted_event_id": 33, "title": "Old Dentist", "date": tomorrow},
        match_title="Old Dentist",
        match_date=tomorrow,
    ),
)
task(
    "clock",
    "Check what timers are running in Clock.",
    "timer|running|remaining",
    call(
        "clock_list_timers",
        {
            "timers": [
                {
                    "timer_id": "22222222-2222-2222-2222-222222222222",
                    "remaining_ms": 180000,
                    "state": "running",
                }
            ]
        },
    ),
)
task(
    "mail",
    "Find emails from Sarah in Mail.",
    "sarah|found|email|message",
    call(
        "mail_search_messages",
        {
            "messages": [
                {
                    "message_id": "msg-77",
                    "sender": "Sarah",
                    "subject": "Weekend plans",
                    "date": today_iso,
                    "unread": False,
                }
            ],
            "total": 1,
        },
        query="Sarah",
    ),
)
task(
    "music",
    "Play the next track in Music.",
    "next|track|horizon",
    call(
        "music_next_track",
        {
            "playing": True,
            "track": {
                "track_id": 14,
                "title": "Horizon",
                "artist": "Aurora",
                "album": "Dawn",
                "duration_secs": 195.0,
            },
        },
    ),
)
task(
    "photos",
    "Look for mountain pictures in my Photos library.",
    "mountain|photo|alp",
    call(
        "photos_search_photos",
        {
            "photos": [
                {
                    "photo_id": "p-9",
                    "name": "mountain_hike.jpg",
                    "width": 4000,
                    "height": 3000,
                    "captured_at": 1700000100,
                    "format": "jpeg",
                }
            ],
            "total": 1,
        },
        query="mountain",
    ),
)
task(
    "weather",
    "Check today's current temperature from the Weather app.",
    "14|rain|weather",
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
                "condition": "Light rain",
                "temperature": 14,
                "feels_like": 13,
                "humidity_percent": 75,
            },
            "next_hours": [],
        },
    ),
)
task(
    "maps",
    "Look up Hyde Park in Maps.",
    "hyde park|maps|search",
    call(
        "maps_search_places",
        {"query": "Hyde Park", "submitted": True},
        query="Hyde Park",
    ),
)
task(
    "calculator",
    "Calculate 15 * 24 + 40 in Calculator.",
    "400",
    call(
        "calculator_calculate",
        {"expression": "15 * 24 + 40", "result": "400"},
        expression="15 * 24 + 40",
    ),
)

stock_start = len(cases)
