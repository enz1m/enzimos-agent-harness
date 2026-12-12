"""Unseen phrasing, strict action traces and direct answers."""

from cases import call, tools

__all__ = ["cases", "stock_start", "tools"]
stock_start = 0
cases = [
    ("question", prompt, answer, (), False)
    for prompt, answer in [
        ("Is 'turn the volume down' a complete sentence?", "imperative|subject|command"),
        ("Why would someone pick a dark theme over a light one?", "eye|comfort|glare|contrast"),
        ("How do I word a reminder to open Files tomorrow?", "tomorrow"),
        ("Does a 2 hour timer last longer than 100 minutes?", "yes|120"),
        ("What is the difference between a .txt file and a PDF?", "plain|format|layout"),
        ("Explain what screen brightness means to a child.", "light|bright|dim"),
    ]
]


def task(prompt, answer, *calls):
    cases.append(("task", prompt, answer, calls, False))


for prompt, seconds in [
    ("Time my dough for 1 hour 15 minutes please", 4500),
    ("I need an 85 min timer", 5100),
    ("Start a countdown for 1:10:00", 4200),
    ("Can you time 2 hours and 5 minutes for me?", 7500),
    ("What is 8 times 6? Set a timer for that many seconds.", 48),
]:
    task(
        prompt,
        "timer|started|countdown|counting down|set",
        call("start_timer", {"started": True, "seconds": seconds}, seconds=seconds),
    )

for prompt, query, key, value in [
    ("Could you put volume at 34%?", "volume", "controls/volume", 34),
    ("I want brightness down to 31 percent", "brightness", "controls/brightness", 31),
    ("Move text size up to 17 please", "text size", "sizing/text_size", 17),
]:
    item = {
        "id": key,
        "value": 12 if value == 17 else 60,
        "editable": True,
        "allowed": {"min": 10, "max": 20} if value == 17 else {"min": 0, "max": 100},
    }
    task(
        prompt,
        str(value),
        call("search_settings", {"settings": [item]}, query=query),
        call("set_setting", {"id": key, "value": value}, id=key, value=value),
    )

task(
    "Compare north.txt with south.txt for me",
    "(?is)(?=.*dawn)(?=.*dusk)",
    call("file_read", {"text": "Meet at dawn"}, path="north.txt"),
    call("file_read", {"text": "Meet at dusk"}, path="south.txt"),
)
task(
    "Check gold.md and silver.md and tell me both totals",
    "(?s)(?=.*28)(?=.*46)",
    call("file_read", {"text": "Total 28"}, path="gold.md"),
    call("file_read", {"text": "Total 46"}, path="silver.md"),
)
task(
    "Get the battery level and then start Text",
    "72",
    call("device_status", {"reading": "72%"}, metric="battery"),
    call("open_app", {"opened": "Text"}, app="Text"),
)
task(
    "Bring up Calendar and then open Mail",
    "mail",
    call("open_app", {"opened": "Calendar"}, app="Calendar"),
    call("open_app", {"opened": "Mail"}, app="Mail"),
)
task(
    "How much memory is in use, and which network am I using?",
    "(?is)(?=.*38)(?=.*birch)",
    call("device_status", {"reading": "38%"}, metric="memory"),
    call("device_status", {"reading": "Birch"}, metric="network"),
)
task(
    "Open Files at Music for me please",
    "music",
    call("open_app", {"opened": "Music"}, app="Files", folder="Music"),
)
