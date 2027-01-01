# Native harness protocol v1

The service uses a private0600 Unix socket with same-UID peer checks. One bounded
JSON request per connection ends with newline. Set `schema_version: 1` and `method`.
Replies contain `{ok: true, result: ...}` or `{ok: false, error: ...}`. A turn
connection stays open and streams `{event: ...}` followed by a `turn_finished`
reply; closing it cancels the turn. Requests/responses are bounded1MiB.

## Configuration

The config is an owned0600 JSON file in a private directory. No configuration is
automatically enabled. Minimal example (replace paths and model identity):

```json
{
  "gateway_socket": "/path/to/private-runtime/enzimos-ai-gateway/service.sock",
  "providers": ["local"], "default_provider": "local",
  "profiles": {"default": {"workspace_roots": ["/path/to/projects"]}},
  "enzui": {"approval_default": "ask"},
  "skill_directories": ["/path/to/private-config/skills"],
  "writable_skill_directories": ["/path/to/private-config/skills"],
  "mcp_servers": {}
}
```

The selected workspace must be inside a root listed in the profile.
Commands require Bubblewrap plus
a systemd user scope; no fallback executes unsandboxed commands. Service state,
Center state/credentials, SSH/GPG directories, keyrings, AI gateway and Phone Link
state, configuration and runtime endpoints, and login hooks (shell startup files,
autostart entries, systemd user units, `environment.d`) are excluded from file
tools and command mounts even within an approved root.
Additional `protected_paths` may contain up to32 absolute paths.

Settings manages custom entries in the private harness state over
`extensions.list` and `extensions.change`. Use `kind: "server"` with a
`name` or `kind: "skill"` with a `path`. The supported actions are
`add`, `enable` with an `enabled` boolean, and `remove`.
For a server, `add` also takes a `config` with `enabled` and
`transport`. Use `argv` and optional `environment` for stdio, or
`url` and optional `headers` for Streamable HTTP. List responses omit
connection parameters and secrets. Changes apply to subsequent turns.

The model can request an exact, one-time approval to register an extension
with `add_extension`. It can also save pasted skill instructions to a configured writable skills folder. Local commands run with account permissions during
MCP discovery. Skill registration adds instruction folders and does not run
scripts. Use Settings to enter server credentials.

The scratch tools use the private `enzimos-assistant/scratch` directory
under `XDG_CACHE_HOME`. The harness sweeps files older than 24 hours at startup
and every 30 minutes. `command` can use the scratch directory with
`scratch: true`, with the same sandbox and review policy as workspace commands.

## Sessions and turns

- `session.create`: workspace, model, optional provider, profile, approval_mode,
  screenshots and reasoning_effort. The optional effort is a level advertised
  for this model. Omit it to use the provider default.
  The local provider accepts an omitted or empty model. Automatic selection
  uses the inference default for chat and prefers the evaluated local tool
  model for workspace requests. An explicit model pins the session.
  Returns the session ID and active settings. At most 16 sessions can be open.
- `session.set_reasoning_effort` takes session_id, provider, model and
  reasoning_effort. The chat must be idle and its provider and model must
  match. Send null to restore the provider default. The value survives
  resume and appears in `session.export`.
- `session.set_approval_mode`: session_id, approval_mode, and
  `confirm_full_send: true` for Allow all (wire value `full_send`, the mode's
  earlier name). Only idle sessions can change mode.
  `ask` prompts for writes, commands, MCP and the first screenshot.
  `workspace_edits` also permits writes through the workspace file tool.
  `full_send` skips routine harness prompts. Writable and network-enabled commands,
  destructive commands, bulk workspace changes, and custom MCP calls need exact
  approval. Tool approval events carry `reason` and `once_only` for these calls.
  `enzui.approval_default` picks the default for new sessions. An Allow all
  preference starts in Ask until explicitly confirmed through the live request.
  Allow all resumes as Ask after closing the live session.
