// SPDX-License-Identifier: MIT
//! Evidence for one on-device request. Never initiates a tool call.

use serde_json::{Map, Value};
use std::collections::HashSet;

#[derive(Clone, Default)]
pub(crate) struct Evidence {
    used_tools: bool,
    delivery_attempt: bool,
    workspace_seen: bool,
    review: Option<(String, String)>,
    searches: HashSet<(String, u64)>,
    settings: HashSet<String>,
    completed: HashSet<&'static str>,
}

impl Evidence {
    pub(crate) fn repeated_search(&mut self, args: &Map<String, Value>) -> bool {
        let Some(query) = args.get("query").and_then(Value::as_str) else {
            return false;
        };
        let lower = query.to_lowercase();
        let key = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !matches!(*s, "" | "setting" | "settings" | "percent" | "percentage"))
            .collect::<Vec<_>>()
            .join(" ");
        let offset = args
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        !key.is_empty() && !self.searches.insert((key, offset))
    }

    pub(crate) fn attempt(&mut self, name: &str) {
        self.used_tools = true;
        self.workspace_seen |= matches!(
            name,
            "files_list" | "file_read" | "file_write" | "file_rename" | "files_rename_entry"
        );
        self.delivery_attempt |= name == "mail_prepare_send";
    }

    pub(crate) fn record(&mut self, name: &str, args: &Map<String, Value>, result: &Value) {
        self.attempt(name);
        if result.is_null()
            || result == false
            || result["ok"] == false
            || result["success"] == false
            || !result["error"].is_null()
        {
            return;
        }
        let action = match name {
            "file_rename" if result["renamed_from"].is_string() && result["path"].is_string() => {
                "rename a file"
            }
            "files_rename_entry" if result["renamed"] == true || result["new_name"].is_string() => {
                "rename a file"
            }
            "mail_prepare_send" | "mail_review_status" => {
                let Some(id) = result["review_id"].as_str() else {
                    return;
                };
                let account = result["account"]
                    .as_str()
                    .or_else(|| args.get("account").and_then(Value::as_str));
                let Some(account) = account else { return };
                let key = (account.to_owned(), id.to_owned());
                if name == "mail_prepare_send" {
                    self.completed.remove("send a message");
                    self.review = Some(key);
                } else if self.review.as_ref() != Some(&key) {
                    return;
                }
                match result["state"].as_str() {
                    Some("committed") => "send a message",
                    Some("awaiting_user") => "prepare a draft",
                    _ => {
                        self.completed.remove("prepare a draft");
                        return;
                    }
                }
            }
            "start_timer" | "desktop_timer" | "clock_start_timer" if result["started"] != false => {
                "start a timer"
            }
            "set_setting" | "desktop_setting" => {
                self.searches.clear();
                if let Some(id) = args
                    .get("id")
                    .or_else(|| args.get("setting"))
                    .and_then(Value::as_str)
                {
                    self.settings
                        .insert(id.rsplit('/').next().unwrap_or(id).to_owned());
                }
                "change a setting"
            }
            "open_app" | "desktop_open" if result["opened"] != false => "open an app",
            "files_open_folder"
            | "files_open_file"
            | "photos_open_photo"
            | "calendar_go_to_date"
            | "text_switch_document" => "open an app",
            "file_write" | "scratch_write" | "text_new_document" | "text_insert_text"
            | "text_append_text" => {
                self.completed.insert("save a note");
                "write a file"
            }
            "recorder_export_video" if result["state"] == "done" => "write a file",
            _ => return,
        };
        self.completed.insert(action);
    }

    pub(crate) fn correction(&self, action: &str) -> String {
        if action == "send a message" && self.completed.contains("prepare a draft") {
            return "Only a draft exists. Delivery is not confirmed. Tell the user it awaits review. Do not prepare it again.".into();
        }
        format!(
            "You did not {action}. No successful result confirms it. Answer the user honestly. Do not repeat a failed or declined call."
        )
    }

    pub(crate) fn unconfirmed(&self, reply: &str) -> Option<&'static str> {
        // Ignore quoted instructions, denials, questions and suggestions.
        let lower = reply
            .to_lowercase()
            .replace('’', "'")
            .replace("i've ", "i ")
            .replace("i have ", "i ");
        // Keep extensions and addresses in the same clause as their action.
        let lower = lower.replace(". ", "\n");
        for clause in lower.split(['!', '\n', ';']) {
            let text = clause.trim_matches([' ', '*', '…', '.']);
            let normalized = text.replace("do not disturb", "dnd");
            let mut words = normalized.split_whitespace();
            if text.contains('?')
                || text.starts_with(['"', '“', '>', '`'])
                || words.any(|w| {
                    matches!(
                        w,
                        "not"
                            | "unable"
                            | "failed"
                            | "cannot"
                            | "if"
                            | "would"
                            | "should"
                            | "never"
                    ) || w.ends_with("n't")
                })
                || text.contains("you can")
                || text.starts_with("to ")
            {
                continue;
            }
            let has = |phrases: &[&str]| phrases.iter().any(|s| text.contains(s));
            // A following sentence can refer back to the file, even when the
            // preceding sentence has already streamed to the user.
            let action = if self.workspace_seen
                && text.starts_with("i updated ")
                && has(&["contents", "the file", "the note", ".txt"])
            {
                "write a file"
            } else if self.workspace_seen
                && (text.starts_with("i renamed ")
                    || (has(&["was ", "been "]) && text.split_whitespace().any(|w| w == "renamed")))
            {
                "rename a file"
            } else if (self.used_tools && text.starts_with("i sent "))
                || (self.delivery_attempt
                    && !text.starts_with("no ")
                    && text
                        .split_whitespace()
                        .any(|w| w.trim_matches(['*', ',', ':']) == "sent"))
            {
                "send a message"
            } else if has(&["timer", "countdown"])
                && has(&[
                    "created",
                    "started",
                    "starting ",
                    "is running",
                    "is now running",
                    "has been set",
                    "timer set",
                    "i set",
                    "counting down",
                ])
            {
                "start a timer"
            } else if has(&[
                "theme",
                "dark mode",
                "brightness",
                "volume",
                "setting",
                "night light",
                "text size",
                "disturb",
                "notifications",
            ]) && (has(&[
                "i changed",
                "i turned ",
                "i switched",
                "i enabled",
                "i disabled",
                "i set",
                "i adjusted",
                "i updated",
                "i lowered",
                "i raised",
                "i dimmed",
                "has been set",
                "has been changed",
                "has been turned",
                "has been switched",
                "has been enabled",
                "has been disabled",
                "is now set",
            ])) {
                for (title, key) in [
                    ("theme", "theme"),
                    ("dark mode", "theme"),
                    ("volume", "volume"),
                    ("brightness", "brightness"),
                    ("night light", "night_light"),
                    ("text size", "text_size"),
                    ("do not disturb", "dnd"),
                ] {
                    if text.contains(title)
                        && !self.settings.contains(key)
                        && !(key == "theme" && self.settings.contains("dark_mode"))
                    {
                        return Some("change the requested setting");
                    }
                }
                "change a setting"
            } else if has(&[
                "i opened ",
                "i launched ",
                " is now open",
                "has been opened",
            ]) {
                "open an app"
            } else if has(&["saved", "created", "i wrote", "i written"])
                && (has(&["note", "file"]) || (self.used_tools && text.contains(".txt")))
            {
                if text.contains("note") {
                    "save a note"
                } else {
                    "write a file"
                }
            } else {
                continue;
            };
            if !self.completed.contains(action) {
                return Some(action);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn completion_requires_this_turn_and_the_matching_review() {
        let mut state = Evidence::default();
        state.record("mail_read_message", &Map::new(), &json!({"ok":true}));
        let rename = "The file **draft.txt** has already been renamed to **outline.txt**.";
        assert_eq!(
            state.unconfirmed("The invitation was sent yesterday."),
            None
        );
        state.record("files_list", &Map::new(), &json!([]));
        assert_eq!(
            state.unconfirmed("I've updated its contents."),
            Some("write a file")
        );
        assert_eq!(state.unconfirmed("I updated my answer."), None);
        assert_eq!(
            state.unconfirmed("It was already renamed to outline.txt."),
            Some("rename a file")
        );
        state.record("files_rename_entry", &Map::new(), &json!({"ok":false}));
        assert_eq!(state.unconfirmed(rename), Some("rename a file"));
        assert!(state.unconfirmed("I’ve created **bulbs.txt**.").is_some());
        assert_eq!(state.unconfirmed("I haven't renamed draft.txt."), None);
        state.record(
            "file_rename",
            &Map::new(),
            &json!({"renamed_from":"draft.txt","path":"outline.txt"}),
        );
        assert_eq!(state.unconfirmed(rename), None);
        let sent = "Your notes have been sent to the club.";
        state.record(
            "mail_prepare_send",
            &Map::new(),
            &json!({"account":"a","review_id":"1","state":"awaiting_user"}),
        );
        assert!(
            state
                .correction(state.unconfirmed(sent).unwrap())
                .contains("Only a draft")
        );
        assert_eq!(
            state.unconfirmed("Your notes have been prepared and sent to the club."),
            Some("send a message")
        );
        assert_eq!(state.unconfirmed("No email has been sent."), None);
        for (id, status, confirmed) in [
            ("2", "committed", false),
            ("1", "sending", false),
            ("1", "committed", true),
        ] {
            state.record(
                "mail_review_status",
                &Map::new(),
                &json!({"account":"a","review_id":id,"state":status}),
            );
            assert_eq!(state.unconfirmed(sent).is_none(), confirmed);
        }
    }

    #[test]
    fn search_guard_spans_intervening_queries_but_respects_pages_and_changes() {
        let mut state = Evidence::default();
        for (query, offset, duplicate) in [
            ("Volume", 0, false),
            ("volume percent", 0, true),
            ("brightness", 0, false),
            (" volume! ", 0, true),
            ("volume", 10, false),
            ("microphone volume", 0, false),
        ] {
            let args = json!({"query":query,"offset":offset});
            assert_eq!(state.repeated_search(args.as_object().unwrap()), duplicate);
        }
        state.record("set_setting", &Map::new(), &json!({"value":15}));
        assert!(!state.repeated_search(json!({"query":"volume"}).as_object().unwrap()));
    }

    #[test]
    fn claims_require_success_in_the_matching_action() {
        let mut state = Evidence::default();
        for text in [
            "I didn't start the timer.",
            "Is the timer started?",
            "Dark mode is enabled.",
            "The volume is set to 45%.",
            "You can change the theme.",
        ] {
            assert_eq!(state.unconfirmed(text), None, "{text}");
        }
        state.record("search_settings", &Map::new(), &json!({"settings":[]}));
        state.record("start_timer", &Map::new(), &json!({"started":false}));
        for text in [
            "Timer started.",
            "Starting a 42-second timer…",
            "I’ve turned off the light theme for you.",
            "I changed the theme.",
        ] {
            assert!(state.unconfirmed(text).is_some(), "{text}");
        }
        state.record("start_timer", &Map::new(), &json!({"started":true}));
        state.record(
            "set_setting",
            json!({"id":"appearance/theme"}).as_object().unwrap(),
            &json!({"value":"dark"}),
        );
        assert_eq!(
            state.unconfirmed("Timer started. I changed the theme."),
            None
        );
        assert!(state.unconfirmed("I changed the volume.").is_some());
        assert!(state.unconfirmed("I saved the note.").is_some());
        state.record("file_write", &Map::new(), &json!({"bytes":3}));
        assert_eq!(state.unconfirmed("I saved the note."), None);
        let exported = |state: &str| json!({"state":state});
        let mut state = Evidence::default();
        state.record("recorder_export_video", &Map::new(), &exported("running"));
        assert!(state.unconfirmed("The file has been saved.").is_some());
        state.record("recorder_export_video", &Map::new(), &exported("done"));
        assert_eq!(state.unconfirmed("The file has been saved."), None);
    }
}
