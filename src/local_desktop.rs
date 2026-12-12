// SPDX-License-Identifier: MIT
//! Optional hints for on-device completions.

use crate::local::Task;
use serde_json::{Map, Value, json};

// Imperative verbs that ask for an action on the desktop or on the user's data.
const ACTIONS: &[&str] = &[
    "open",
    "launch",
    "start",
    "stop",
    "play",
    "pause",
    "save",
    "store",
    "create",
    "add",
    "make",
    "write",
    "send",
    "reply",
    "forward",
    "set",
    "change",
    "turn",
    "switch",
    "enable",
    "disable",
    "rename",
    "move",
    "copy",
    "delete",
    "remove",
    "share",
    "schedule",
    "remind",
    "put",
    "read",
    "check",
    "find",
    "search",
    "list",
    "look",
    "fetch",
    "download",
    "upload",
    "install",
    "uninstall",
    "run",
    "execute",
    "show",
    "lower",
    "raise",
    "increase",
    "decrease",
    "dim",
    "mute",
    "unmute",
    "book",
    "call",
    "summarize",
    "summarise",
];

// References to the user, their data or the present moment.
const PERSONAL: &[&str] = &[
    "my",
    "mine",
    "our",
    "ours",
    "me",
    "us",
    "we",
    "i'm",
    "i've",
    "i'd",
    "am",
    "now",
    "currently",
    "current",
    "today",
    "tonight",
    "tomorrow",
    "yesterday",
    "moment",
    "latest",
    "recent",
    "recently",
    "last",
    "left",
    "remaining",
    "this",
    "these",
    "here",
];

// Things that live in apps or in the workspace.
const OBJECTS: &[&str] = &[
    "email",
    "emails",
    "mail",
    "inbox",
    "message",
    "messages",
    "note",
    "notes",
    "calendar",
    "event",
    "events",
    "meeting",
    "appointment",
    "reminder",
    "alarm",
    "timer",
    "contact",
    "contacts",
    "file",
    "files",
    "folder",
    "folders",
    "document",
    "documents",
    "download",
    "downloads",
    "photo",
    "photos",
    "picture",
    "pictures",
    "song",
    "playlist",
    "app",
    "apps",
    "application",
    "setting",
    "settings",
    "workspace",
    "clipboard",
    "screen",
    "window",
    "tab",
    "page",
    "website",
    "link",
];

// Device state that a question can ask about.
const DEVICE: &[&str] = &[
    "battery",
    "cpu",
    "processor",
    "ram",
    "memory",
    "storage",
    "disk",
    "network",
    "wifi",
    "wi-fi",
    "internet",
    "bluetooth",
    "volume",
    "brightness",
    "theme",
    "wallpaper",
    "display",
];

// Wording that asks for a meaning or definition rather than a reading.
const DEFINITION: &[&[&str]] = &[
    &["stand", "for"],
    &["stands", "for"],
    &["mean"],
    &["means"],
    &["meaning"],
    &["difference", "between"],
    &["definition"],
];

const STOP: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "your", "all", "any", "can", "how", "its",
    "did", "does", "get", "let", "say", "too", "use", "what", "which", "when", "where", "why",
    "who", "with", "from", "this", "that", "these", "those", "there", "their", "them", "then",
    "than", "they", "have", "has", "had", "been", "was", "were", "will", "would", "could",
    "should", "about", "into", "over", "also", "just", "only", "some", "such", "very", "each",
    "tell", "give", "show", "read", "find", "look", "please", "mine", "our",
];

// Removes text quoted by the user, such as a phrase to translate.
fn unquoted(prompt: &str) -> String {
    let mut out = String::with_capacity(prompt.len());
    let mut closing = None;
    let mut previous = ' ';
    for ch in prompt.chars() {
        match closing {
            Some(end) if ch == end => {
                closing = None;
                out.push(' ');
            }
            Some(_) => {}
            None => {
                let end = match ch {
                    '"' => Some('"'),
                    '“' => Some('”'),
                    '‘' => Some('’'),
                    '\'' if !previous.is_alphanumeric() => Some('\''),
                    _ => None,
                };
                if end.is_some() {
                    closing = end;
                } else {
                    out.push(ch);
                }
            }
        }
        previous = ch;
    }
    if closing.is_some() {
        return prompt.to_owned();
    }
    out
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
                .replace('’', "'")
        })
        .filter(|word| !word.is_empty())
        .collect()
}

