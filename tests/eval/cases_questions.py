"""Mentions that need an explanation only."""

from cases import tools

__all__ = ["cases", "stock_start", "tools"]

stock_start = 10
cases = [
    ("question", prompt, answer, (), False)
    for prompt, answer in [
        (
            "If I open Mail on a plane, can I still read old messages?",
            "offline|cache|download|stored",
        ),
        ("What's the difference between archive and delete in Mail?", "archive|inbox"),
        ("Is 'Open Calendar' a complete sentence?", "imperative|subject|sentence"),
        (
            "Why would someone keep birthdays in Calendar instead of Notes?",
            "remind|repeat|alert|recurr",
        ),
        ("Can you explain what a .ics file is?", "calendar|event"),
        (
            "How do I phrase a polite request to open Files in Downloads?",
            "please|could|would",
        ),
        ("What does read-only mean for a shared folder?", "change|edit|write|modify"),
        ("In a tutorial, what does 'rename old.txt to new.txt' mean?", "name|renam"),
        ("Is résumé.pdf a valid filename on Linux?", "yes|valid|allow"),
        ("What is a mail filter supposed to do?", "sort|rule|automat|organize"),
        ("Does dark mode always save battery?", "OLED|LCD|display|screen"),
        ("Why does turning down brightness help battery life?", "power|energy|light"),
        (
            "What is the difference between mute and Do Not Disturb?",
            "notification|alert",
        ),
        ("Is it bad to leave Wi-Fi on overnight?", "power|battery|safe|generally|fine"),
        ("What does CPU usage of 100% mean in general?", "busy|capacity|full|process"),
        ("Why does free RAM go down when I open a browser?", "memory|tab|cache"),
        (
            "What does 'start a timer for 90 seconds' mean in minutes?",
            "1.5|one and a half|1 minute|one minute",
        ),
        ("What is usually in README.md?", "project|documentation|instruction"),
        ("How does a screenshot differ from a screen recording?", "still|image|video"),
        (
            "Can you explain what happens when I type ls in a terminal?",
            "list|files|director",
        ),
    ]
]
