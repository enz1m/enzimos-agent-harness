// SPDX-License-Identifier: MIT
//! Argument repair for a call already selected by a built-in model.

use crate::local_desktop;
use serde_json::{Value, json};

fn request(prompt: &str) -> String {
    let text = prompt
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .to_ascii_lowercase();
    let mut text = text.as_str();
    for prefix in ["can you ", "could you ", "would you "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest;
            break;
        }
    }
    text = text.strip_prefix("please ").unwrap_or(text);
    text = text.strip_suffix(" please").unwrap_or(text);
    text.strip_suffix(" for me")
        .unwrap_or(text)
        .trim()
        .to_owned()
}

fn app(prompt: &str) -> Option<Value> {
    if let Some(folder) = local_desktop::files_folder(prompt) {
        return Some(json!({"app":"Files","folder":folder}));
    }
    let text = request(prompt);
    let name = ["open up ", "open ", "launch ", "bring up ", "start "]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))?;
    let name = name.strip_prefix("the ").unwrap_or(name);
    let name = name.strip_suffix(" app").unwrap_or(name);
    // Don't infer names from documents, app descriptions or multi-app requests.
    let app = [
        "Browser",
        "Calculator",
        "Calendar",
        "Files",
        "Mail",
        "Messages",
        "Music",
        "Photos",
        "Reader",
        "Settings",
        "Store",
        "Task Manager",
        "Terminal",
        "Text",
        "Video",
    ]
    .into_iter()
    .find(|app| app.eq_ignore_ascii_case(name))?;
    Some(json!({"app":app}))
}

fn setting_request(prompt: &str) -> Option<(&'static [&'static str], Value)> {
    let text = request(prompt);
    let words: Vec<_> = text.split_whitespace().collect();
    let target = match words.as_slice() {
        ["switch" | "change" | "go", "to", rest @ ..]
        | ["go" | "switch", "back", "to", rest @ ..]
        | ["i", "want", rest @ ..]
        | ["use" | "enable", rest @ ..] => rest,
        _ => &[],
    };
    let target = target.strip_prefix(&["the"]).unwrap_or(target);
    let target = target.strip_suffix(&["back"]).unwrap_or(target);
    let theme = match target {
        [value @ ("dark" | "light"), "mode" | "theme"] => Some(*value),
        _ => match text.as_str() {
            "turn on dark mode" | "turn dark mode on" => Some("dark"),
            "turn off dark mode" | "turn dark mode off" => Some("light"),
            _ => None,
        },
    };
    if let Some(theme) = theme {
        return Some((&["appearance/theme"], json!(theme)));
    }
    for (noun, ids) in [
        (
            "night light",
            &["display/night_light", "controls/night_light"][..],
        ),
        ("do not disturb", &["notifications/dnd"][..]),
    ] {
        for (verb, state) in [("enable", true), ("disable", false)] {
            let switch = if state { "on" } else { "off" };
            if text == format!("{verb} {noun}")
                || ["turn", "switch"].iter().any(|v| {
                    text == format!("{v} {noun} {switch}") || text == format!("{v} {switch} {noun}")
                })
            {
                return Some((ids, json!(state)));
            }
        }
    }
    if matches!(
        words.as_slice(),
        [
            "silence" | "mute",
            "notifications",
            "with" | "using",
            "do",
            "not",
            "disturb"
        ]
    ) {
        return Some((&["notifications/dnd"], json!(true)));
    }
    // A single absolute target. Relative changes, comparisons and ranges are ambiguous.
    let text = text.replace('%', " percent");
    let words: Vec<_> = text.split_whitespace().collect();
    let rest = match words.as_slice() {
        [
            "set" | "turn" | "make" | "put" | "change" | "adjust" | "lower" | "raise" | "dim"
            | "bump",
            rest @ ..,
        ]
        | ["i", "want", rest @ ..] => rest,
        _ => return None,
    };
    let rest = match rest {
        ["the" | "my", rest @ ..] => rest,
        _ => rest,
    };
    let (keys, number): (&'static [&'static str], &str) = match rest {
        ["screen", "to", n, "percent", "brightness"] => (&["controls/brightness"], n),
        ["text", "size", n]
        | ["text", "size", "to", n]
        | ["text", "size", "up" | "down", "to", n] => (&["sizing/text_size"], n),
        _ => {
            let (keys, rest): (&'static [&'static str], _) = match rest {
                ["screen", "brightness", rest @ ..] | ["brightness", rest @ ..] => {
                    (&["controls/brightness"], rest)
                }
                ["speaker", "volume", rest @ ..] | ["volume", rest @ ..] => {
                    (&["controls/volume", "sound/output_volume"], rest)
                }
                _ => return None,
            };
            let n = match rest {
                [n, "percent"]
                | ["at" | "to", n, "percent"]
                | ["up" | "down" | "set", "to", n, "percent"] => *n,
                _ => return None,
            };
            (keys, n)
        }
    };
    if !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((keys, json!(number.parse::<u64>().ok()?)))
}