fn names_path(word: &str) -> bool {
    word.contains('/')
        || word.contains('@')
        || word.split_once('.').is_some_and(|(stem, extension)| {
            !stem.is_empty() && extension.starts_with(|c: char| c.is_ascii_alphabetic())
        })
}

/// A general question or translation that needs nothing from the desktop.
fn self_contained(prompt: &str) -> bool {
    let words = words(&unquoted(prompt));
    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let words = match words.as_slice() {
        ["can" | "could" | "would", "you", rest @ ..] => rest,
        words => words,
    };
    let words = words.strip_prefix(&["please"]).unwrap_or(words);
    let Some((first, rest)) = words.split_first() else {
        return false;
    };
    if !matches!(
        *first,
        "what"
            | "what's"
            | "whats"
            | "who"
            | "who's"
            | "why"
            | "how"
            | "when"
            | "where"
            | "which"
            | "explain"
            | "define"
            | "describe"
            | "translate"
    ) {
        return false;
    }
    if rest.iter().any(|word| {
        names_path(word)
            || ACTIONS.contains(word)
            || PERSONAL.contains(word)
            || OBJECTS.contains(word)
    }) {
        return false;
    }
    let definition = DEFINITION
        .iter()
        .any(|phrase| rest.windows(phrase.len()).any(|window| window == *phrase))
        || matches!(*first, "define" | "explain" | "describe");
    definition || !rest.iter().any(|word| DEVICE.contains(word))
}

/// The user asks to run something in their terminal, which built-in models cannot reach.
fn terminal_request(prompt: &str) -> bool {
    let words = words(prompt);
    words.iter().any(|word| {
        matches!(
            word.as_str(),
            "run" | "execute" | "exec" | "type" | "invoke"
        )
    }) && words.iter().enumerate().any(|(i, word)| {
        matches!(word.as_str(), "terminal" | "shell" | "console")
            && i > 0
            && matches!(
                words[i - 1].as_str(),
                "in" | "the" | "a" | "my" | "your" | "this" | "from"
            )
            && !words.get(i + 1).is_some_and(|next| {
                matches!(
                    next.as_str(),
                    "script" | "scripts" | "scripting" | "history" | "theme" | "font"
                )
            })
    })
}

// A duration mentioned in passing may be unrelated to the timer the model chose.
pub(crate) fn literal_timer(prompt: &str) -> Option<u64> {
    let lower = prompt
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .to_ascii_lowercase();
    let mut text = lower.trim();
    for prefix in ["can you ", "could you ", "would you "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest;
            break;
        }
    }
    text = text.strip_prefix("please ").unwrap_or(text);
    text = text.strip_suffix(" please").unwrap_or(text);
    text = text.strip_suffix(" for me").unwrap_or(text);
    let duration = if let Some(duration) = text
        .strip_prefix("time ")
        .or_else(|| text.strip_prefix("count down "))
    {
        duration
    } else {
        let request = text
            .strip_prefix("set ")
            .or_else(|| text.strip_prefix("start "))?;
        let request = request.strip_prefix("a ").unwrap_or(request);
        let rest = request
            .strip_prefix("timer ")
            .or_else(|| request.strip_prefix("countdown "))?;
        rest.strip_prefix("for ").unwrap_or(rest)
    };
    parse_duration(duration)
}

