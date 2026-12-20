# Desktop turn evaluation

Run with Python 3.10+, jsonschema and Cargo. Use the same version of these
scripts for both source trees. Supply a running OpenAI-compatible chat
completions endpoint. For local measurements, serve the default LFM3 VL 2B
weights under the alias `lfm3-vl-2b` with the published CPU runtime, Jinja
templates, one slot and a 4,608 token context. Keep the CPU allocation fixed.

```sh
python3 tests/eval/build.py "$BASELINE" ./before
python3 tests/eval/build.py . ./after
for driver in before after; do
    python3 tests/eval/run.py "./$driver" --only 0 >/dev/null
    python3 tests/eval/run.py "./$driver" >"$driver.jsonl"
done
python3 tests/eval/score.py before.jsonl after.jsonl
```

## Splits

`cases.py` is the development set. Tune prompts and request checks on it only.
`cases_holdout.py` holds independent paraphrases of the same task families,
`cases_fresh.py` holds paraphrases fixed before the current checks were written,
and `cases_probes.py` holds compound requests that a no-tool or routing check
could misroute. Pass `--split holdout`, `--split fresh` or `--split probes` to
both `run.py` and `score.py`. Use `--split questions` for mentions that should
receive an answer without any calls and `--split messy` for informal, multilingual
and multi-step tasks. The independent `--split extra` mixes both groups with
the stock catalog. Use `--split paraphrase` for the later frozen mix of direct
answers, countdowns, settings and multi-step tasks. The frozen `--split duration`
checks natural timer arguments and direct answers. Use `--split everyday`
for the later frozen mix of questions, actions and compound tasks. Use
`--split daily` for the fourth comparison with new questions and file requests. After inspecting a split,
treat it as diagnostic for subsequent revisions and freeze a new set. Count unwanted
calls independently of answer quality on the questions split. Report gains on
the held-out splits and treat a dev-only gain as unconfirmed.

The local endpoint defaults to loopback port 18592. Override it with
`--url`. Use `--only` with zero-based case numbers for debugging. Use a
fresh process for each variant and keep the case order fixed. Inference is
non-streaming with seed 42, a 192-token reply budget and six steps per turn.
The live system date affects calendar and download queries.

## Cloud comparison

```sh
python3 tests/eval/run.py ./before --paired ./after --cloud-model "$MODEL" --url "$ENDPOINT" >cloud.jsonl
python3 tests/eval/score.py cloud.jsonl
python3 tests/eval/run.py ./before --paired ./after --cloud-model "$MODEL" --replay cloud.jsonl >checked.jsonl
```

Use a dedicated fixture endpoint. For HTTPS endpoints set EVAL_API_KEY.
Loopback HTTP uses no credentials and greedy sampling. The paired run compares
the entire request, tool dispatch and transcript on every step, then shares
each live completion across both drivers. Any divergence aborts the run.
Latency is shared. Replay validates the stored request hashes and outcomes
without inference and needs the same local date. Use `--contract` on each
driver separately for a scripted cloud protocol check without model inference.

## Boundaries and scoring

The builder makes a disposable source copy and replaces tool dispatch with
stdio fixture requests. It compiles into a separate Cargo output directory.
Classification, tool selection, transcript budgeting, provider requests and
the turn loop come from the supplied source. The driver has no desktop
connection. Settings schemas mirror the desktop catalog. In each split the cases
before `stock_start` also advertise synthetic Calendar, Mail and Notes
functions as Center tools. The remaining cases use only the stock Settings
catalog and built-ins. The
fixtures supply canned results only for the expected arguments. They model
approval rejection at the tool boundary. No app, shell, account, web page or
approval dialog is opened. Installed connector availability, transport,
stream handling, native permissions and actual persistence need separate tests.

A pass requires the ordered calls, matching arguments, no rejected or malformed
calls and a final answer matching the case rubric. Regex checks approximate
meaning. Review the saved responses for false positives. Wrong-tool counts
unexpected names or extra calls. Malformed counts invalid JSON and violations
of advertised argument schemas in model output. A valid but incorrect value
fails the task separately. Loop counts a repeated dispatch with identical
arguments. Each rate counts affected tasks once. Latency spans the whole
turn, including fixture IPC and any prompt processing, with no human wait.

## Stateful desktop benchmark

Build the fixture driver as above and serve a local llama.cpp model with
one slot, Jinja templates, streaming and a 4,608 token context. Set the model
alias to the registered model ID to exercise its normal local profile.
Unregistered IDs take the general harness path.

```sh
python3 -m unittest discover -s tests/eval -p test_system_bench.py
python3 tests/eval/system_bench.py ./before --model "$MODEL" --split dev
python3 tests/eval/system_bench.py ./before --model "$MODEL" --split frozen > turns.jsonl
python3 tests/eval/system_score.py turns.jsonl
```

Keep the frozen prompts and checks unchanged throughout a comparison.
Use dev for warmup. The driver allows 16 steps, uses greedy decoding with
thinking disabled, and caps each completion at 256 tokens. Each line contains
the offered tools, model responses, llama.cpp timings, elapsed time to first
streamed content or tool delta, dispatched arguments and resulting state.
The server may buffer tool deltas. Measure server memory separately.

The fixtures replace dispatch before any real command, network access or
desktop action. Settings and Browser use Center descriptions. Mail, Calendar,
notes and the download move are simulated app extensions. The terminal and
desktop control are enabled only for their respective tasks. The harness
can substitute its sandboxed command runner for terminal access.
Approval outcomes are scripted at dispatch, not interactive UI tests.

Success requires all requested observations and effects, without duplicate
or unrelated writes. A declined change must be attempted exactly once and
leave state unchanged. Read tasks check evidence acquisition, not answer
wording or accuracy. Extra reads can succeed but do not advance the goal.
Compare raw model arguments with dispatched arguments to identify repairs.
