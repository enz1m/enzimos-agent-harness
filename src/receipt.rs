//! Short, factual receipts for actions a local model ran: what was changed, on which
//! object, and whether trying again makes sense. Built only from the call and its result.
use serde_json::{Map, Value, json};

/// The app or the connection stopped answering, so the action may have happened.
pub(crate) const UNKNOWN: &str = "It is not known whether this happened.";
pub(crate) const CHECK_FIRST: &str = "It is not known whether the earlier try of this action happened, so it was not run again. Read the current state first, then decide.";

/// Failures that leave open whether a changing call took effect.
pub(crate) fn outcome_unknown(error: &str) -> bool {
    error == crate::mcp::APP_TIMEOUT
        || error == crate::mcp::CENTER_UNAVAILABLE
        || matches!(
            error,
            "MCP transport unavailable"
                | "MCP response unavailable or exceeds limit"
                | "invalid MCP frame"
                | "MCP notification budget exceeded"
        )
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

fn length(seconds: u64) -> String {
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
        "calendar_update_event" => "Changed this one calendar event.".into(),
        "calendar_delete_event" => "Deleted this one calendar event.".into(),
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
pub(crate) fn already_done(earlier: &str) -> Value {
    let mut told = serde_json::from_str::<Value>(earlier)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"ok": true, "result": earlier}));
    told["already_done"] = json!(true);
    told["note"] = json!(
        "This exact action already succeeded, so it was not run a second time. Nothing changed since. Tell the user it is done, or continue with what is left."
    );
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