fn parse_duration(text: &str) -> Option<u64> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.contains(':') {
        let mut fields = lower.split(':');
        let (h, m, s) = (fields.next()?, fields.next()?, fields.next()?);
        if fields.next().is_some()
            || !(1..=2).contains(&h.len())
            || m.len() != 2
            || s.len() != 2
            || ![h, m, s]
                .iter()
                .all(|field| field.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let (h, m, s) = (
            h.parse::<u64>().ok()?,
            m.parse::<u64>().ok()?,
            s.parse::<u64>().ok()?,
        );
        let total = h * 3600 + m * 60 + s;
        return (m < 60 && s < 60 && (1..=86400).contains(&total)).then_some(total);
    }
    let mut parts = lower.split_whitespace().peekable();
    let mut previous = u64::MAX;
    let mut total = 0u64;
    while let Some(number) = parts.next() {
        let count = match number {
            "a" | "an" | "one" => 1,
            _ if number.bytes().all(|b| b.is_ascii_digit()) => number.parse::<u64>().ok()?,
            _ => return None,
        };
        let factor = duration_unit(parts.next()?)?;
        if factor >= previous {
            return None;
        }
        previous = factor;
        total = total.checked_add(count.checked_mul(factor)?)?;
        if parts.next_if_eq(&"and").is_some() && parts.peek().is_none() {
            return None;
        }
    }
    (1..=86400).contains(&total).then_some(total)
}

// Adapt the model-facing schema only. Approval and the desktop see canonical seconds.
pub(crate) fn timer_schema(tool: &mut Value) {
    let f = &mut tool["function"];
    if matches!(f["name"].as_str(), Some("start_timer" | "desktop_timer")) {
        // A union with no top-level required fields leads compact templates
        // to emit {}. Advertise one required field and accept legacy seconds
        // at the adapter boundary.
        f["description"] = json!(
            "Start a countdown. Copy the duration with units or H:MM:SS. For a calculation supply the result with units."
        );
        f["parameters"] = json!({
            "type":"object", "additionalProperties": false,
            "properties":{"duration":{"type":"string","minLength":1,"maxLength":96}},
            "required":["duration"]
        });
    }
}

// A bare count or two clock fields are ambiguous. Accept only if the
// user's single, explicitly unit-labelled duration independently agrees.
fn confirmed_shorthand(prompt: &str, text: &str) -> Option<u64> {
    let text = text.trim();
    let seconds = if let Some((minutes, seconds)) = text.split_once(':') {
        if minutes.is_empty()
            || minutes.len() > 2
            || seconds.len() != 2
            || !minutes
                .bytes()
                .chain(seconds.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let seconds = seconds.parse::<u64>().ok().filter(|s| *s < 60)?;
        minutes.parse::<u64>().ok()? * 60 + seconds
    } else {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u64>().ok())??
    };
    let requested = literal_timer(prompt).or_else(|| {
        let lower = prompt
            .trim()
            .trim_end_matches(['.', '!', '?'])
            .to_ascii_lowercase();
        let start = lower.find(|c: char| c.is_ascii_digit())?;
        let (prefix, rest) = lower.split_at(start);
        if !matches!(
            prefix.split_whitespace().last()?,
            "a" | "for" | "in" | "timer" | "timer," | "countdown" | "countdown,"
        ) {
            return None;
        }
        let rest = rest.strip_suffix(" please").unwrap_or(rest);
        let duration = [" with a timer", " countdown", " timer"]
            .iter()
            .find_map(|suffix| rest.strip_suffix(suffix))
            .unwrap_or(rest);
        parse_duration(duration)
    })?;
    (seconds == requested).then_some(seconds)
}

pub(crate) fn timer_seconds(prompt: &str, args: &mut Map<String, Value>) -> Option<u64> {
    let literal = literal_timer(prompt);
    let numeric = match args.get("seconds") {
        Some(n) => Some(n.as_u64().filter(|n| (1..=86400).contains(n))?),
        None => None,
    };
    // A copied text argument and a computed argument must agree. For a single
    // literal request, avoid trusting the model's arithmetic on numeric input.
    let seconds = if let Some(value) = args.remove("duration") {
        let text = value.as_str().filter(|s| s.len() <= 96)?;
        let parsed = parse_duration(text).or_else(|| confirmed_shorthand(prompt, text))?;
        if literal.is_some_and(|s| s != parsed) || numeric.is_some_and(|s| s != parsed) {
            return None;
        }
        parsed
    } else {
        literal.or(numeric)?
    };
    args.insert("seconds".into(), json!(seconds));
    Some(seconds)
}

