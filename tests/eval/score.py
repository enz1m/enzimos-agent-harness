"""Summarize complete runs and list paired gains and losses."""

import argparse
import importlib
import json
import statistics
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("runs", nargs="+")
parser.add_argument(
    "--split",
    choices=[
        "dev",
        "holdout",
        "fresh",
        "probes",
        "questions",
        "messy",
        "extra",
        "paraphrase",
        "duration",
        "everyday",
        "daily",
        "apps_everyday",
        "app_controls_dev",
        "app_controls_fresh",
        "app_controls_v2_fresh",
        "dates",
    ],
    default="dev",
)


def score(path):
    rows = [json.loads(line) for line in Path(path).read_text().splitlines()]
    rows.sort(key=lambda row: row["index"])
    if [row["index"] for row in rows] != list(range(len(cases))):
        raise ValueError(f"{path} has missing or duplicate cases")
    for row, (group, prompt, *_) in zip(rows, cases, strict=True):
        if (row["group"], row["prompt"]) != (group, prompt):
            raise ValueError(f"{path} has a different task set")
    times = [r["seconds"] for r in rows]
    metrics = {k: sum(row[k] for row in rows) for k in ("success", "wrong", "malformed", "loop")}
    metrics.update(
        total=len(rows),
        median_seconds=round(statistics.median(times), 3),
        p95_seconds=round(statistics.quantiles(times, n=20, method="inclusive")[-1], 3),
    )
    print(path, json.dumps(metrics))
    return {row["index"] for row in rows if row["success"]}


if __name__ == "__main__":
    args = parser.parse_args()
    if len(args.runs) > 2:
        parser.error("pass one or two JSONL runs")
    split = "cases" if args.split == "dev" else "cases_" + args.split
    cases = importlib.import_module(split).cases
    first = score(args.runs[0])
    if len(args.runs) == 2:
        second = score(args.runs[1])
        print("Gained", sorted(second - first))
        print("Lost", sorted(first - second))