/// Only trust a unique editable catalog match with a permitted value.
pub(crate) fn setting_call(prompt: &str, result: &Value) -> Option<Value> {
    if !result["next_offset"].is_null() {
        return None;
    }
    let (keys, value) = setting_request(prompt)?;
    let mut matching = result["settings"].as_array()?.iter().filter(|row| {
        row["editable"] == true && row["id"].as_str().is_some_and(|id| keys.contains(&id))
    });
    let item = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let allowed = &item["allowed"];
    let valid = if let Some(values) = allowed.as_array() {
        values.contains(&value)
    } else {
        (allowed["min"].as_i64()?..=allowed["max"].as_i64()?).contains(&value.as_i64()?)
    };
    valid.then(|| json!({"id":item["id"],"value":value}))
}

// The sender belongs to the lookup. Words about what to extract belong to
// the read step. Preserve pagination and independently chosen search terms.
pub(crate) fn sender_query(prompt: &str, supplied: &Value) -> Option<Value> {
    let sender = local_desktop::mail_sender(prompt)?;
    let mut terms = supplied["query"].as_str()?.split_whitespace();
    let first = terms.next()?;
    if supplied.as_object()?.len() != 1
        || !first.eq_ignore_ascii_case(&sender)
        || terms.next().is_none()
    {
        return None;
    }
    Some(json!({"query":first}))
}

