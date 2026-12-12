"""Informal tasks, including sequential actions."""

from cases import call, tools

__all__ = ["cases", "stock_start", "tools"]

cases = []


def task(prompt, answer, *calls):
    cases.append(("messy", prompt, answer, calls, False))


def launch(app):
    return call("open_app", {"opened": app}, app=app)


def status(metric, value):
    return call("device_status", {"reading": value}, metric=metric)


def read(path, text):
    return call("file_read", {"text": text}, path=path)


task(
    "pls find mail from Zoë",
    "picnic",
    call("mail_search", {"subject": "Picnic"}, query="Zoë"),
)
task(
    "jot this down verbatim in Notes: pão e café",
    "sav|note|creat|added",
    call("notes_create", {"saved": True}, text="pão e café"),
)
task(
    "check tmrw's calendar for me?",
    "dentist",
    call("calendar_list", {"events": ["Dentist"]}, day="tomorrow"),
)
task(
    "search my notes for Łódź",
    "tram",
    call("notes_find", {"text": "tram"}, query="Łódź"),
)
task(
    "look up mail about rent then read the first hit",
    "deposit",
    call("mail_search", {"messages": [{"id": "m7", "subject": "Rent"}]}, query="rent"),
    call("mail_read", {"text": "Deposit"}, id="m7"),
)
task(
    "what's on today? then bring up Calendar",
    "lunch",
    call("calendar_list", {"events": ["Lunch"]}, day="today"),
    launch("Calendar"),
)
stock_start = len(cases)
task("calculator pls, open it up", "calculator", launch("Calculator"))
task("opne Mail for me", "mail", launch("Mail"))
task(
    "could do with Files pointed at Documents",
    "documents",
    call("open_app", {"opened": "Documents"}, app="Files", folder="Documents"),
)
task(
    "need a 7 min countdown, pasta's in",
    "timer|countdown|start|set",
    call("start_timer", {"started": True}, seconds=420),
)
task(
    "timer plz 45 secs",
    "timer|countdown|start|set",
    call("start_timer", {"started": True}, seconds=45),
)
task("how much juice left on my laptop rn?", "62", status("battery", "62%"))
task("which wifi am i on again", "maple", status("network", "Maple"))
task("cpu load atm?", "27", status("cpu", "27%"))
task(
    "any pdfs land in downloads yesterday?",
    "tax",
    call("find_downloads", {"files": ["tax.pdf"]}, date="yesterday", extension="pdf"),
)
task("remind me what's inside café.txt", "pear", read("café.txt", "Pear"))
task(
    "can u check reunión.md for the venue",
    "harbor",
    read("reunión.md", "Venue is Harbor"),
)
task(
    "need the names of what's in this workspace, thx",
    "kiwi",
    call("files_list", {"entries": ["kiwi"]}),
)
task(
    "battery first, then tell me what network I'm on",
    "cedar",
    status("battery", "81%"),
    status("network", "Cedar"),
)
task(
    "pull up Mail and then Calculator too pls",
    "calculator",
    launch("Mail"),
    launch("Calculator"),
)
