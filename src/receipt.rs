//! Short, factual receipts for actions a local model ran: what was changed, on which
//! object, and whether trying again makes sense. Built only from the call and its result.
use serde_json::{Map, Value, json};

pub(crate) const NEW_MESSAGE: &str = "Not done: the user wrote a new message after this action was chosen. Follow that message, and send the call again only if it is still wanted.";
/// The app or the connection stopped answering, so the action may have happened.
pub(crate) const UNKNOWN: &str = "It is not known whether this happened.";
pub(crate) const CHECK_FIRST: &str = "It is not known whether the earlier try of this action happened, so it was not run again. Read the current state first, then decide.";

/// Failures that leave open whether a changing call took effect.
pub(crate) fn outcome_unknown(error: &str) -> bool {
    error == crate::mcp::APP_TIMEOUT
        || error == crate::mcp::APP_GONE
        || error == crate::mcp::CENTER_UNAVAILABLE
        || matches!(
            error,
            "MCP transport unavailable"
                | "MCP response unavailable or exceeds limit"
                | "invalid MCP frame"
                | "invalid MCP result"
                | "MCP notification budget exceeded"
        )
}

pub(crate) const REFUSED: &str =
    "The tool answered that this did not happen. Its result may say why.";

/// A tool can answer and still say that nothing happened.
pub(crate) fn refused(result: &Value) -> bool {
    *result == false
        || ["ok", "success", "started"]
            .iter()
            .any(|key| result[key] == false)
        || !result["error"].is_null()
}

/// The answer cut to `room`, which keeps whether the call worked and what to do next.
pub(crate) fn shortened(content: &str, room: usize) -> String {
    let answer: Value = serde_json::from_str(content).unwrap_or_default();
    let mut short = json!({
        "ok": answer["ok"].as_bool().unwrap_or(true),
        "truncated": true,
        "original_bytes": content.len(),
    });
    for key in ["error", "retry", "done", "already_done", "note", "hint"] {
        match &answer[key] {
            Value::Null => {}
            Value::String(text) => short[key] = json!(crate::runtime::clip(text, 400)),
            value => short[key] = value.clone(),
        }
    }
    let rest = answer
        .get("result")
        .or_else(|| answer.get("earlier_result"))
        .map_or_else(|| content.to_owned(), Value::to_string);
    // JSON escaping can double the partial text size.
    let left = room.saturating_sub(short.to_string().len()) / 2;
    short["partial"] = json!(crate::runtime::clip(&rest, left));
    short.to_string()
}

/// Whether trying again can help after a refused or failed call.
pub(crate) fn retry(error: &str, unknown: bool) -> &'static str {
    if unknown {
        "only after checking the current state"
    } else if error == crate::runtime::ACTION_DECLINED {
        "no, the user declined"
    } else if outcome_unknown(error) || error == crate::mcp::APP_CLOSED {
        "once"
    } else {
        "only with different arguments"
    }
}

pub(crate) fn length(seconds: u64) -> String {
    let parts = [
        (seconds / 3600, "h"),
        (seconds / 60 % 60, "min"),
        (seconds % 60, "s"),
    ];
    let shown: Vec<_> = parts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n} {unit}"))
        .collect();
    shown.join(" ")
}