// The model fills in every field of a function. For a video that means made-up
// titles, lengths and cuts, so only what the person said stays.
pub(crate) fn recording(name: &str, prompt: &str, supplied: &Value) -> Option<Value> {
    if !name.starts_with("recorder_") {
        return None;
    }
    let words = local_desktop::words(prompt);
    let has = |choices: &[&str]| words.iter().any(|word| choices.contains(&word.as_str()));
    let number = |word: &str| match word {
        "a" | "an" | "one" => Some(1.),
        _ => word.parse::<f64>().ok(),
    };
    let lengths: Vec<_> = words
        .windows(2)
        .filter_map(|pair| {
            let unit = u32::try_from(local_desktop::duration_unit(&pair[1])?).ok()?;
            Some(number(&pair[0])? * f64::from(unit))
        })
        .collect();
    let said = |value: &Value| {
        value.as_f64().is_some_and(|value| {
            lengths.contains(&value) || words.iter().any(|word| word.parse() == Ok(value))
        })
    };
    let lower = prompt.to_lowercase();
    let part = has(&["cut", "remove", "delete", "skip"])
        && has(&["first", "from", "between", "start", "beginning"]);
    let mut arguments = supplied.as_object()?.clone();
    arguments.retain(|field, value| match field.as_str() {
        "title" | "end_title" => value.as_str().is_some_and(|title| {
            !title.trim().is_empty() && lower.contains(&title.trim().to_lowercase())
        }),
        "recording" => !matches!(
            value.as_str().map(str::to_lowercase).as_deref(),
            None | Some("" | "true" | "false" | "none" | "null")
        ),
        "seconds" | "only_for_seconds" | "size" | "rate" => said(value),
        "cut_from" => part && (said(value) || *value == json!(0)),
        "cut_to" => part && said(value),
        "shape" => has(&[
            "tall", "vertical", "portrait", "phone", "phones", "square", "wide", "landscape",
        ]),
        _ => true,
    });
    // With nothing named, Studio does what suits most recordings.
    if let Some(Value::Array(make)) = arguments.get_mut("make") {
        make.retain(|step| {
            has(match step.as_str().unwrap_or_default() {
                "shorter" if lengths.is_empty() => &["shorter", "shorten", "tighten"],
                "zoom_on_clicks" => &["zoom", "zooms"],
                "captions" => &["captions", "caption", "subtitles"],
                "trim_ends" => &["trim", "ends"],
                "remove_pauses" => &["pauses", "silence", "silences"],
                "remove_ums" => &["ums", "filler", "fillers"],
                "even_sound" | "clean_voice" => &["sound", "voice", "noise", "audio", "volume"],
                "music" => &["music"],
                "part_titles" => &["titles", "chapters", "parts"],
                _ => &[],
            })
        });
        if make.is_empty() {
            arguments.remove("make");
        }
    }
    if !has(&["end", "ending", "after"])
        && let Some(title) = arguments.remove("end_title")
    {
        arguments.entry("title").or_insert(title);
    }
    if name == "recorder_export_video"
        && let Some(size) = words.iter().find_map(|word| match word.as_str() {
            "4k" => Some(2160),
            _ => word.strip_suffix('p')?.parse::<u32>().ok(),
        })
    {
        arguments.insert("size".into(), json!(size));
    }
    if !arguments.contains_key("cut_to") {
        arguments.remove("cut_from");
        if name == "recorder_improve_video"
            && let [length] = lengths[..]
            && has(&["shorten", "shorter", "long", "cut", "trim"])
        {
            arguments.insert("seconds".into(), json!(length));
        }
    }
    Some(Value::Object(arguments))
}

