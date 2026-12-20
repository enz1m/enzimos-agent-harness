"""Summarise system_bench JSON lines without consulting the answer text."""

import json
import statistics
import sys
from collections import Counter


def summarize(rows):
    by_level = {}
    failed = Counter()
    dispatched = useful = proposed = unknown = malformed = 0
    tokens = milliseconds = 0
    first = []
    for row in rows:
        counts = by_level.setdefault(row["difficulty"], [0, 0])
        counts[0] += int(row["success"])
        counts[1] += 1
        failed.update(set(row["goals"]) - set(row["state"]))
        dispatched += len(row["calls"])
        useful += sum(bool(call["progress"]) for call in row["calls"])
        proposed += sum(len(reply.get("tool_calls", [])) for reply in row["responses"])
        unknown += len(row["hallucinated"])
        malformed += len(row["malformed"])
        if row["requests"]:
            start = row["requests"][0]["stats"].get("first")
            if start is not None:
                first.append(start)
        for request in row["requests"]:
            stats = request["stats"]
            tokens += stats.get("predicted_n", 0)
            milliseconds += stats.get("predicted_ms", 0)
    return dict(
        passed=sum(r["success"] for r in rows),
        total=len(rows),
        by_level=by_level,
        missing=failed,
        proposed=proposed,
        unknown=unknown,
        malformed=malformed,
        dispatched=dispatched,
        useful=useful,
        wasted=dispatched - useful,
        refusal_checks=[r["success"] for r in rows if "declined" in r["goals"]],
        first_seconds=statistics.median(first) if first else None,
        turn_seconds=statistics.median(r["seconds"] for r in rows),
        tokens_per_second=tokens * 1000 / milliseconds if milliseconds else None,
    )


if __name__ == "__main__":
    for path in sys.argv[1:]:
        with open(path) as source:
            print(json.dumps({path: summarize(list(map(json.loads, source)))}))
