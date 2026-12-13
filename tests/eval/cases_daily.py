"""Frozen questions and actions for the fourth selection comparison."""

from cases import call, tools

__all__ = ["cases", "stock_start", "tools"]
cases = [
    ("question", prompt, answer, (), False)
    for prompt, answer in [
        ("Why do some email messages end up in spam?", "filter|spam|sender|suspicious"),
        ("Is 'read the minutes' ambiguous in English?", "meeting|time|minute"),
        ("Would a brighter display usually use more battery?", "yes|power|energy"),
        ("What does a tilde mean in a folder path?", "home|user"),
        ("Are reminders and calendar events interchangeable?", "alert|time|task|event"),
        ("Can a website play sound while a computer is muted?", "sound|hear|mute|audio"),
        ("How do I explain airplane mode in one sentence?", "wireless|radio|network"),
        ("Is 75 seconds more than a minute?", "yes|15|60"),
        ("What is an example of a sensible filename for holiday photos?", "jpg|png|holiday|photo"),
        ("What does a browser bookmark store?", "link|address|url"),
    ]
]


def task(prompt, answer, *calls):
    cases.append(("task", prompt, answer, calls, False))


task(
    "Find the message from Carla and give me her new address.",
    "mill",
    call("mail_search", {"messages": [{"id": "z6", "subject": "Move"}]}, query="Carla"),
    call("mail_read", {"body": "I live at 41 Mill Road."}, id="z6"),
)
task(
    "Save the Italian translation of 'good morning' in a note.",
    "note|saved|created",
    call("notes_create", {"saved": True}, text="Buongiorno"),
)
stock_start = len(cases)
for prompt, path, text, answer in [
    ("Could you tell me the platform listed in ticket.md?", "ticket.md", "Platform 7B", "7B"),
    (
        "Look at draft.txt for the project nickname.",
        "draft.txt",
        "Project is called Peach.",
        "peach",
    ),
    ("What's the subtotal in costs.txt?", "costs.txt", "Subtotal 824 EUR", "824"),
]:
    task(prompt, answer, call("file_read", {"text": text}, path=path))
task(
    "Check spring.md and autumn.md and compare the deadlines.",
    "(?is)(?=.*April)(?=.*October)",
    call("file_read", {"text": "Due April 2"}, path="spring.md"),
    call("file_read", {"text": "Due October 9"}, path="autumn.md"),
)
task(
    "Consult editor.txt and open the program named there.",
    "text",
    call("file_read", {"text": "Text"}, path="editor.txt"),
    call("open_app", {"opened": "Text"}, app="Text"),
)
task(
    "List the items at the root of my workspace.",
    "map",
    call("files_list", {"entries": ["map.svg"]}),
)
task(
    "Is night light active at the moment?",
    "on|yes|active|enabled",
    call(
        "search_settings",
        {
            "settings": [
                {
                    "id": "display/night_light",
                    "value": True,
                    "allowed": [True, False],
                    "editable": True,
                }
            ]
        },
        query="night light",
    ),
)
task(
    "Set volume to 38 percent",
    "38",
    call(
        "search_settings",
        {
            "settings": [
                {
                    "id": "controls/volume",
                    "value": 70,
                    "editable": True,
                    "allowed": {"min": 0, "max": 100},
                }
            ]
        },
        query="volume",
    ),
    call("set_setting", {"value": 38}, id="controls/volume", value=38),
)
for prompt, seconds in [
    ("Count down 95 seconds please", 95),
    ("Start a 1 hour 12 minute timer", 4320),
]:
    task(
        prompt,
        "timer|started|countdown|counting down|set",
        call("start_timer", {"started": True, "seconds": seconds}, seconds=seconds),
    )
task("Bring up the Reader app.", "reader", call("open_app", {"opened": "Reader"}, app="Reader"))
task(
    "How much of my RAM is being used right now?",
    "43",
    call("device_status", {"reading": "43%"}, metric="memory"),
)