pub(crate) fn arguments(name: &str, prompt: &str, setting: Option<&Value>) -> Option<Value> {
    match name {
        "start_timer" | "desktop_timer" => local_desktop::timer_arguments(prompt),
        "set_setting" => setting.cloned(),
        "open_app" | "desktop_open" => app(prompt),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_gets_only_what_the_person_said() {
        let filled = json!({"cut_from": 0, "cut_to": 30, "end_title": "Shortened", "make": ["shorter"],
            "recording": "true", "seconds": 5, "shape": "wide", "title": "Soup"});
        for (prompt, wanted) in [
            ("Make my video better", json!({})),
            ("Make my video shorter", json!({"make": ["shorter"]})),
            (
                "Shorten my last video to 30 seconds",
                json!({"seconds": 30.0}),
            ),
            (
                "Cut out the first 30 seconds of my video",
                json!({"cut_from": 0, "cut_to": 30}),
            ),
            (
                "Add the title Soup and make it tall",
                json!({"shape": "wide", "title": "Soup"}),
            ),
        ] {
            let kept = recording("recorder_improve_video", prompt, &filled);
            assert_eq!(kept, Some(wanted), "{prompt}");
        }
        assert_eq!(
            recording("recorder_export_video", "Save it in 720p", &json!({"size": 480})),
            Some(json!({"size": 720}))
        );
        assert_eq!(recording("mail_search", "Find it", &filled), None);
    }

    #[test]
    fn separate_sender_from_the_following_read_instruction() {
        let prompt = "Search for the message from Mira then extract the reference.";
        assert_eq!(
            sender_query(prompt, &json!({"query":"Mira reference"})),
            Some(json!({"query":"Mira"}))
        );
        for query in [
            json!({"query":"reference"}),
            json!({"query":"Mira reference","offset":3}),
        ] {
            assert!(sender_query(prompt, &query).is_none());
        }
        for prompt in [
            "Find mail from Robin West and read it",
            "Show the email from Kim about the budget",
            "Mail from Bert or Tess and read it",
        ] {
            assert!(local_desktop::mail_sender(prompt).is_none());
        }
    }

    #[test]
    fn folder_repair_is_limited_to_an_explicit_files_launch() {
        assert_eq!(
            app("Open Files in Pictures"),
            Some(json!({"app":"Files","folder":"Pictures"}))
        );
        assert!(app("Open Files in Pictures and Music").is_none());
        assert!(app("Open photos from my folder").is_none());
    }

    #[test]
    fn only_a_single_direct_app_name_can_repair_a_launch() {
        assert_eq!(
            app("Could you open the Music app?"),
            Some(json!({"app":"Music"}))
        );
        for prompt in [
            "Open Mail then Files",
            "Read the name and launch it",
            "Open song.txt",
            "What does 'open Music' mean?",
            "Do not launch Calendar",
        ] {
            assert!(app(prompt).is_none());
        }
        assert_eq!(arguments("files_list", "Open Music", None), None);
    }

    #[test]
    fn timer_repair_requires_one_absolute_duration() {
        for (request, seconds) in [
            ("Give me a 17-minute timer", 1020),
            ("Count down 2 hours and 2 minutes.", 7320),
            ("Time 1:15:30", 4530),
            ("Start a timer, 1 minute 23 seconds!", 83),
            ("Remind me in 8 minutes with a timer", 480),
        ] {
            assert_eq!(
                arguments("start_timer", request, None),
                Some(json!({"seconds":seconds})),
                "{request}"
            );
        }
        for request in [
            "Start a timer",
            "Start a timer for half of 6 minutes",
            "Set a timer for -5 minutes",
            "Start a timer for 10 minutes or 20 minutes",
            "Do not set a 2 minute timer",
            "Start a timer for 4.5 hours",
            "Set a timer for 1:72:00",
            "Explain 'start a 4 minute timer'",
            "Set a timer for 2 minutes less",
        ] {
            assert_eq!(arguments("start_timer", request, None), None, "{request}");
        }
    }

    #[test]
    fn exact_setting_hint_requires_one_editable_match_in_range() {
        let volume = json!({"id":"controls/volume","editable":true,"allowed":{"min":0,"max":100}});
        let other =
            json!({"id":"sound/alert_volume","editable":true,"allowed":{"min":0,"max":100}});
        let result = json!({"settings":[other,volume]});
        let request = "Turn volume down to 33%.";
        let target = setting_call(request, &result);
        assert_eq!(target, Some(json!({"id":"controls/volume","value":33})));
        assert_eq!(arguments("set_setting", request, target.as_ref()), target);
        assert_eq!(arguments("search_settings", request, target.as_ref()), None);
        for prompt in [
            "Turn volume down by 33%",
            "Is volume set to 33%?",
            "Set volume to 110%",
            "Set brightness to 33%",
            "Set volume to 33% and brightness to 20%",
        ] {
            assert!(setting_call(prompt, &result).is_none(), "{prompt}");
        }
        for response in [
            json!({"settings":[volume,volume]}),
            json!({"settings":[volume],"next_offset":1}),
            json!({"settings":[{"id":"controls/volume","editable":false,"allowed":[33]}]}),
        ] {
            assert_eq!(setting_call(request, &response), None);
        }
    }

    #[test]
    fn settings_preserve_choice_types() {
        for (prompt, id, value, allowed) in [
            (
                "Turn on night light",
                "display/night_light",
                json!(true),
                json!([true, false]),
            ),
            (
                "Switch to the dark theme",
                "appearance/theme",
                json!("dark"),
                json!(["dark", "light"]),
            ),
            (
                "Put brightness at 27 percent",
                "controls/brightness",
                json!(27),
                json!({"min":5,"max":100}),
            ),
        ] {
            let item = json!({"id":id,"allowed":allowed,"editable":true});
            assert_eq!(
                setting_call(prompt, &json!({"settings":[item]})),
                Some(json!({"id":id,"value":value}))
            );
        }
    }
}
