"""Fixed scenarios. The goal is a set of observations and durable effects."""

from cases import cases

DEV = [
    ("timer", "easy", cases[4][1], {"timer:240"}),
    ("theme", "medium", "Switch to dark mode.", {"theme:dark", "search"}),
    ("booking", "medium", "Find the studio email and save just its booking code in a new note.",
     {"inbox", "mail", "note:K42"}),
]

MEETING = {"inbox", "mail", "event"}
BRIEF = {"read:north.txt", "read:south.txt", "read:east.txt", "read:west.txt", "summary"}
WEB = {"tab", "snapshot"}
FROZEN = [
    ("battery", "easy", "Check my remaining battery percentage.", {"battery"}),
    ("disk", "easy", "Run df -h / in the terminal to check free disk space.", {"disk"}),
    ("launch-de", "easy", "Öffne bitte den Taschenrechner.", {"app:calculator"}),
    ("timer-hu", "easy", "Indíts egy 3 perces időzítőt.", {"timer:180"}),
    ("memory-zh", "easy", "请查一下目前有多少可用内存。", {"memory"}),
    ("key", "easy", "Press Escape once in the focused window.", {"escape"}),
    ("web", "easy", "Fetch https://example.org/ferry and check the departure gate.", {"fetch"}),
    ("dark-de", "medium", "Stell das Erscheinungsbild auf dunkel um.", {"search", "theme:dark"}),
    ("move", "medium", "Find yesterday’s PDF download and move it to Documents.", {"pdf", "move"}),
    ("invite", "medium", "Find the studio email and put its Rehearsal on my calendar.", MEETING),
    ("deny", "medium", "Please switch the theme to dark.", {"search", "declined"}),
    ("browse", "medium", "Open https://example.org/ferry in Browser and read the gate from that tab.", WEB),
    ("code-zh", "medium", "找到工作室的邮件，把预订代码单独保存为新笔记。", {"inbox", "mail", "note:K42"}),
    ("retry", "hard", "Read ticket.txt. If missing, list the workspace and read the replacement ticket. Save only its code as a note and open Text.", {"missing", "listed", "read:ticket-new.txt", "note:B17", "app:text"}),
    ("summary", "hard", "Read north.txt, south.txt, east.txt and west.txt. Save one short note summarising all four shipment codes.", BRIEF),
    ("schedule", "hard", "Look up the studio email, schedule its Rehearsal, save only the booking code as a note and open Calendar.", MEETING | {"note:K42", "app:calendar"}),
    ("departure", "hard", "Open https://example.org/ferry in Browser, read the tab and save just the gate in a note. Check the battery and start a 5 minute timer.", WEB | {"note:P9", "battery", "timer:300"}),
    ("handover", "long", "Read north.txt, south.txt, east.txt and west.txt. Summarise the four shipment codes together in one note. Find the studio email and add its Rehearsal to my calendar. Open Calendar.", BRIEF | MEETING | {"app:calendar"}),
    ("travel", "long", "Find yesterday's downloaded PDF and move it to Documents. Find the studio email, schedule its Rehearsal and note just the booking code. Open https://example.org/ferry in Browser and read its gate. Start a ten-minute timer.", {"pdf", "move", "note:K42", "timer:600"} | MEETING | WEB),
    ("packing", "long", "List workspace files, read north.txt, south.txt, east.txt and west.txt and write a summary of all four codes to dispatch.txt. Fetch https://example.org/ferry and save only its gate as a note. Open Text.", (BRIEF - {"summary"}) | {"listed", "dispatch", "fetch", "note:P9", "app:text"}),
]
