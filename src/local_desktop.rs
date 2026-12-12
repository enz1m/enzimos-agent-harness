// SPDX-License-Identifier: MIT
//! Optional hints for on-device completions.

use crate::local::Task;
use serde_json::Value;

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
    let mut parts = lower.split_whitespace().peekable();
    if matches!(parts.peek(), Some(&("can" | "could" | "would"))) {
        parts.next();
        if parts.next()? != "you" {
            return None;
        }
    }
    parts.next_if_eq(&"please");
    if !matches!(parts.next()?, "set" | "start") {
        return None;
    }
    parts.next_if_eq(&"a");
    if !matches!(parts.next()?, "timer" | "countdown") {
        return None;
    }
    parts.next_if_eq(&"for");
    let mut previous = u64::MAX;
    let mut total = 0u64;
    while let Some(number) = parts.next() {
        let count = match number {
            "a" | "an" | "one" => 1,
            _ => number.parse::<u64>().ok()?,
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
    prompt
        .split_whitespace()
        .map(|word| {
            word.trim_start_matches(['"', '\'', '`', '(', '“', '‘'])
                .trim_end_matches(['"', '\'', '`', ')', ',', '.', '?', '!', ':', ';', '”', '’'])
        })
        .find(|word| names_path(word))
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
    if self_contained(prompt)
        || (explanation
            && named_read(prompt).is_none()
            && !has(&["my", "our", "today", "tomorrow", "yesterday"]))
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
    if let Some(folder) = folder {
        offer("open_app", &format!("Files folder {folder:?}"));
    } else if has(&["open", "launch"]) {
        offer("open_app", "launch an app");
    }
    if has(&["timer", "countdown"]) {
        let reason = stated_seconds(prompt).map_or_else(
            || "countdown".to_owned(),
            |n| format!("countdown, seconds={n}"),
        );
        offer("start_timer", &reason);
    }
    if has(&[
        "battery", "cpu", "memory", "ram", "wifi", "wi-fi", "network",
    ]) {
        offer("device_status", "live reading");
    }
    if folder.is_none() && has(&["downloaded", "downloads"]) {
        offer("find_downloads", "download history");
    }
    if has(&[
        "settings",
        "brightness",
        "volume",
        "theme",
        "mode",
        "notifications",
        "light",
        "disturb",
    ]) {
        offer("search_settings", "preference lookup");
    }
    match task {
        Task::Screen => offer("screenshot", "screen capture"),
        Task::Rename => offer("file_rename", "rename in workspace"),
        Task::Files if folder.is_none() => {
            if let Some(path) = named_read(prompt).filter(|path| path.len() <= 160) {
                offer(
                    "file_read",
                    &format!("named file, relative path {path:?} without a workspace prefix"),
                );
            } else {
                offer("files_list", "workspace contents");
            }
        }
        Task::Write => offer("file_write", "workspace edit"),
        Task::Device(tool) => offer(tool.name(), "desktop request"),
        _ => {}
    }
    if hints.is_empty() {
        String::new()
    } else {
        format!("Suggested local actions (optional): {}", hints.join(", "))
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
