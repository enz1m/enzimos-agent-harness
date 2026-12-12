// SPDX-License-Identifier: MIT
//! Request checks that keep a small on-device model grounded in the user's words.
//!
//! Each check errs towards the unchanged turn: when a request is not clearly
//! covered, the model keeps its normal tool menu.
use serde_json::{Value, json};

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

fn paths(prompt: &str) -> Vec<String> {
    let mut found = Vec::new();
    for word in words(prompt) {
        if names_path(&word) && !found.contains(&word) {
            found.push(word);
        }
    }
    found
}

/// A general question or translation that needs nothing from the desktop.
pub(crate) fn self_contained(prompt: &str) -> bool {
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
pub(crate) fn terminal_request(prompt: &str) -> bool {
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

/// The single duration stated in a request, such as "1 hour and 20 minutes".
pub(crate) fn stated_seconds(prompt: &str) -> Option<u64> {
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
    let unit = |word: &str| match word {
        "second" | "seconds" | "sec" | "secs" => Some(1),
        "minute" | "minutes" | "min" | "mins" => Some(60),
        "hour" | "hours" | "hr" | "hrs" => Some(3600),
        _ => None,
    };
    let mut spans: Vec<(usize, u64)> = Vec::new();
    let mut i = 0;
    while i + 1 < tokens.len() {
        let count = match tokens[i] {
            "a" | "an" | "one" => Some(1),
            number if number.bytes().all(|b| b.is_ascii_digit()) => number.parse::<u64>().ok(),
            _ => None,
        };
        if let (Some(count), Some(factor)) = (count, unit(tokens[i + 1])) {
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
pub(crate) fn files_folder(prompt: &str) -> Option<Value> {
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
    folders
        .next()
        .is_none()
        .then(|| json!({"app":"Files","folder":folder}))
}

/// The first workspace file named by a question that only asks to read files.
pub(crate) fn named_read(prompt: &str) -> Option<String> {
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
        .map(str::to_owned)
        .filter(|path| {
            !path.contains("://")
                && !path.contains('@')
                && !path.starts_with(['/', '~', '.'])
                && !path.split('/').any(|part| part == "..")
        })
}

/// Whether a request continues after reading `read`, with another file or action.
pub(crate) fn needs_more_tools(prompt: &str, read: &str) -> bool {
    let read = read.to_lowercase();
    if paths(prompt).iter().any(|path| *path != read) {
        return true;
    }
    let words = words(prompt);
    let after = words
        .iter()
        .position(|word| *word == read)
        .map_or(&words[..], |i| &words[i + 1..]);
    after
        .iter()
        .any(|word| word != "show" && ACTIONS.contains(&word.as_str()))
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
    fn general_questions_are_answered_without_tools() {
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
    fn terminal_requests_name_the_terminal() {
        assert!(terminal_request("Run pwd in the terminal."));
        assert!(terminal_request(
            "Can you run uname -a for me in a terminal?"
        ));
        assert!(!terminal_request("Run a search for shell scripts"));
        assert!(!terminal_request("Open the Terminal app."));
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
        assert_eq!(
            files_folder("Open Files in Downloads."),
            Some(json!({"app":"Files","folder":"Downloads"}))
        );
        assert_eq!(
            files_folder("Show me my Documents folder in Files."),
            Some(json!({"app":"Files","folder":"Documents"}))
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
    fn questions_about_a_named_file_read_it_first() {
        for (prompt, path) in [
            ("What does the error in build.log mean?", "build.log"),
            ("Open trip.txt and tell me where I'm going.", "trip.txt"),
            (
                "What is the difference between plan-a.txt and plan-b.txt?",
                "plan-a.txt",
            ),
        ] {
            assert_eq!(named_read(prompt).as_deref(), Some(path), "{prompt}");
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
    fn reads_continue_only_for_more_work() {
        assert!(needs_more_tools(
            "Read a.txt and open the application it names",
            "a.txt"
        ));
        assert!(needs_more_tools("Read a.txt then read b.txt.", "a.txt"));
        assert!(needs_more_tools(
            "Read q1.txt and q2.txt, then tell me both figures.",
            "q1.txt"
        ));
        assert!(!needs_more_tools(
            "Read a.txt and tell me the total",
            "a.txt"
        ));
        assert!(!needs_more_tools(
            "Read a.txt. Which spot is mine?",
            "a.txt"
        ));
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