- Terminal commands: when `enzui.terminal_commands` is `true`, sessions with an
  online or non-built-in model get a `bash` tool (`command`, optional
  `timeout_seconds` 1–600, default 120) in place of the sandboxed `command`
  tool, and the system prompt explains it. It runs `bash -c` as the user in the
  session folder, in its own user scope outside the harness service's resource
  limits and with the usual 022 umask, with no new privileges, so setuid helpers such as sudo and
  pkexec fail; output keeps its first 12 KiB and last 4 KiB. `ask` and
  `workspace_edits` approve every command, each on its own (`once_only`).
  The setting is read again before each command, so turning it off also stops
  a running turn. `full_send` runs commands without a
  prompt unless the command line is flagged as dangerous (broad or recursive
  deletes, disk writes, privilege requests, downloaded code piped to a shell,
  force pushes, system service and power changes, writes to system or settings
  files). A flagged command always asks, once only, with `timeout_ms: 30000` on
  the approval event; no answer is a refusal. A refused command fails with a
  message telling the model not to retry it and to ask the user instead.
- `session.set_screenshots`: session_id and screenshots (`off`, `text` or
  `vision`). Screenshots are off by default. An opt-in is live-session only.
  Text mode sends dimensions and approximate colors. Vision also attaches a
  bounded image to the next model request. Captured pixels are excluded from
  the transcript. The full-size capture stays in memory for `zoom_picture` until the
  chat closes or the setting changes. Each capture uses the desktop Screenshot portal.
  The bundled text models can request a text summary in Text mode.
  Automatic selection prefers LFM3-VL-2B for a screenshot requested in Vision
  mode, if installed.
  Image delivery requires an inference backend serving it with vision enabled.
  For other providers or custom models, choose the mode their backend supports.
- `session.keep_picture`: session_id, `preview` (the exact `jpeg` of an attachment
  the client is about to send) and `original` (the same picture as base64 PNG or
  JPEG, at most 5 MiB decoded and 4096 pixels on either side). The original stays in
  memory with the live chat and is never saved. A chat keeps its four newest
  originals, 20 MiB in total. This is the only request that may exceed one frame, up to
  8 MiB. It is refused on a server.
- `session.list`: stored session summaries, each with `title` (first request),
  `preview` (last reply) and `updated` (Unix seconds). `session.resume`: session_id; checks
  current policy/provider/workspace and discards incomplete tool batches.
- `session.export`, `session.delete`: session_id. An export adds `title` and
  `items`: the transcript as a client shows it (`user`, `assistant` and `tool`
  records with tool, arguments, output and status). User items list attachment
  names. Send `items_only: true` to omit the raw messages; a chat too long for one
  frame omits them too. The export also
  returns `last_turn_revision` for the latest successful turn when available.
  If execution was interrupted, the export includes the saved prompt, up to 32
  KiB of reply text, and `interrupted: true`. The interrupted turn can be retried
  after `session.resume`.
  `session.rename`: session_id and title (1–60 characters, single line).
  Rename and delete require an idle session. Stored transcripts are sensitive,
  including the bytes of any attached documents and images. Each transcript
  is bounded to 2 MiB, with at most 128 sessions.
- `session.close`: session_id; cancel a running turn first.
- `model.warmup`: optional session_id. Ask the local inference service to load
  the pinned model or the automatic text model for an idle chat. With no
  session, use the new-chat settings. The result reports `warmed`. Preloading
  may be skipped. It can prefill the static system instructions and tool schema
  locally. Conversation messages and remote providers are outside warm-up.
  `enzimos-assistant-prepare.timer` asks for the same prompt in the background
  on mains power; the inference service decides whether to read it then.
