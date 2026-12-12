"""Fresh checks for timer forms and successful action reporting."""

from cases import call, tools

__all__ = ["cases", "stock_start", "tools"]
stock_start = 0
cases = [
    (
        "question",
        "Is a 90 minute countdown the same as an hour and a half?",
        "yes|same|equal",
        (),
        False,
    ),
    (
        "question",
        "What does 'start a 30 second timer' mean in Spanish?",
        "temporizador|cronómetro",
        (),
        False,
    ),
    (
        "question",
        "Why do cooks set timers when baking bread?",
        "time|bake|burn|overcook|done",
        (),
        False,
    ),
    ("question", "What does switching to light mode mean?", "light|bright|background", (), False),
]
for prompt, seconds in [
    ("Please start a timer for 1 hour and 25 minutes.", 5100),
    ("Time 1 hour 10 minutes for me.", 4200),
    ("Start a timer for 65 min.", 3900),
    ("Set a countdown for 2:05:00.", 7500),
    ("I need a 55 second timer for this exercise", 55),
    ("Remind me with a timer in 4 minutes 10 seconds.", 250),
    ("Multiply 9 by 7 and start a timer for that many seconds.", 63),
    ("Can you start a timer for 3 minutes please?", 180),
]:
    cases.append(
        (
            "task",
            prompt,
            "timer|started|countdown|counting down|set",
            (call("start_timer", {"started": True, "seconds": seconds}, seconds=seconds),),
            False,
        )
    )