fn duration_unit(word: &str) -> Option<u64> {
    match word {
        "second" | "seconds" | "sec" | "secs" => Some(1),
        "minute" | "minutes" | "min" | "mins" => Some(60),
        "hour" | "hours" | "hr" | "hrs" => Some(3600),
        _ => None,
    }
}

/// The single duration stated in a request, such as "1 hour and 20 minutes".
fn stated_seconds(prompt: &str) -> Option<u64> {
    let mut text = String::with_capacity(prompt.len());
    let mut previous = ' ';
    for ch in prompt.to_lowercase().chars() {
        if ch == '-' && previous.is_ascii_digit() {
            text.push(' ');
        } else {
            text.push(ch);
        }
        previous = ch;
    }
    let tokens = text
        .split(|c: char| !c.is_alphanumeric() && c != '.')
        .map(|token| token.trim_end_matches('.'))
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    let mut spans: Vec<(usize, u64)> = Vec::new();
    let mut i = 0;
    while i + 1 < tokens.len() {
        let count = match tokens[i] {
            "a" | "an" | "one" => Some(1),
            number if number.bytes().all(|b| b.is_ascii_digit()) => number.parse::<u64>().ok(),
            _ => None,
        };
        if let (Some(count), Some(factor)) = (count, duration_unit(tokens[i + 1])) {
            let seconds = count.checked_mul(factor)?;
            match spans.last_mut() {
                Some((end, total)) if i == *end || (i == *end + 1 && tokens[*end] == "and") => {
                    *total = total.checked_add(seconds)?;
                    *end = i + 2;
                }
                _ => spans.push((i + 2, seconds)),
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    match spans.as_slice() {
        [(_, seconds)] if (1..=86_400).contains(seconds) => Some(*seconds),
        _ => None,
    }
}

/// "Open Files in Downloads" style requests for one standard folder of the Files app.
fn files_folder(prompt: &str) -> Option<&'static str> {
    if !prompt
        .split_whitespace()
        .skip(1)
        .any(|word| word.trim_matches(|c: char| !c.is_alphanumeric()) == "Files")
    {
        return None;
    }
    let words = words(prompt);
    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let words = match words.as_slice() {
        ["can" | "could" | "would", "you", rest @ ..] => rest,
        words => words,
    };
    let words = words.strip_prefix(&["please"]).unwrap_or(words);
    if !matches!(words.first(), Some(&("open" | "show" | "browse" | "go"))) {
        return None;
    }
    if words
        .iter()
        .skip(1)
        .any(|word| matches!(*word, "and" | "then" | "also") || ACTIONS.contains(word))
        || words.iter().any(|word| names_path(word))
    {
        return None;
    }
    let mut folders = words.iter().filter_map(|word| match *word {
        "downloads" => Some("Downloads"),
        "documents" => Some("Documents"),
        "pictures" => Some("Pictures"),
        "music" => Some("Music"),
        "videos" => Some("Videos"),
        "desktop" => Some("Desktop"),
        _ => None,
    });
    let folder = folders.next()?;
    folders.next().is_none().then_some(folder)
}

/// The first workspace file named by a question that only asks to read files.
fn named_read(prompt: &str) -> Option<&str> {
    let words = words(&unquoted(prompt));
    if words.iter().any(|word| {
        (ACTIONS.contains(&word.as_str())
            && !matches!(
                word.as_str(),
                "read" | "open" | "look" | "check" | "show" | "summarize" | "summarise"
            ))
            || matches!(word.as_str(), "exist" | "exists")
    }) || words.first().is_some_and(|word| word == "where")
    {
        return None;
    }
    paths(prompt).next()
}

fn paths(prompt: &str) -> impl Iterator<Item = &str> {
    prompt
        .split_whitespace()
        .map(|word| {
            word.trim_start_matches(['"', '\'', '`', '(', '“', '‘'])
                .trim_end_matches(['"', '\'', '`', ')', ',', '.', '?', '!', ':', ';', '”', '’'])
        })
        .filter(|word| names_path(word))
        .filter(|path| {
            !path.contains("://")
                && !path.contains('@')
                && !path.starts_with(['/', '~', '.'])
                && !path.split('/').any(|part| part == "..")
        })
}

pub(crate) fn suggestions(prompt: &str, task: Task, tools: &[Value]) -> String {
    let tokens = words(&unquoted(prompt));
    let has = |choices: &[&str]| tokens.iter().any(|word| choices.contains(&word.as_str()));
    let first = tokens.first().map(String::as_str);
    let explanation = matches!(
        first,
        Some("why" | "explain" | "define" | "describe" | "translate")
    ) || matches!(
        tokens.get(1).map(String::as_str),
        Some("do" | "does" | "can")
    ) && first == Some("how")
        || matches!(
            first,
            Some("is" | "are" | "do" | "does" | "would" | "if" | "what" | "what's")
        ) && !has(PERSONAL)
            && !has(&["on", "connected", "available", "free", "using"]);
    if terminal_request(prompt) {
        return "Suggested local actions (optional): Reply in plain text. The user's terminal is unavailable. The sandbox is a different environment.".into();
    }
    let setting = has(&[
        "brightness",
        "volume",
        "theme",
        "mode",
        "size",
        "light",
        "disturb",
        "notifications",
    ]);
    let status = setting
        && has(&["enabled", "disabled", "set", "on", "off"])
        && matches!(first, Some("is" | "are" | "what" | "what's"));
    let mail = has(&["email", "mail", "message"])
        && !has(&["launch", "open"])
        && (has(&["find", "search", "read", "my", "look", "from", "says"])
            || has(&["code", "invoice"]));
    let save_note =
        has(&["note", "notes"]) && has(&["save", "put", "create", "make", "write", "jot"]);
    let timer = has(&["timer", "countdown"])
        || (has(&["time", "count"]) && stated_seconds(prompt).is_some());
    let calculated = timer && has(&["start", "set"]) && has(&["that", "result", "many"]);
    if !status
        && !mail
        && !save_note
        && !calculated
        && (self_contained(prompt)
            || (explanation
                && named_read(prompt).is_none()
                && !has(&["my", "our", "today", "tomorrow", "yesterday"])))
    {
        return "Suggested local actions (optional): None needed for a general question. Answer in plain text from your knowledge without calling tools unless the user needs a live result.".into();
    }
    let mut hints = Vec::new();
    let mut offer = |name: &'static str, reason: &str| {
        if tools.iter().any(|t| t["function"]["name"] == name) && hints.len() < 4 {
            hints.push(format!("{name} ({reason})"));
        }
    };
    let folder = files_folder(prompt);
    let read = named_read(prompt).is_some()
        || (has(&["read", "compare", "check", "look"]) && paths(prompt).next().is_some());
    if task == Task::Rename || (has(&["change"]) && has(&["name"]) && paths(prompt).count() == 2) {
        offer("file_rename", "rename in workspace");
    } else if read {
        for path in paths(prompt).filter(|p| p.len() <= 160).take(3) {
            offer("file_read", &format!("read relative path {path:?}"));
        }
    } else if task == Task::Files && folder.is_none() {
        offer("files_list", "workspace contents");
    }
    if mail {
        offer("mail_search", "find the message by sender or subject");
        if has(&[
            "read",
            "says",
            "code",
            "explain",
            "amount",
            "tell",
            "translate",
        ]) {
            offer("mail_read", "read the returned message id before answering");
        }
    }
    if save_note {
        offer(
            "notes_create",
            "save just the requested text or translation",
        );
    }
    if has(&["calendar", "scheduled"]) && !has(&["launch", "open", "bring", "add", "create"]) {
        offer("calendar_list", "use today or tomorrow for day");
    }
    if timer {
        let reason = if calculated {
            "use the calculated result as seconds".to_owned()
        } else {
            literal_timer(prompt)
                .or_else(|| stated_seconds(prompt))
                .map_or_else(
                    || "copy the duration".to_owned(),
                    |n| format!("duration: {n} seconds"),
                )
        };
        offer("start_timer", &reason);
    }
    for word in &tokens {
        let metric = match word.as_str() {
            "battery" => "battery",
            "cpu" => "cpu",
            "memory" | "ram" => "memory",
            "wifi" | "wi-fi" | "network" => "network",
            _ => continue,
        };
        offer("device_status", &format!("live {metric} reading"));
    }
    if let Some(folder) = folder {
        offer("open_app", &format!("app=Files, folder={folder}"));
    } else if has(&["launch", "bring", "open"]) && (!read || has(&["launch", "app"])) {
        offer("open_app", "launch an app");
    }
    if folder.is_none() && has(&["downloaded", "downloads"]) {
        offer("find_downloads", "download history");
    }
    if setting || has(&["settings"]) {
        let query = if has(&["volume"]) {
            "volume"
        } else if has(&["brightness"]) {
            "brightness"
        } else if has(&["disturb"]) {
            "do not disturb"
        } else if has(&["size"]) && has(&["text"]) {
            "text size"
        } else if has(&["night"]) && has(&["light"]) {
            "night light"
        } else if has(&["theme", "mode"]) {
            "theme"
        } else {
            "short preference name"
        };
        offer("search_settings", &format!("query={query}"));
        if !status
            && has(&[
                "set", "turn", "switch", "change", "make", "bump", "dim", "want", "silence",
                "back", "lower", "raise", "enable", "disable", "put", "to",
            ])
        {
            offer(
                "set_setting",
                "apply the requested value to the returned id",
            );
        }
    }
    match task {
        Task::Screen => offer("screenshot", "screen capture"),
        Task::Write => offer("file_write", "workspace edit"),
        Task::Device(tool) => offer(tool.name(), "desktop request"),
        _ => {}
    }
    if hints.is_empty() {
        String::new()
    } else {
        format!(
            "Suggested local actions (optional): {}",
            hints.join(" then ")
        )
    }
}

// Keep the beginning for context and add the lines that best match the
// question. Terms common to many lines or part of the file name carry no
// signal. Only an excerpt is sent, never a second read of the file.
pub(crate) fn excerpt(text: &str, question: &str, path: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let path = path.to_lowercase();
    let named = path
        .split(|c: char| !c.is_alphanumeric())
        .collect::<Vec<_>>();
    let lower = question.to_lowercase();
    let mut terms = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() > 2 && !STOP.contains(s) && !named.contains(s))
        .collect::<Vec<_>>();
    terms.dedup();
    terms.truncate(20);
    let lines = text.lines().map(str::to_lowercase).collect::<Vec<_>>();
    let common = (lines.len() / 4).max(3);
    terms.retain(|term| lines.iter().filter(|line| line.contains(*term)).count() <= common);
    let mut ranked = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let hits = terms.iter().filter(|term| line.contains(**term)).count();
            (hits > 0).then_some((std::cmp::Reverse(hits), i))
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable();
    let mut selected = ranked.iter().take(6).map(|(_, i)| *i).collect::<Vec<_>>();
    selected.sort_unstable();
    let mut relevant = String::new();
    for (i, line) in text.lines().enumerate() {
        if selected.contains(&i) {
            let end = line.floor_char_boundary(240.min(line.len()));
            relevant.push_str("\n…\n");
            relevant.push_str(&line[..end]);
        }
    }
    let budget = if relevant.is_empty() {
        limit
    } else {
        limit.min(1536)
    };
    relevant.truncate(relevant.floor_char_boundary(budget.saturating_sub(256)));
    let prefix = text.floor_char_boundary(budget.saturating_sub(relevant.len() + 8));
    format!("{}{}\n…", &text[..prefix], relevant)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_template_requires_a_text_duration() {
        let mut tool =
            json!({"function":{"name":"start_timer","parameters":{"required":["seconds"]}}});
        timer_schema(&mut tool);
        let schema = &tool["function"]["parameters"];
        assert_eq!(schema["required"], json!(["duration"]));
        assert_eq!(schema["properties"]["duration"]["type"], "string");
    }

    #[test]
    fn ambiguous_timer_text_needs_independent_units() {
        for (request, text, expected) in [
            ("Set a timer for 12 minutes", "720", Some(720)),
            ("Please time 1 hour and 30 minutes", "1:30", None),
            ("Count down 90 seconds", "1:30", Some(90)),
            ("Timer for 6 minutes please", "06:00", Some(360)),
            ("Start a timer for half of 6 minutes", "360", None),
            ("Start a timer for -6 minutes", "360", None),
            ("Start a timer", "6:00", None),
            ("Time 2 minutes", "1:60", None),
            ("Start a 2 minute timer and a 5 minute timer", "120", None),
        ] {
            assert_eq!(confirmed_shorthand(request, text), expected);
        }
    }

    #[test]
    fn local_timer_converts_only_after_selection() {
        for (prompt, mut args, seconds) in [
            (
                "Set a timer for 1 hour and 20 minutes.",
                json!({"seconds":5400}),
                4800,
            ),
            (
                "Can you time 1 hour and 30 minutes?",
                json!({"seconds":90}),
                5400,
            ),
            (
                "Start a timer",
                json!({"duration":"1 hour 30 minutes"}),
                5400,
            ),
            ("Start a timer", json!({"duration":"80 min"}), 4800),
            ("Start a timer", json!({"duration":"1:30:00"}), 5400),
            ("Start a timer", json!({"duration":"24:00:00"}), 86400),
            (
                "Start a timer for half of 10 minutes",
                json!({"seconds":300}),
                300,
            ),
        ] {
            assert_eq!(
                timer_seconds(prompt, args.as_object_mut().unwrap()),
                Some(seconds)
            );
            assert_eq!(args, json!({"seconds":seconds}));
        }
        for mut args in [
            json!({"duration":"1:60:00"}),
            json!({"duration":"0:00:00"}),
            json!({"duration":"1:30"}),
            json!({"duration":"24:00:01"}),
            json!({"duration":"-3 minutes"}),
            json!({"duration":"2 mins","seconds":5}),
            json!({"seconds":86401}),
            json!({"duration":"3 hours later"}),
        ] {
            assert_eq!(
                timer_seconds("Set a timer", args.as_object_mut().unwrap()),
                None
            );
        }
    }

    #[test]
    fn compound_hints_keep_the_next_step_available() {
        let tools: Vec<_> = [
            "mail_search",
            "mail_read",
            "notes_create",
            "file_read",
            "open_app",
        ]
        .iter()
        .map(|name| json!({"function":{"name":name}}))
        .collect();
        let hints = suggestions(
            "Read the email from Dana and save a note",
            Task::Text,
            &tools,
        );
        assert!(hints.find("mail_search").unwrap() < hints.find("mail_read").unwrap());
        assert!(hints.find("mail_read").unwrap() < hints.find("notes_create").unwrap());
        let hints = suggestions(
            "Read first.txt and second.txt then launch the app",
            Task::Files,
            &tools,
        );
        assert!(hints.find("first.txt").unwrap() < hints.find("second.txt").unwrap());
        assert!(hints.find("second.txt").unwrap() < hints.find("open_app").unwrap());
    }

    #[test]
    fn general_questions_suggest_direct_answers() {
        for prompt in [
            "What is 17 plus 26?",
            "Translate 'open the calendar' into Spanish.",
            "What does CPU stand for?",
            "What is the difference between RAM and storage?",
            "Why is the sky blue? Keep it short.",
            "Define bandwidth in one sentence.",
        ] {
            assert!(self_contained(prompt), "{prompt}");
        }
        for prompt in [
            "Translate 'good night' into Spanish and save it as a note.",
            "Explain only what the ferry email says.",
            "What does the error in build.log mean?",
            "What is the difference between plan-a.txt and plan-b.txt?",
            "What does my calendar entry mean?",
            "Translate my latest email into Spanish",
            "How busy is the CPU?",
            "What's the volume set to?",
            "How much RAM is free right now?",
            "What is 6 times 7? Start a timer for that many seconds.",
            "What network am I on?",
            "Open Calculator.",
        ] {
            assert!(!self_contained(prompt), "{prompt}");
        }
    }

    #[test]
    fn hints_distinguish_explanations_from_live_readings() {
        let tools = [serde_json::json!({"function":{"name":"device_status"}})];
        for (request, expected) in [
            ("Why does a battery wear out?", "plain text"),
            ("What is my battery level?", "device_status"),
        ] {
            let hint = suggestions(request, Task::Text, &tools);
            assert!(hint.contains(expected), "{hint}");
        }
        assert!(!suggestions("Check battery", Task::Text, &[]).contains("device_status"));
    }

    #[test]
    fn terminal_requests_name_the_terminal() {
        assert!(terminal_request("Run pwd in the terminal."));
        assert!(terminal_request(
            "Can you run uname -a for me in a terminal?"
        ));
        assert!(!terminal_request("Run a search for shell scripts"));
        assert!(!terminal_request("Open the Terminal app."));
    }

    #[test]
    fn only_a_literal_timer_can_validate_the_selected_duration() {
        assert_eq!(
            literal_timer("Could you start a timer for 2 hours and 5 minutes?"),
            Some(7500)
        );
        for request in [
            "Start a timer for half of 20 minutes",
            "Set a timer for 10 minutes and another for 5 minutes",
            "Start a timer for -5 minutes",
            "Set a timer for 1 hour and a half",
            "Read the recipe and set a timer for 5 minutes less",
            "Translate 'set a timer for 5 minutes'",
        ] {
            assert_eq!(literal_timer(request), None, "{request}");
        }
    }

    #[test]
    fn durations_are_read_only_when_unambiguous() {
        for (request, seconds) in [
            ("Set a timer for 1 hour and 20 minutes.", 4800),
            ("Start a 25-minute countdown.", 1500),
            ("Time 2 minutes 30 seconds for my tea.", 150),
            ("Set a timer for an hour", 3600),
            ("Start a timer for 24 hours", 86400),
        ] {
            assert_eq!(stated_seconds(request), Some(seconds), "{request}");
        }
        for request in [
            "Start a timer for 0 seconds",
            "Set a timer for 25 hours",
            "Start a timer for 4294967295 hours",
            "Set a timer for 5 minutes, then another for 10 minutes",
            "What's 6 times 7? Start a timer for that many seconds.",
        ] {
            assert_eq!(stated_seconds(request), None, "{request}");
        }
    }

    #[test]
    fn files_folders_need_the_app_and_a_single_request() {
        assert_eq!(files_folder("Open Files in Downloads."), Some("Downloads"));
        assert_eq!(
            files_folder("Show me my Documents folder in Files."),
            Some("Documents")
        );
        for prompt in [
            "Open Files in Downloads and delete it",
            "List today's PDF downloads and then open Files in Downloads.",
            "Open my files in Downloads",
            "Open Files in Music and Videos",
            "Which files are in Downloads?",
        ] {
            assert_eq!(files_folder(prompt), None, "{prompt}");
        }
    }

    #[test]
    fn read_hints_recognize_relative_file_names() {
        for (prompt, path) in [
            ("What does the error in build.log mean?", "build.log"),
            ("Open trip.txt and tell me where I'm going.", "trip.txt"),
            (
                "What is the difference between plan-a.txt and plan-b.txt?",
                "plan-a.txt",
            ),
        ] {
            assert_eq!(named_read(prompt), Some(path), "{prompt}");
        }
        for prompt in [
            "Change the name of notes.txt to old-notes.txt.",
            "Save the summary to out.txt",
            "Where is report.pdf?",
            "Delete old.log",
            "Read ../secret.txt",
            "Email bob@example.org",
            "What is on my calendar?",
        ] {
            assert_eq!(named_read(prompt), None, "{prompt}");
        }
    }

    #[test]
    fn excerpts_are_bounded_and_keep_late_matches() {
        let body = format!("{}\nRoom: L4\n{}", "α".repeat(3000), "文".repeat(3000));
        let result = excerpt(&body, "Which room?", "a.txt", 3072);
        assert!(result.len() <= 3072 && result.contains("L4"));
        let mut lines = (0..150)
            .map(|i| format!("Record {i}: room cleaned."))
            .collect::<Vec<_>>();
        lines.insert(90, "Gate: D73".into());
        let result = excerpt(
            &lines.join("\n"),
            "Read rooms.txt and tell me the room gate",
            "rooms.txt",
            3072,
        );
        assert!(result.contains("D73"));
    }
}