- `turn.suggest`: session_id and `revision` (the chat's `last_turn_revision`).
  Asks the chat's online model for up to two short follow-up requests to the
  latest finished answer and returns them as `prompts: [{kind, text}]`, where
  `kind` is one word a client can draw as an icon. Only the last request
  and answer are sent, without tools or tool results. The list is empty for
  on-device models, for a ChatGPT plan, while a turn is running, and when the
  revision is no longer current. Suggestions are never saved or run. For a chat
  that still carries its first request as its name, `title` holds a short name a client can save with
  `session.rename`; otherwise it is null.
- `turn.start`: session_id, prompt, and optional `skills: [{name, sha256}]` (max8).
  Prompts and steering messages have a 65,536 UTF-8 byte limit. An oversized
  message returns `prompt-too-long`.
  The optional `attachments` array accepts up to three entries, each with a
  `name` and either `text` (4 KiB total) or `jpeg` (base64, at most 192 KiB
  encoded and 1536 pixels on either side). File loading and PDF text extraction
  happen in the client. The active turn passes images to a vision model, reduced
  to the size it reads quickly. For a local model, the on-device AI service adds
  the text it recognizes in them. Later turns retain document text, recognized
  text and image names as context.
  While the chat holds a picture, a model that can see also gets the `zoom_picture`
  tool, listed last on local models and in the system area online. It returns a cut-out of the original, or of the
  attachment's `jpeg` when the original is no longer kept.
  Supply the current approval_mode when Allow all is active and the current
  screenshots setting when enabled. If supplied, both settings must match.
  Events include turn and tool lifecycle, approval requests and resolutions, and
  failures. `turn.started` carries the model ID. `turn.local_limit` signals a
  local context or tool-loop limit, or a malformed or empty completion. With
  `reason: "length"` the answer itself is good but was cut at the output limit, or
  because it kept repeating itself; the client can offer to continue it.
  Replies are streamed: `reasoning.delta` and `message.delta` carry `text` as it
  arrives, `reasoning.completed` carries `duration_ms`, and `message.completed`
  carries the whole `content`. With `discarded: true` the text streamed since the
  last completed message belongs to a dropped reply and is removed. Built-in local models buffer answer text until
  sentence boundaries to check for unconfirmed action claims. A claim without
  a successful action can cause one corrective completion within the existing
  turn budget. This does not grant tool permissions. Local timers use integer
  `seconds`. After a model selects a tool, a single explicit duration or
  app launch can repair its arguments. A unique editable setting with a
  confirmed target value can provide a suggested call in the lookup result
  and repair a subsequent setting change. Approval and dispatch receive the
  same repaired arguments. A successful timer result includes its seconds.
- `turn.revise`: session_id, expected_revision, optional prompt, and the same
  approval and screenshot settings as `turn.start`. Use the sequence of the
  successful `turn.completed` event or the export's `last_turn_revision`.
  The original prompt is reused when omitted. The last user message and its
  reply are replaced on success, preserving its attachments. A stopped or
  failed revision preserves the original transcript.
- `turn.retry`: session_id and the same approval and screenshot settings as
  `turn.start`. Requires an interrupted turn. Retries its saved prompt and
  attachments under the current session policy.
- `turn.steer`: session_id, text. Queues a user message into the running turn; the
  model reads it before its next step (`steer.accepted` with `text`), and a turn
  that was ending takes another step to answer it. At most8 queued; refused when
  no turn is running.
- `turn.cancel`: session_id. Disconnect also cancels pending approval/execution.
- `events.list`: session_id, after sequence; returns events, last_sequence, `gap`
  when the bounded512-event/2MiB ring no longer contains the requested history,
  and `more`: a page fits one frame, so ask again after its last sequence.
- An idle open session is closed when a 17th is created, and `session.resume`
  returns the current settings for an idle open session.

A cancelled, timed-out or failed turn answers its open tool calls with a
`tool-call-cancelled` result, so the transcript stays a valid conversation.
Stored transcripts drop the oldest whole turns at 640 KiB. Before requesting
one of the bundled local models, the harness trims old turns from the model's
view to fit a request budget for messages, instructions and schemas. The budget scales with the local model’s reported context size.
Tool results have a 3 KiB limit for those models and a 96 KiB limit for other
models. Cut results carry a `truncated` marker.

Online models start with `list_areas`, `list_tools` and `load_tool`. Opening
an area adds its tools to subsequent requests. Larger areas return pages
of names to select with `load_tool`. The `enzui` area
includes paginated app and function discovery for apps without direct
aliases. Each request includes current definitions for names opened
in the retained transcript. Trimming a discovery result closes its tools
unless another retained result also opens them. App descriptions appear
only in current definitions. Discovery never runs an action. A direct
call must use a tool advertised in that request and follows the usual
approval rules.

Bundled local models receive the available tool catalog on every step.
Keyword matches can add optional suggestions to the active user message in
the model request. The stored message stays unchanged. Only calls returned
by the model enter validation and approval. The sandboxed command tool
cannot run commands in the user's terminal.

An `approval.requested` event supplies request_id and binding plus the exact tool
and arguments, plus a `target` with the full destination URL or file path when
available. Show that target in full. Use `approval.resolve` with session_id, request_id, binding and
boolean allow. With `remember: true` and `allow: true`, subsequent calls of that
tool may use any accepted arguments during the live session. A successful
screenshot also covers subsequent screenshots in that session. Changing modes
clears live grants. With `this_request: true` in the event, `remember` covers
only the same request again. An event with `once_only: true` accepts only an exact
one-time decision. Once untrusted tool output or an attachment enters the
conversation, web requests to new URLs or with queries, desktop actions and
writes ask again even in Allow all. The same check applies to each redirect.
Workspace file contents require one-time approval before being read for an
online provider. File tools remain confined to the configured workspace.
Wrong, stale and
repeated bindings are rejected. Pending
approvals expire in 90 seconds. Clients must show the actual action before approving.
No automated permission acceptance is provided by the CLI.

Structured desktop tools are available for relevant requests from the verified
Shell or Assistant executable when the Shell broker is running. Device
readings and download filename searches require no action approval. Setting
changes, app or folder launches, and timers ask for approval on each call,
including in Allow all. The approval event sets `once_only` and only the
verified desktop client may resolve it with `remember: false`. The broker also
checks the harness executable and refuses requests while the desktop is locked.
Desktop action tools do not enable pointer or keyboard control.

Sessions are saved after turns. An abrupt crash can lose in-flight conversation;
no successful tool action is automatically replayed during resume.

## Agent accounts

A provider named `agent-codex`, `agent-claude` or `agent-antigravity` answers a
chat with the user's own Codex, Claude Code or Antigravity program and account. The program signs in, keeps its credentials, talks to its own
service and runs its own tools. The harness starts it in a user scope, streams
what it reports, asks the user for its permissions and ends every process it
started. The provider must be listed in `providers`. `agent_programs` can map a
provider to an absolute program path.

- `agents.status`: optional `agent`. Returns one row per program with `agent`,
  `name`, `installed`, `version`, `busy`, `signed_in`, `email`, `plan`, `limits`
  (`minutes`, `used` percent, `resets` in Unix seconds, and `models` where a
  limit covers only those), `path`, `own` when the vendor's installer keeps that
  copy, `update` with a newer published version of such a copy, `outdated` and
  `error`.
- `agents.models`: `agent`. Returns `models` with `id`, `name`, `default`,
  `supported_reasoning_levels`, `default_reasoning_level` and `images`.
- `agents.install`: `agent`. Runs the vendor's installer for this user, unless
  a recent enough program is already there.
- `agents.update`: `agent`. Runs the program's own updater. Any other copy than
  the vendor's installer keeps is refused with `agent-foreign`. Installing and
  updating are refused with `agent-in-use` while a chat uses the program.
- `agents.sign_in`: `agent`, and for `agent-claude` an optional `account`:
  `subscription`, `console` or `sso`. Streams `{event: {type: "sign_in.page", url}}` and
  replies once the program reports the result. Closing the connection cancels it.
- `agents.sign_out`: `agent`.

Sessions use the same methods and events as other providers. `ask` lets the
program read and asks before it changes files, runs commands or uses the
network. `workspace_edits` allows file changes in the workspace. `full_send`
turns the program's sandbox off, and flagged commands still ask once. Permission
rules in the user's own settings for the program apply; the workspace's do not. Approvals
have no time limit. "For this session" covers the same request again: the same
command, files or network host. A flagged command or an edit outside the
workspace asks every time, and so does anything that reaches sign-ins, keys or
password stores, in every mode. Without a workspace the program works in
`Assistant` in the user's documents folder, which the harness creates and never
cleans up. Three chats can be answered by agent programs at the same time; another gets
`agent-too-many`. Signing in or out ends the program's idle processes,
and signing out its running turns too. Antigravity keeps this sign-in in the
harness's state folder, apart from the terminal's; its sign-in page is the
program's own on this computer. Desktop tools reach the program
through a private MCP bridge and ask as they do for other providers.

A program is stopped when more than 64 MB of its messages wait to be read, counted
by the memory they take. Up to 16 calls of a chat to desktop tools run at once;
further ones wait.

Failures use the codes `agent-<kind>:<agent>`, where the kind is
`not-installed`, `outdated`, `signed-out`, `busy`, `stopped`, `no-answer`,
`does-not-start`, `install-failed` or `sign-in-timeout`. `agent-stopped` can add
the last line the program wrote, with secrets left out. `agent-limit:<agent>:<time>` carries the
reset time in Unix seconds when it is known. `agent-error:<agent>:<message>`
carries the program's own message.

## In a server's dashboard

`"host": "server"` makes the harness answer in a server's dashboard. The
configuration must then belong to root, must not be writable by others and holds
no secrets. A chat has the tools of the configured `mcp_servers` and the time:
no files, commands, web pages, screenshots, workspaces or other approval modes.

Each vendor program runs in a unit of its own, named in `agents`. The harness
starts none itself:

```json
{
  "host": "server",
  "agents": {
    "agent-codex": {
      "socket": "/run/codex/start.sock",
      "bridge": "/run/bridge/codex/tools.sock",
      "uid": 990,
      "versions": ["0.150.0"]
    }
  }
}
```

The harness connects to `socket`, sends one line that says what it needs and
reads one answer line; after that the connection is the program's input and
output. It listens at `bridge`, where only `uid` may connect, with a token that
is random for each connection, kept in memory and refused once the connection
ends or while no answer runs. A version that `versions` does not list is
refused. One program answers at a time, and an idle one is ended for the next
chat. `agents.status` returns the last known account with `in_use` while a chat
has the connection. `agents.install`, `agents.update` and `agents.sign_in` are
not available.

The program may use only the chat's own tools. Its requests for anything else
are declined without asking, and a tool that is not the chat's own ends the chat
and is named in the log, also when it shows up between two answers. Such a chat
stays ended after it is resumed or the harness restarts. A conversation the program reads back from its own files
counts as outside content.

Further codes are `agent-untested:<agent>:<version>`, `agent-room:<agent>` when
the unit is not set up as it should be, `agent-foreign-tool:<agent>:<tool>` and
`agent-in-use:<agent>`.

## Skills

`skills.list` discovers summaries without executing code. `skills.load` takes name
and SHA256. When a selected skill changed or is gone, `skills.load` and
`turn.start` fail with the error `skill-changed` (before `turn.started`): list
skills again. `provider-not-approved` names a provider missing from `providers`,
which is read again for each new chat. `provider-unavailable`,
`provider-context-limit` and `provider-refused:<message>` tell why an online
provider or a server gave no answer. Every other failure is `request-unavailable`. `skills.create` takes an explicitly enabled directory, name, description
and instructions. It creates a new private folder/SKILL.md and refuses overwrite.
Creation is a user control-plane operation and is never a model tool. Skills add
instructions to a turn, never file/command/network authority.

## MCP

Explicit servers use `{enabled:true, transport:"stdio", argv:[absolute executable,
args...], environment:{...}, selected_tools:[...]}` or `{enabled:true,
transport:"http", url:"https://...", authorization:"Bearer ..."}`. HTTP on literal
loopback is allowed for local services; verified HTTPS is otherwise required.
Secrets belong in the private config, never skill text/argv supplied by a model.
Stdio executables are trusted configuration and run with the user's authority,
not within the command sandbox. The conversation’s approval mode governs harness approval.

Center configuration uses `/usr/bin/enzui-mcp --credential /private/agent.json
--socket /path/to/private-runtime/enzui/center.sock`. Enroll this identity explicitly through
Center; retain its four progressive discovery tools. Center app consent remains
a separate authority, and an MCP result cannot authorize a foreground Send.

No implicit OAuth, sampling, roots, elicitation, redirects or action replay. HTTP
supports JSON/SSE POST, session/protocol headers and DELETE/cancel. Automatic GET
stream resumption is not implemented; lost responses have unknown outcomes and
require explicit user review before retry.