/// One sentence about a finished action, or `None` for reads and unknown tools.
pub(crate) fn done(name: &str, arguments: &Map<String, Value>, result: &Value) -> Option<String> {
    let text = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let answer = |key: &str| result[key].as_str().unwrap_or_default();
    Some(match name {
        "set_setting" => {
            let label = result["label"].as_str().unwrap_or(text("id"));
            match &result["value"] {
                Value::Bool(on) => format!("{label} is now {}.", if *on { "on" } else { "off" }),
                Value::String(value) => format!("{label} is now {value}."),
                Value::Null => return None,
                value => format!("{label} is now {value}."),
            }
        }
        "start_timer" | "desktop_timer" | "clock_start_timer" => {
            let seconds = arguments.get("seconds")?.as_u64()?;
            format!("One timer for {} is running.", length(seconds))
        }
        "calendar_create_event" => {
            let mut said = format!(
                "Added \"{}\" to the calendar on {}",
                text("title"),
                text("date")
            );
            if !text("start").is_empty() {
                said.push_str(&format!(" at {}", text("start")));
            }
            if !text("end").is_empty() {
                said.push_str(&format!(" until {}", text("end")));
            }
            said + "."
        }
        "calendar_update_event" => {
            let clock = |key: &str| {
                let minute = result[key].as_u64().unwrap_or_default();
                format!("{:02}:{:02}", minute / 60, minute % 60)
            };
            format!(
                "The event \"{}\" is now on {} from {} to {}.",
                answer("title"),
                answer("date"),
                clock("start_minute"),
                clock("end_minute")
            )
        }
        "calendar_delete_event" if result["which"] == "all repeats" => {
            format!("Deleted all repeats of the event \"{}\".", answer("title"))
        }
        "calendar_delete_event" => format!(
            "Deleted the event \"{}\" of {}.",
            answer("title"),
            answer("date")
        ),
        "photos_add_to_album" => {
            format!("Added the photo to the album \"{}\".", answer("album_name"))
        }
        "file_write" => match result["backup"].as_str() {
            Some(kept) => format!(
                "Replaced the text of {} in the workspace. The old version is kept as {kept}.",
                text("path")
            ),
            None => format!("Created {} in the workspace.", text("path")),
        },
        "scratch_write" => format!(
            "Saved {} as a private draft. The user does not see it in the workspace.",
            text("path")
        ),
        "file_rename" => format!(
            "Renamed {} to {} in the workspace.",
            answer("renamed_from"),
            answer("path")
        ),
        "files_rename_entry" => format!(
            "Renamed {} to {} in {}.",
            text("name"),
            text("new_name"),
            answer("folder")
        ),
        "files_move_file" => format!(
            "Moved {} from {} to {}.",
            text("name"),
            text("from"),
            text("to")
        ),
        "files_trash_entry" => format!("Moved {} to the Trash.", text("name")),
        "files_open_folder" => format!(
            "The Files window now shows {}. No file changed.",
            answer("folder")
        ),
        "files_open_file" => format!("Opened {} for the user. No file changed.", text("name")),
        "mail_prepare_send" => {
            let to = arguments.get("to").and_then(Value::as_array).map(|to| {
                to.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })?;
            format!(
                "Mail shows a draft to {to} with the subject \"{}\". It is not sent. The user reviews and sends it.",
                text("subject")
            )
        }
        "mail_move_message" => "Moved this one message.".into(),
        "mail_delete_message" => "Moved this one message to Trash.".into(),
        "text_new_document" => {
            "Opened a new empty document on the user's screen. Nothing is saved.".into()
        }
        "text_append_text" | "text_insert_text" => {
            "Put the text into the open document on the user's screen. It is not saved to a file."
                .into()
        }
        _ => return None,
    })
}

/// The answer for a changing call that already succeeded and was not run again.
pub(crate) fn already_done(earlier: &str, note: &str) -> Value {
    let mut told = serde_json::from_str::<Value>(earlier)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"ok": true, "result": earlier}));
    told["already_done"] = json!(true);
    told["note"] = json!(note);
    told
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_name_the_object_and_never_claim_more_than_happened() {
        let said = |name: &str, arguments: Value, result: Value| {
            done(name, arguments.as_object().unwrap(), &result).unwrap_or_default()
        };
        assert_eq!(
            said(
                "set_setting",
                json!({"id": "display/night_light", "value": true}),
                json!({"label": "Night Light", "value": true})
            ),
            "Night Light is now on."
        );
        assert_eq!(
            said(
                "start_timer",
                json!({"seconds": 5400}),
                json!({"started": true})
            ),
            "One timer for 1 h 30 min is running."
        );
        let draft = said(
            "mail_prepare_send",
            json!({"to": ["a@example.invalid"], "subject": "Keys", "body": "Hi"}),
            json!({}),
        );
        assert!(draft.contains("a@example.invalid") && draft.contains("not sent"));
        assert!(
            said(
                "file_write",
                json!({"path": "a.txt"}),
                json!({"backup": null})
            )
            .starts_with("Created")
        );
        assert!(
            said(
                "file_write",
                json!({"path": "a.txt"}),
                json!({"backup": "b"})
            )
            .starts_with("Replaced")
        );
        assert_eq!(said("calendar_list_events", json!({}), json!({})), "");
        assert!(refused(&json!({"started": false})) && !refused(&json!({"started": true})));
        let long =
            json!({"ok": false, "error": "No.", "retry": "once", "result": "x".repeat(9000)});
        let short: Value = serde_json::from_str(&shortened(&long.to_string(), 900)).unwrap();
        assert_eq!(
            (&short["ok"], &short["retry"]),
            (&json!(false), &json!("once"))
        );
        assert!(short.to_string().len() <= 900);
        assert_eq!(
            retry("MCP transport unavailable", true),
            "only after checking the current state"
        );
        assert_eq!(
            retry(crate::runtime::ACTION_DECLINED, false),
            "no, the user declined"
        );
    }
}
