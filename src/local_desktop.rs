// SPDX-License-Identifier: MIT
//! Optional hints for on-device completions.

use crate::local::Task;
use chrono::{Datelike, Month, NaiveDate, Weekday};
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

// What Studio does to a recording that is already there.
const IMPROVEMENTS: &[&str] = &[
    "better", "nicer", "improve", "polish", "shorten", "shorter", "trim", "cut", "zoom",
    "zooms", "captions", "caption", "subtitles", "pauses", "silence", "ums", "music", "title",
    "vertical", "tall", "square",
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

pub(crate) fn words(text: &str) -> Vec<String> {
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
        "name"
            | "list"
            | "give"
            | "suggest"
            | "what"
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

// A repair must be supported by one complete duration in the current request.
// Keep operators, signs and decimals intact so partial parses cannot turn a
// calculation, range or correction into an unintended countdown.
fn literal_timer(prompt: &str) -> Option<u64> {
    let lower = prompt
        .trim()
        .trim_end_matches(['.', '!', '?', ','])
        .to_ascii_lowercase();
    let mut text = lower.as_str();
    for prefix in ["can you ", "could you ", "would you "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest;
            break;
        }
    }
    text = text.strip_prefix("please ").unwrap_or(text);
    text = text
        .strip_suffix(" please")
        .unwrap_or(text)
        .trim_end_matches(',');
    // Preserve the full duration, including smaller units, in one strict parse.
    let mut tokens = text.split_whitespace().peekable();
    let mut prefix = Vec::new();
    while let Some(&word) = tokens.peek() {
        if word.starts_with(|c: char| c.is_ascii_digit()) || word == "one" {
            break;
        }
        if matches!(word, "a" | "an")
            && tokens
                .clone()
                .nth(1)
                .is_some_and(|s| duration_unit(s).is_some())
        {
            break;
        }
        prefix.push(word.trim_end_matches(','));
        tokens.next();
    }
    let mut span = String::new();
    while let Some(&word) = tokens.peek() {
        let token = word.trim_end_matches(',');
        if let Some((number, unit)) = token.split_once('-')
            && !number.is_empty()
            && number.bytes().all(|b| b.is_ascii_digit())
            && duration_unit(unit).is_some()
        {
            span.push_str(number);
            span.push(' ');
            span.push_str(unit);
        } else if matches!(token, "and" | "a" | "an" | "one")
            || duration_unit(token).is_some()
            || token.bytes().all(|b| b.is_ascii_digit() || b == b':')
        {
            span.push_str(token);
        } else {
            break;
        }
        span.push(' ');
        tokens.next();
    }
    let tail = tokens.collect::<Vec<_>>();
    let prefix = match prefix.as_slice() {
        ["start" | "set" | "make", rest @ ..]
        | ["give", "me", rest @ ..]
        | ["i", "need" | "want", rest @ ..] => rest,
        words => words,
    };
    let prefix = prefix.strip_prefix(&["a"]).unwrap_or(prefix);
    let tail = match (prefix, tail.as_slice()) {
        (
            ["time"]
            | ["count", "down"]
            | ["timer" | "countdown"]
            | ["timer" | "countdown", "for" | "of"],
            rest,
        ) => rest,
        ([], ["timer" | "countdown", rest @ ..]) => rest,
        (["remind", "me", "in"], ["with", "a", "timer"]) => &[][..],
        (["remind", "me", "with", "a", "timer", "in"], []) => &[][..],
        _ => return None,
    };
    // A purpose may follow a countdown. Reject additional quantities or actions.
    if !tail.is_empty()
        && (!matches!(tail, ["for", _, ..])
            || tail.iter().any(|w| {
                w.contains(|c: char| c.is_ascii_digit())
                    || duration_unit(w).is_some()
                    || matches!(
                        *w,
                        "and"
                            | "or"
                            | "another"
                            | "instead"
                            | "less"
                            | "more"
                            | "timer"
                            | "countdown"
                    )
            }))
    {
        return None;
    }
    parse_duration(&span)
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

// Called only after the model selects an advertised timer. The provider may
// have emitted invalid JSON. Never derive a default from another turn.
pub(crate) fn timer_arguments(prompt: &str) -> Option<Value> {
    literal_timer(prompt).map(|seconds| json!({"seconds":seconds}))
}

pub(crate) fn duration_unit(word: &str) -> Option<u64> {
    match word {
        "second" | "seconds" | "sec" | "secs" => Some(1),
        "minute" | "minutes" | "min" | "mins" => Some(60),
        "hour" | "hours" | "hr" | "hrs" => Some(3600),
        _ => None,
    }
}

/// "Open Files in Downloads" style requests for one standard folder of the Files app.
pub(crate) fn files_folder(prompt: &str) -> Option<&'static str> {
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

/// Standard folders of the home directory the request names, with the word before each.
fn home_folder_names(prompt: &str) -> impl Iterator<Item = (&'static str, String)> {
    let words: Vec<_> = prompt
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    (0..words.len()).filter_map(move |i| {
        let folder = ["Downloads", "Documents", "Pictures", "Videos", "Desktop"]
            .into_iter()
            .find(|folder| {
                words[i] == *folder
                    || (words[i].eq_ignore_ascii_case(folder)
                        && words.get(i + 1).is_some_and(|next| next == "folder"))
            })?;
        let before = i.checked_sub(1).map_or("", |i| words[i].as_str());
        Some((folder, before.to_lowercase()))
    })
}

/// The folder a request starts from. A folder after "to" is only a destination.
fn home_folder(prompt: &str) -> Option<&'static str> {
    home_folder_names(prompt)
        .find(|(_, before)| !matches!(before.as_str(), "to" | "into"))
        .map(|(folder, _)| folder)
}

/// Files the request asks to write, as opposed to those it asks to read.
fn write_targets(prompt: &str) -> Vec<&str> {
    let mut writing = false;
    let mut targets = Vec::new();
    for word in prompt.split_whitespace() {
        let bare = word
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase();
        match bare.as_str() {
            "save" | "write" | "create" | "put" | "update" | "append" => writing = true,
            "read" | "open" | "check" | "compare" | "look" | "list" | "review" | "rename" => {
                writing = false;
            }
            _ => {}
        }
        if writing
            && let Some(path) = paths(word).next()
            && !targets.contains(&path)
        {
            targets.push(path);
        }
    }
    targets
}

/// The date a request names: a day and month, the next such weekday, today or tomorrow.
fn event_date(prompt: &str, today: NaiveDate) -> Option<NaiveDate> {
    let words = words(prompt);
    if words
        .iter()
        .any(|word| matches!(word.as_str(), "last" | "past" | "every" | "each"))
    {
        return None;
    }
    let past = words
        .iter()
        .any(|w| matches!(w.as_str(), "did" | "was" | "were" | "had"));
    let day = |i: Option<usize>| {
        words
            .get(i?)?
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .parse()
            .ok()
    };
    let named = words.iter().enumerate().find_map(|(i, word)| {
        if let Ok(weekday) = word.parse::<Weekday>() {
            return (word.len() > 3)
                .then(|| today.iter_days().skip(1).find(|d| d.weekday() == weekday))?;
        }
        let month = word.parse::<Month>().ok()?.number_from_month();
        let (day, end) = match day(i.checked_sub(1)).filter(|d| *d <= 31) {
            Some(day) => (day, i),
            None => (day(Some(i + 1))?, i + 1),
        };
        if let Some(year) = words.get(end + 1).filter(|w| w.len() == 4)
            && let Ok(year) = year.parse()
        {
            return NaiveDate::from_ymd_opt(year, month, day);
        }
        let step = if past { -1 } else { 1 };
        // Leap days can be eight years apart across a century.
        (0..=8)
            .filter_map(|n| NaiveDate::from_ymd_opt(today.year() + step * n, month, day))
            .find(|date| if past { *date < today } else { *date >= today })
    });
    named.or_else(|| {
        let i = words
            .iter()
            .position(|word| matches!(word.as_str(), "today" | "tonight" | "tomorrow"))?;
        let days = match (words[i].as_str(), i.checked_sub(1).map(|i| words[i].as_str())) {
            ("tomorrow", Some("after")) => 2,
            ("tomorrow", _) => 1,
            _ => 0,
        };
        today.iter_days().nth(days)
    })
}

/// A single relative day for checking a proposed event. Leave ranges, offsets,
/// quoted titles and competing dates to the model.
fn relative_day(prompt: &str, today: NaiveDate) -> Option<NaiveDate> {
    let text = unquoted(prompt);
    let words = words(&text);
    if words.iter().any(|w| {
        matches!(w.as_str(), "before" | "after" | "yesterday" | "day" | "days" | "week"
            | "weeks" | "weekend" | "later" | "earlier" | "instead" | "not" | "or")
            || w.parse::<Month>().is_ok()
            || w.contains('/') || w.matches('-').count() >= 2
    }) {
        return None;
    }
    let mut days = words.iter().enumerate().filter(|(_, w)| {
        matches!(w.as_str(), "today" | "tomorrow" | "tonight") || w.parse::<Weekday>().is_ok()
    });
    let (i, word) = days.next()?;
    if days.next().is_some() {
        return None;
    }
    let date = event_date(&text, today)?;
    if word.parse::<Weekday>().is_ok() {
        // "Next Friday" can mean either Friday when this week's is still ahead.
        if i == 0 || words[i - 1] != "next" || date.iso_week() == today.iso_week() {
            return None;
        }
    }
    Some(date)
}

/// Ask for another call instead of editing the model's arguments.
pub(crate) fn check_day(prompt: &str, call: &(String, Value)) -> Option<String> {
    let date = match call.0.as_str() {
        "calendar_create_event" => call.1["date"].as_str()?,
        "calendar_list_events" if call.1["from"] == call.1["to"] => call.1["from"].as_str()?,
        _ => return None,
    };
    let day = relative_day(prompt, chrono::Local::now().date_naive())?;
    (date != day.to_string()).then(|| format!(
        "{}The requested day is {day}, but the call says {date}. Check the date and try again or ask the user.",
        crate::grounding::NOT_DONE
    ))
}

/// The day a calendar question is about, when it is about a single one.
fn asked_day(prompt: &str, today: NaiveDate) -> Option<NaiveDate> {
    let several = words(prompt).iter().any(|word| {
        matches!(
            word.as_str(),
            "and" | "or" | "to" | "until" | "through" | "between" | "from" | "after" | "before"
                | "since" | "week" | "weekend" | "month" | "days" | "next"
        )
    });
    event_date(prompt, today).filter(|_| !several)
}

/// A short alternative to the generic suggestion on an unambiguous workspace
/// request. Keep filenames in the user message, never in the system hint.
pub(crate) fn workspace_hint(
    prompt: &str,
    hints: &str,
    tools: &[Value],
) -> Option<(String, &'static str)> {
    let lower = prompt.to_lowercase();
    let words = words(&unquoted(&lower));
    let has = |terms: &[&str]| words.iter().any(|w| terms.contains(&w.as_str()));
    if has(&["folder", "downloads", "desktop", "directory", "files", "don't", "never",
        "not", "already", "copy", "move", "delete", "would", "shouldn't", "explain",
        "why", "how", "example", "translate", "undo", "cancel"])
        || lower.contains("do i ") || lower.contains("can i ") || lower.contains("://")
    {
        return None;
    }
    let available = |name: &str| tools.iter().any(|t| t["function"]["name"] == name);
    let mut names = paths(prompt);
    let path = names.next()?;
    let simple = |name: &str| name.len() <= 160
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !simple(path) {
        return None;
    }
    if let Some(new_name) = names.next() {
        let args = hints.strip_prefix("Suggested local actions (optional): ")?;
        if names.next().is_none() && simple(new_name) && available("file_rename")
            && args.starts_with("file_rename (") && !args.contains(" then ")
            && (has(&["rename"]) || has(&["name"]) && has(&["change"]))
        {
            return Some((format!("Optional: {args}"), "Workspace: file_rename."));
        }
        return None;
    }
    if path.to_ascii_lowercase().ends_with(".txt") && available("file_write")
        && (has(&["save", "create", "make", "put", "write"]) || lower.starts_with("new note "))
        && !has(&["read", "show", "edit", "append", "update", "replace", "open", "rename",
            "existing", "overwrite", "current"])
        && !hints.contains("None needed") && !hints.contains("mail_")
    {
        return Some((format!("file_write ({path})"), "New file: file_write."));
    }
    None
}

fn named_file(prompt: &str) -> bool {
    paths(prompt).any(|path| !path.contains('/'))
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

// An explicit sender followed by a separate request about the contents.
// Leave multi-word names, filters and alternative senders to the model.
pub(crate) fn mail_sender(prompt: &str) -> Option<String> {
    if unquoted(prompt) != prompt {
        return None;
    }
    let words = words(prompt);
    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let from = words.iter().position(|w| *w == "from")?;
    if !matches!(
        words.get(from.checked_sub(1)?)?,
        &("mail" | "email" | "message")
    ) {
        return None;
    }
    let rest = &words[from + 1..];
    let rest = rest.strip_prefix(&["the"]).unwrap_or(rest);
    match rest {
        [
            name,
            "and" | "then",
            "tell" | "read" | "give" | "summarize" | "summarise" | "show" | "extract",
            ..,
        ] if name.chars().all(char::is_alphabetic)
            && !matches!(*name, "my" | "our" | "me" | "them" | "him" | "her") =>
        {
            Some((*name).to_owned())
        }
        _ => None,
    }
}

// Calendar reports local wall-clock minutes, including 1440 at the end of a day.
pub(crate) fn calendar_times(result: &mut Value) {
    let Some(events) = result.get_mut("events").and_then(Value::as_array_mut) else {
        return;
    };
    for event in events {
        let Some(fields) = event.as_object_mut() else {
            continue;
        };
        for (key, label) in [("start_minute", "local_start"), ("end_minute", "local_end")] {
            if fields.get("all_day") == Some(&Value::Bool(true)) {
                fields.remove(key);
            } else if let Some(minutes @ 0..=1440) = fields.get(key).and_then(Value::as_u64) {
                fields.remove(key);
                fields.insert(
                    label.into(),
                    json!(format!("{:02}:{:02}", minutes / 60, minutes % 60)),
                );
            }
        }
    }
}

const GENERAL: &str = "Suggested local actions (optional): None needed for a general question. Answer in plain text from your knowledge without calling tools unless the user needs a live result.";

const EARLIER_PICTURE: &str = "Suggested local actions (optional): None needed for a general question. Answer in plain text from your knowledge without calling tools, or from the picture earlier in this chat if the question is about it, unless the user needs a live result.";

/// A question beside a picture is about the picture; a request keeps its suggestions.
pub(crate) fn picture_suggestions(hints: String, message: &Value) -> String {
    let files = message["attachments"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let words = words(message["content"].as_str().unwrap_or_default());
    let question = matches!(
        words.first().map(String::as_str),
        Some(
            "what" | "what's" | "which" | "who" | "where" | "when" | "how" | "is" | "are" | "does"
        )
    );
    if !crate::attachment::has_images(files) || !question && !hints.is_empty() && hints != GENERAL {
        return hints;
    }
    let source = if files.iter().any(|file| {
        file["recognized"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    }) {
        "Take words and numbers from the recognized text, and the rest from the picture. If the text you need is too small to read, call zoom_picture with a box around it."
    } else {
        return crate::pictures::HINT.to_owned();
    };
    format!("Suggested local actions (optional): None needed. {source}")
}

/// The newest message with a picture before `messages[active]`, unless that one brings files.
pub(crate) fn earlier_picture(messages: &[Value], active: usize) -> Option<usize> {
    if messages[active]["attachments"]
        .as_array()
        .is_some_and(|files| !files.is_empty())
    {
        return None;
    }
    messages[..active].iter().rposition(|message| {
        let files = message["attachments"].as_array();
        files.is_some_and(|files| crate::attachment::has_images(files))
    })
}

/// Whether the request in `messages[active]` may be about the picture in `messages[picture]`.
/// `hints` are the suggestions for that request.
pub(crate) fn may_concern_picture(
    messages: &[Value],
    picture: usize,
    active: usize,
    hints: &str,
) -> bool {
    const TURNS: usize = 2;
    let prompt = messages[active]["content"].as_str().unwrap_or_default();
    let named = !Task::asks_for_screenshot(prompt)
        && words(prompt).iter().any(|word| {
            matches!(
                word.as_str(),
                "picture" | "photo" | "image" | "pic" | "screenshot"
            )
        });
    let turns = messages[picture + 1..=active]
        .iter()
        .filter(|message| message["role"] == "user")
        .count();
    named || turns <= TURNS && (hints.is_empty() || hints == GENERAL)
}

/// Lets a general question draw on the picture sent again; other requests keep their hints.
pub(crate) fn earlier_picture_suggestions(hints: String) -> String {
    if hints == GENERAL {
        EARLIER_PICTURE.into()
    } else {
        hints
    }
}

/// Keeps the model from answering about a picture it no longer sees. Beside other requests than
/// general questions the notice draws the answer away from the request.
pub(crate) fn picture_gone(picture: &Value, hints: &str) -> Option<String> {
    let files = picture["attachments"].as_array()?;
    let name = files.iter().find(|file| file["jpeg"].is_string())?["name"].as_str()?;
    (hints == GENERAL).then(|| {
        format!("The picture {name:?} is no longer attached. Never guess what it shows: if the user asks about it, say you can no longer see it and ask for it again.")
    })
}

pub(crate) fn suggestions(prompt: &str, task: Task, tools: &[Value], documents: &[&str]) -> String {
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
    if terminal_request(prompt) && !tools.iter().any(|t| t["function"]["name"] == "bash") {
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
    let unread = has(&["unread", "inbox", "mailbox", "mailboxes"]);
    let mail = has(&["thread", "newsletter", "attachment", "attachments"])
        || (unread && !has(&["delete"]))
        || (has(&["sent"]) && has(&["address"]))
        || (has(&["email", "emails", "mail", "message"])
            && (!matches!(first, Some("launch" | "open")) || has(&["from", "about"]))
            && !has(&["delete"])
            && has(&[
                "find",
                "search",
                "read",
                "my",
                "look",
                "from",
                "says",
                "code",
                "invoice",
                "check",
                "summarize",
                "summarise",
                "reply",
                "about",
            ]));
    let home_folder = home_folder(prompt).filter(|_| {
        has(&["move", "tidy", "list", "folder", "files", "file", "clean"])
            && files_folder(prompt).is_none()
    });
    let weather = has(&["weather", "forecast"]);
    let url = prompt.contains("https://") || prompt.contains("http://");
    let library = ["music", "photos"]
        .into_iter()
        .find(|app| match *app {
            "music" => has(&["music", "song", "songs", "artist", "artists", "playlist"]),
            _ => has(&["photo", "photos", "picture", "pictures"]),
        })
        .filter(|_| has(&["album", "albums", "library", "play", "list", "add", "many"]));
    let save_note =
        has(&["note", "notes"]) && has(&["save", "put", "create", "make", "write", "jot"]);
    let timer = has(&["timer", "countdown"])
        || (has(&["time", "count"]) && literal_timer(prompt).is_some());
    let calculated = timer && has(&["start", "set"]) && has(&["that", "result", "many"]);
    let today = chrono::Local::now().date_naive();
    let date = event_date(prompt, today);
    let dated = date.is_some() && tokens.iter().any(|word| word.parse::<Month>().is_ok());
    let personal_day = dated && has(&["i", "my", "we", "our"]);
    if !status
        && !personal_day
        && !mail
        && !save_note
        && !calculated
        && library.is_none()
        && !weather
        && (self_contained(prompt)
            || (explanation
                && named_read(prompt).is_none()
                && !has(&["my", "our", "today", "tomorrow", "yesterday"])))
    {
        return GENERAL.into();
    }
    let mut hints = Vec::new();
    let mut offer = |name: &'static str, reason: &str| {
        if tools.iter().any(|t| t["function"]["name"] == name) && hints.len() < 6 {
            hints.push(format!("{name} ({reason})"));
        }
    };
    let folder = files_folder(prompt);
    let targets = write_targets(prompt);
    let sources: Vec<_> = paths(prompt)
        .filter(|path| !targets.contains(path))
        .collect();
    let read = !sources.is_empty()
        && (named_read(prompt).is_some() || has(&["read", "compare", "check", "look"]));
    let home_folder = home_folder.filter(|_| {
        tools
            .iter()
            .any(|t| t["function"]["name"] == "files_open_folder")
    });
    let to_home = has(&["move"]) && home_folder_names(prompt).next().is_some();
    if to_home && named_file(prompt) {
        offer("files_move_file", "one call for each file");
    } else if to_home && home_folder.is_none() {
        // The request does not say which file, so nothing is suggested.
    } else if let Some(home) = home_folder {
        offer("files_open_folder", &format!("name={home}"));
        offer("files_current_folder", "its file names");
        if has(&["move", "tidy", "clean"]) {
            offer("files_move_file", "one call for each file");
        }
    } else if task == Task::Rename
        || (has(&["rename"]) || has(&["change"]) && has(&["name"])) && paths(prompt).count() == 2
    {
        let names: Vec<_> = paths(prompt).filter(|path| path.len() <= 160).collect();
        let arguments = match names[..] {
            [path, new_name] => format!("path={path:?}, new_name={new_name:?}"),
            _ => "rename in workspace".to_owned(),
        };
        offer("file_rename", &arguments);
        if has(&["read"])
            && let Some(renamed) = paths(prompt).nth(1).filter(|path| path.len() <= 160)
        {
            offer("file_read", &format!("path={renamed:?}"));
        }
    } else if read {
        for path in sources
            .iter()
            .filter(|path| path.len() <= 160 && !documents.contains(path))
            .take(4)
        {
            offer("file_read", &format!("path={path:?}, read directly"));
        }
    } else if folder.is_none()
        && library.is_none()
        && (task == Task::Files || has(&["workspace"]) && has(&["list", "show", "files"]))
    {
        offer("files_list", "workspace contents");
    }
    if mail {
        let query = mail_sender(prompt).map(|name| format!("query={name:?}, sender only"));
        if unread && !has(&["from", "about"]) {
            offer("mail_list_mailboxes", "unread counts");
        } else {
            let search = query.as_deref().unwrap_or("sender or subject words only");
            offer("mail_search_messages", search);
            offer("mail_search", search);
            offer("mail_read_message", "read the match before answering");
            offer("mail_read", "read the match before answering");
            if has(&["reply"]) {
                offer("mail_prepare_send", "opens a draft, sends nothing");
            }
        }
    }
    if save_note && targets.is_empty() {
        let reason = if has(&["translate", "translation"]) {
            "translate first, save only the translated words without a label or source text"
        } else {
            "a new .txt file with only the requested content, no label"
        };
        offer("file_write", reason);
    }
    match library {
        Some("music") => {
            offer(
                "music_search_tracks",
                "without a query it lists every track",
            );
            if has(&["play"]) {
                offer("music_play_track", "use the returned track_id");
            }
        }
        Some(_) => {
            offer("photos_list_albums", "albums and their photo counts");
            offer("photos_search_photos", "find a photo by name");
            if has(&["add"]) {
                offer("photos_add_to_album", "use the returned ids");
            }
        }
        None => {}
    }
    // The newest recording is what Studio works on when none is named.
    let clip = has(&["recording", "recordings", "video", "videos", "screencast", "clip"]);
    if has(&["record", "screencast"]) && has(&["screen", "desktop", "window", "video", "screencast"])
        || (clip && has(&["start"]))
    {
        offer("recorder_start_recording", "asks what to record");
    }
    if clip && has(&["stop", "finish"]) {
        offer("recorder_stop_recording", "ends the running recording");
    }
    if clip && has(&["undo", "revert"]) {
        offer("recorder_undo_edits", "takes back the last edit");
    }
    if (clip && has(IMPROVEMENTS)) || has(&["subtitles"]) {
        offer("recorder_improve_video", "edits the newest recording");
    }
    if clip && has(&["export", "mp4", "gif", "webm", "save"]) {
        offer("recorder_export_video", "writes the finished file");
    }
    if weather {
        offer("weather_selected_forecast", "live forecast");
    }
    if url {
        offer("web_fetch", "read the page at that address");
    }
    if (dated || has(&["calendar", "event"])) && has(&["add", "create", "schedule", "put"]) {
        let reason = date.map_or_else(|| "a new event".into(), |date| format!("date={date}"));
        offer("calendar_create_event", &reason);
    }
    if (personal_day || has(&["calendar", "scheduled"]))
        && !has(&["launch", "open", "bring", "add", "create", "schedule", "put"])
    {
        let day = asked_day(prompt, today);
        let reason = day.map_or_else(
            || "use local dates for from and to".into(),
            |day| format!("from={day}, to={day}"),
        );
        offer("calendar_list_events", &reason);
        offer("calendar_list", "use today or tomorrow for day");
    }
    if timer {
        let reason = if calculated {
            "use the calculated result as its length".to_owned()
        } else {
            literal_timer(prompt).map_or_else(
                || "give the requested length in hours, minutes and seconds".to_owned(),
                |n| format!("countdown, seconds={n}"),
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
    } else if has(&["launch", "bring", "open"])
        && !url
        && !(mail && matches!(first, Some("open")))
        && (!read || has(&["launch", "app", "application", "program"]))
    {
        offer("open_app", "launch an app");
    }
    if home_folder.is_none() && folder.is_none() && has(&["downloaded", "downloads"]) {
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
        } else if has(&["mode"]) && has(&["dark", "light"]) {
            "dark mode"
        } else if has(&["theme", "mode"]) {
            "theme"
        } else {
            "short preference name"
        };
        let reason = if status {
            format!("query={query}, answer from the returned value")
        } else {
            format!("query={query}")
        };
        offer("search_settings", &reason);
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
    for path in targets.iter().filter(|path| path.len() <= 160).take(2) {
        offer("file_write", &format!("path={path:?}"));
    }
    match task {
        Task::Screen => offer("screenshot", "screen capture"),
        Task::Write if targets.is_empty() && !save_note => offer("file_write", "workspace edit"),
        Task::Device(tool) => offer(tool.name(), "desktop request"),
        _ => {}
    }
    // A plain name means the workspace, but an attached file's text is already here.
    let attached: Vec<_> = paths(prompt).filter(|path| documents.contains(path)).collect();
    let mut hints = hints.join(" then ");
    if !attached.is_empty() {
        if !hints.is_empty() {
            hints.push_str(". ");
        }
        hints.push_str(&format!(
            "The text of {} is attached below, so no tool is needed to read it.",
            attached.join(" and ")
        ));
    }
    if hints.is_empty() {
        hints
    } else {
        format!("Suggested local actions (optional): {hints}")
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
    fn workspace_hint_keeps_paths_out_of_system_text() {
        let tools = [
            json!({"function":{"name":"file_rename"}}),
            json!({"function":{"name":"file_write"}}),
        ];
        let rename = "Suggested local actions (optional): file_rename (path=\"oak.txt\", new_name=\"ash.txt\")";
        for (request, hints, name) in [
            ("rename oak.txt to ash.txt", rename, "file_rename"),
            ("save hello in ash.txt", "", "file_write"),
        ] {
            let (prefix, late) = workspace_hint(request, hints, &tools).unwrap();
            assert!(prefix.contains("ash.txt"));
            assert!(late.contains(name) && !late.contains("ash.txt"));
            assert!(workspace_hint(request, hints, &[]).is_none());
        }
        for request in [
            "how do I rename oak.txt to ash.txt?", "rename oak.txt to ash.txt in Files",
            "don't rename oak.txt to ash.txt", "read oak.txt and save it to ash.txt",
            "open the new oak.txt", "what's in my folder?", "save this",
            "save a copy of the existing ash.txt", "rename oak.txt to ../ash.txt",
        ] {
            assert!(workspace_hint(request, rename, &tools).is_none(), "{request}");
        }
    }

    #[test]
    fn calendar_times_preserve_local_minutes_and_all_day_events() {
        let mut result = json!({"events": [
            {"title":"Practice","start_minute":580,"end_minute":1140},
            {"all_day":true,"start_minute":0,"end_minute":1440},
            {"start_minute":1380,"end_minute":1440}
        ]});
        calendar_times(&mut result);
        assert_eq!(
            result,
            json!({"events": [
                {"title":"Practice","local_start":"09:40","local_end":"19:00"},
                {"all_day":true},
                {"local_start":"23:00","local_end":"24:00"}
            ]})
        );
    }

    #[test]
    fn known_paths_are_direct_reads_in_request_order() {
        let tools = ["file_read", "files_list"].map(|name| json!({"function":{"name":name}}));
        let hints = suggestions("Read one.md and two.md", Task::Files, &tools, &[]);
        assert!(hints.find("one.md").unwrap() < hints.find("two.md").unwrap());
        assert_eq!(hints.matches("file_read").count(), 2);
        assert!(!hints.contains("files_list"));
        assert!(suggestions("List the workspace", Task::Files, &tools, &[]).contains("files_list"));
        let hints = suggestions("What is in one.md?", Task::Files, &tools, &["one.md"]);
        assert!(hints.contains("attached") && !hints.contains("file_read"));
    }

    #[test]
    fn relative_days_cross_months_but_ambiguous_dates_are_left_open() {
        let month_end = NaiveDate::from_ymd_opt(2027, 1, 31).unwrap();
        for text in ["add a walk tomorrow", "lunch next Monday at 2"] {
            assert_eq!(relative_day(text, month_end), month_end.succ_opt());
        }
        for text in ["tomorrow or next Monday", "two days after tomorrow", "add ‘Tomorrow’"] {
            assert_eq!(relative_day(text, month_end), None);
        }
        let monday = month_end.succ_opt().unwrap();
        assert_eq!(relative_day("next Friday", monday), None);
        assert_eq!(relative_day("next Monday", monday), monday.checked_add_days(chrono::Days::new(7)));
    }

    #[test]
    fn hints_use_installed_app_functions_for_threads_and_moves() {
        let tools = [
            "mail_search_messages",
            "mail_read_message",
            "mail_list_mailboxes",
            "files_open_folder",
            "files_current_folder",
            "files_move_file",
            "find_downloads",
            "files_list",
        ]
        .map(|name| json!({"function":{"name":name}}));
        let hints = |prompt: &str| suggestions(prompt, Task::Files, &tools, &[]);
        let thread = hints("Open the booking thread");
        assert!(thread.contains("mail_search_messages") && thread.contains("mail_read_message"));
        assert!(hints("How many unread messages do I have?").contains("mail_list_mailboxes"));
        let one = hints("Move notes.pdf from Downloads to Documents");
        assert!(one.contains("files_move_file") && !one.contains("files_open_folder"));
        let all = hints("Tidy Downloads and move the invoices to Documents");
        assert!(all.contains("name=Downloads") && all.contains("files_move_file"));
        assert!(!all.contains("find_downloads") && !all.contains("files_list"));
        let today = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let date = |prompt: &str| event_date(prompt, today).map(|date| date.to_string());
        assert_eq!(date("Add dinner on Saturday").unwrap(), "2027-01-02");
        assert_eq!(date("The train on 12 March at 09:12").unwrap(), "2027-03-12");
        assert_eq!(date("March the troops home"), None);
        assert_eq!(date("Tomorrow, add dinner on Saturday").unwrap(), "2027-01-02");
        assert_eq!(date("Add lunch the day after tomorrow").unwrap(), "2026-12-30");
        let asked = |prompt: &str| asked_day(prompt, today).map(|date| date.to_string());
        assert_eq!(asked("What is on my calendar tomorrow?").unwrap(), "2026-12-29");
        assert_eq!(asked("What is on my calendar tomorrow and on Friday?"), None);
        assert_eq!(
            write_targets("Read a.txt and b.txt, then write c.txt with both"),
            ["c.txt"]
        );
    }

    #[test]
    fn requests_about_recordings_suggest_the_matching_studio_function() {
        let tools = ["start_recording", "stop_recording", "undo_edits", "improve_video", "export_video"]
            .map(|name| json!({"function":{"name":format!("recorder_{name}")}}));
        for (prompt, wanted) in [
            ("Record my screen", &["start_recording"][..]),
            ("Stop the recording", &["stop_recording"]),
            ("Make my last recording look better", &["improve_video"]),
            ("Add captions to my video and export it", &["improve_video", "export_video"]),
            ("Undo the last edit of my video", &["undo_edits"]),
            ("Record the meeting in my calendar", &[]),
        ] {
            let hints = suggestions(prompt, Task::Files, &tools, &[]);
            let found: Vec<_> = hints
                .split("recorder_")
                .skip(1)
                .filter_map(|hint| hint.split(' ').next())
                .collect();
            assert_eq!(found, wanted, "{prompt}");
        }
    }

    #[test]
    fn compound_hints_keep_the_next_step_available() {
        let tools: Vec<_> = [
            "mail_search",
            "mail_read",
            "file_write",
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
            &[],
        );
        assert!(hints.find("mail_search").unwrap() < hints.find("mail_read").unwrap());
        assert!(hints.find("mail_read").unwrap() < hints.find("file_write").unwrap());
        let hints = suggestions(
            "Read first.txt and second.txt then launch the app",
            Task::Files,
            &tools,
            &[],
        );
        assert!(hints.find("first.txt").unwrap() < hints.find("second.txt").unwrap());
        assert!(hints.find("second.txt").unwrap() < hints.find("open_app").unwrap());
    }

    #[test]
    fn general_questions_suggest_direct_answers() {
        for prompt in [
            "What is 17 plus 26?",
            "Name three seaside towns.",
            "Give two examples of trees.",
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
            "List my calendar events.",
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
    fn picture_questions_point_at_the_recognized_text() {
        let hint = |prompt| {
            let tools =
                ["file_write", "search_settings"].map(|name| json!({"function": {"name": name}}));
            let message = json!({"content": prompt,
                "attachments": [{"jpeg": "", "recognized": "Night light 4000 K"}]});
            picture_suggestions(suggestions(prompt, Task::Text, &tools, &[]), &message)
        };
        assert!(hint("How warm is the night light?").contains("recognized text"));
        assert!(hint("Save this as a note").contains("file_write"));
    }

    #[test]
    fn hints_distinguish_explanations_from_live_readings() {
        let tools = [serde_json::json!({"function":{"name":"device_status"}})];
        for (request, expected) in [
            ("Why does a battery wear out?", "plain text"),
            ("What is my battery level?", "device_status"),
        ] {
            let hint = suggestions(request, Task::Text, &tools, &[]);
            assert!(hint.contains(expected), "{hint}");
        }
        assert!(!suggestions("Check battery", Task::Text, &[], &[]).contains("device_status"));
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
            assert_eq!(literal_timer(request), Some(seconds), "{request}");
        }
        for request in [
            "Start a timer for 0 seconds",
            "Set a timer for 25 hours",
            "Start a timer for 4294967295 hours",
            "Set a timer for 5 minutes, then another for 10 minutes",
            "What's 6 times 7? Start a timer for that many seconds.",
        ] {
            assert_eq!(literal_timer(request), None, "{request}");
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
