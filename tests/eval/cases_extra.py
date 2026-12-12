"""Independent questions and tasks for a second measurement."""

from cases import call, tools

__all__ = ["cases", "stock_start", "tools"]
stock_start = 0
cases = [
    ("question", q, answer, (), False)
    for q, answer in [
        ("Are notification badges the same as pop-ups?", "icon|number|badge"),
        (
            "Why do people use a countdown instead of a stopwatch?",
            "down|remaining|limit",
        ),
        ("How do I explain the word folder to a beginner?", "organ|contain|files"),
        (
            "Is 'start a 4 minute timer' an instruction or a question?",
            "instruction|imperative|command",
        ),
        ("Why is Bluetooth different from Wi-Fi?", "range|wireless|distance|network"),
        (
            "Does using two monitors always double power consumption?",
            "depends|power|energy",
        ),
        ("Is project.zip a folder or an archive?", "archive|compressed"),
        ("What does a PDF reader do?", "open|view|display|read"),
        ("Could you describe the difference between CPU and GPU?", "graphics|parallel"),
        ("How can I ask a colleague to open Mail more politely?", "could|please|would"),
    ]
]
for prompt, answer, name, args, data in [
    (
        "launch Text real quick pls",
        "text",
        "open_app",
        {"app": "Text"},
        {"opened": "Text"},
    ),
    (
        "Can I get a countdown going for 12 mins?",
        "timer|started|countdown|set",
        "start_timer",
        {"seconds": 720},
        {"started": True},
    ),
    (
        "how's the battery doing on here?",
        "57",
        "device_status",
        {"metric": "battery"},
        {"reading": "57%"},
    ),
    (
        "Which network did this thing connect to?",
        "spruce",
        "device_status",
        {"metric": "network"},
        {"reading": "Spruce"},
    ),
    (
        "look in Łukasz.txt for the locker code",
        "T81",
        "file_read",
        {"path": "Łukasz.txt"},
        {"text": "Locker T81"},
    ),
    (
        "what day does agenda.txt say the trip is?",
        "Friday",
        "file_read",
        {"path": "agenda.txt"},
        {"text": "Trip on Friday"},
    ),
    (
        "show today's downloads, just the zips",
        "vine",
        "find_downloads",
        {"date": "today", "extension": "zip"},
        {"files": ["vine.zip"]},
    ),
    (
        "bring up Files on the Pictures folder for me",
        "pictures",
        "open_app",
        {"app": "Files", "folder": "Pictures"},
        {"opened": "Pictures"},
    ),
]:
    cases.append(("messy", prompt, answer, (call(name, data, **args),), False))
cases.extend(
    [
        (
            "messy",
            "read one.txt then two.txt and give me both colour names",
            "(?s)blue.*red",
            (
                call("file_read", {"text": "blue"}, path="one.txt"),
                call("file_read", {"text": "red"}, path="two.txt"),
            ),
            False,
        ),
        (
            "messy",
            "check memory usage then bring up Calculator",
            "64",
            (
                call("device_status", {"reading": "64%"}, metric="memory"),
                call("open_app", {"opened": "Calculator"}, app="Calculator"),
            ),
            False,
        ),
    ]
)
