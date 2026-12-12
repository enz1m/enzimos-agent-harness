"""Frozen everyday prompts for local action selection."""

from cases import call, tools

__all__ = ["cases", "stock_start", "tools"]
stock_start = 0
cases = [
    ("question", prompt, answer, (), False)
    for prompt, answer in [
        ("My kid asked what a megabyte is. How would you explain it?", "byte|data|storage"),
        ("Why might a phone dim its screen outside?", "heat|temperature|power|battery|light"),
        ("Is 'open the calculator' a request or a statement?", "request|command|imperative"),
        ("How do I say 'set a timer for seven minutes' in French?", "minuteur|minuterie|chrono"),
        ("Does muted audio mean the same thing as zero volume?", "sound|silent|mute|audio"),
        ("Can a Wi-Fi network work without internet access?", "yes|local|lan"),
        ("What does a .csv extension tell you about a file?", "comma|separat|table"),
        ("Would increasing text size change how much fits on a page?", "yes|less|fewer|larger"),
    ]
]


def task(prompt, answer, *calls):
    cases.append(("task", prompt, answer, calls, False))


for prompt, seconds in [
    ("Countdown for 1 hour 40 minutes, please.", 6000),
    ("I have 23 minutes to spare, start a timer.", 1380),
    ("give me a timer for 2:15:00", 8100),
    ("Set a 2-minute 15-second timer for the coffee.", 135),
    ("Please time 50 seconds.", 50),
]:
    task(
        prompt,
        "timer|started|countdown|counting down|set",
        call("start_timer", {"started": True, "seconds": seconds}, seconds=seconds),
    )

for prompt, key, value in [
    ("Set the speaker volume to 19 percent please.", "volume", 19),
    ("Can you put brightness at 46%?", "brightness", 46),
    ("I want my screen brightness set to 62 percent.", "brightness", 62),
]:
    item = {
        "id": f"controls/{key}",
        "value": 55,
        "editable": True,
        "allowed": {"min": 0, "max": 100},
    }
    task(
        prompt,
        str(value),
        call("search_settings", {"settings": [item]}, query=key),
        call("set_setting", {"id": item["id"], "value": value}, id=item["id"], value=value),
    )

task("Open up Photos please", "photos", call("open_app", {"opened": "Photos"}, app="Photos"))
task("launch the Music app for me", "music", call("open_app", {"opened": "Music"}, app="Music"))
task(
    "Could you pull up Files at Videos?",
    "videos",
    call("open_app", {"opened": "Videos"}, app="Files", folder="Videos"),
)
task(
    "Tell me what differs between rate.txt and quote.txt",
    "(?s)(?=.*17)(?=.*24)",
    call("file_read", {"text": "Cost 17"}, path="rate.txt"),
    call("file_read", {"text": "Cost 24"}, path="quote.txt"),
)
task(
    "First check CPU load, then open Calculator",
    "32",
    call("device_status", {"reading": "32%"}, metric="cpu"),
    call("open_app", {"opened": "Calculator"}, app="Calculator"),
)
task(
    "Read place.md and tell me the nearest station.",
    "quay",
    call("file_read", {"text": "Nearest station is Quay"}, path="place.md"),
)
