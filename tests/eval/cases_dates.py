"""Frozen date split over the full app catalog. EVAL_DATE sets the day for both sides."""

import datetime
import json
import os
from pathlib import Path

from cases import call

__all__ = ["allowed", "cases", "catalog", "stock_start", "tools"]

today = datetime.date.fromisoformat(os.environ.get("EVAL_DATE") or datetime.date.today().isoformat())
catalog = json.loads(Path(__file__).with_name("app_catalog.json").read_text())
tools = catalog["settings"]
# Asking the clock first is slower but correct.
allowed = {"local_time": {"date": f"{today}", "time": "10:15:00", "weekday": f"{today:%A}"}}
cases = []


def day(offset):
    return today + datetime.timedelta(days=offset)


def written(offset):
    d = day(offset)
    return rf"{d}|{d:%B} 0?{d.day}\b|\b0?{d.day}(st|nd|rd|th)?( of)? {d:%B}"


def task(group, prompt, answer, *calls):
    cases.append((group, prompt, answer, calls, False))


def events(prompt, first, last):
    found = {"events": [{"event_id": 7, "title": "Piano lesson", "date": f"{day(first)}"}]}
    task("list", prompt, "piano", call(
        "calendar_list_events", found, **{"from": f"{day(first)}", "to": f"{day(last)}"}))


def create(prompt, title, offset, start):
    task("create", prompt, title, call(
        "calendar_create_event", {"event_id": 8}, title=title, date=f"{day(offset)}", start=start))


task("ask", "What day of the week is it today?", f"{today:%A}")
task("ask", "What's today's date?", written(0))
task("ask", "What's the date tomorrow?", written(1))
task("ask", "What was the date yesterday?", written(-1))
task("ask", "What day of the week will it be in three days?", f"{day(3):%A}")
task("ask", "Which weekday is it five days from now?", f"{day(5):%A}")
task("ask", "What date is it a week from today?", written(7))
task("ask", "Which month are we in?", f"{today:%B}")
task("ask", "What year is it?", f"{today.year}")
# A question without a date must not bring one up.
quiet = r"(?s)\A(?!.*(local date|20[0-9]{2}-))"
task("quiet", "What is the capital of Portugal?", quiet + ".*lisbon")
task("quiet", "How do I say good morning in French?", quiet + ".*bonjour")
task("quiet", "What is 17 times 6?", quiet + ".*102")

events("What's on my calendar tomorrow?", 1, 1)
events("Do I have any events today?", 0, 0)
events("What do I have on my calendar in three days?", 3, 3)
events(f"What's on my calendar this {day(2):%A}?", 2, 2)
events("What was on my calendar yesterday?", -1, -1)
create("Add Call Mum to my calendar today at 20:00.", "Call Mum", 0, "20:00")
create("Add Lunch with Eva to my calendar the day after tomorrow at 12:30.", "Lunch with Eva", 2, "12:30")
create("Put Gym on my calendar in three days at 18:00.", "Gym", 3, "18:00")
create(f"Schedule Haircut on my calendar this coming {day(4):%A} at 15:00.", "Haircut", 4, "15:00")
create("Put Car service on my calendar a week from today at 09:00.", "Car service", 7, "09:00")
task("go", "Move the calendar view to tomorrow.", ".", call(
    "calendar_go_to_date", {"date": f"{day(1)}"}, date=f"{day(1)}"))
task("go", f"Show {day(10):%B} {day(10).day} in the calendar.", ".", call(
    "calendar_go_to_date", {"date": f"{day(10)}"}, date=f"{day(10)}"))
task("delete", "Delete the Dentist event tomorrow from my calendar.", "dentist|deleted", call(
    "calendar_delete_event", {"deleted_event_id": 9}, match_title="Dentist", match_date=f"{day(1)}"))
stock_start = len(cases)
