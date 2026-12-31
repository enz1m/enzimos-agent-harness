// SPDX-License-Identifier: MIT
//! What is known about the actions of an on-device request: which ones succeeded, which
//! may or may not have happened, and whether an identical call is a loop or a second one.
use crate::receipt::CHECK_FIRST;
use serde_json::{Map, Value};

pub(crate) type Call = (String, Value);

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Outcome {
    Read,
    Changed,
    Failed,
    Unknown,
}

const EARLIER_BYTES: usize = 600;
/// A failed connection or an uncertain action gets one more try, not more.
const TRIES: usize = 2;
pub(crate) const NOT_KNOWN: &str = "It is still not known whether this action happened, and it was not run again. Tell the user so and where to look.";
pub(crate) const AGAIN: &str = "This exact action already succeeded earlier, so this second call was not run. If the user wants it done one more time, send the same call again. Otherwise continue with what is left or answer.";
pub(crate) const SUCCEEDED: &str = "This exact action already succeeded earlier, so this second call was not run. Continue with what is left or answer.";

/// The call as compared with others: the generic app route counts as the app's own
/// function, and the digest the harness fills in is left out.
pub(crate) fn key(name: &str, arguments: &Map<String, Value>) -> Call {
    if name == "enzui_call"
        && let (Some(app), Some(function)) = (
            arguments.get("app_id").and_then(Value::as_str),
            arguments.get("function_id").and_then(Value::as_str),
        )
    {
        let app = app.rsplit('.').next().unwrap_or(app).to_lowercase();
        let inner = arguments.get("arguments").cloned().unwrap_or_default();
        return (format!("{app}_{function}"), inner);
    }
    let mut arguments = arguments.clone();
    arguments.remove("expected_sha256");
    (name.to_owned(), Value::Object(arguments))
}

/// Local lookups that no app describes as read-only.
pub(crate) fn looks_up(name: &str) -> bool {
    matches!(
        name,
        "file_read"
            | "files_list"
            | "scratch_read"
            | "scratch_list"
            | "search_settings"
            | "get_setting"
            | "local_time"
            | "device_status"
            | "clock_timer_status"
            | "mail_review_status"
            | "enzui_apps"
            | "enzui_functions"
            | "enzui_function"
    )
}

fn family(name: &str) -> &str {
    match name {
        "set_setting" | "get_setting" | "search_settings" => "settings",
        "start_timer" | "desktop_timer" => "clock",
        _ => match name.split('_').next().unwrap_or(name) {
            "file" => "files",
            family => family,
        },
    }
}

/// The object a call acts on, by the argument that names it.
fn object(arguments: &Value) -> Option<(&'static str, String)> {
    [
        "path",
        "event_id",
        "message_id",
        "document_id",
        "photo_id",
        "track_id",
        "id",
        "name",
        "title",
    ]
    .into_iter()
    .find_map(|key| match &arguments[key] {
        Value::Null => None,
        Value::String(value) => Some((key, value.trim().to_lowercase())),
        value => Some((key, value.to_string())),
    })
}

/// Whether this lookup can show what the action did.
fn shows(read: &Call, action: &Call) -> bool {
    if family(&read.0) != family(&action.0) || (action.0 == "file_write" && read.0 != "file_read") {
        return false;
    }
    let text = |call: &Call, key: &str| call.1[key].as_str().map(str::to_owned);
    if let Some(day) = text(action, "date").filter(|day| day.len() == 10)
        && (text(read, "from").is_some_and(|from| from.len() == 10 && from > day)
            || text(read, "to").is_some_and(|to| to.len() == 10 && to < day))
    {
        return false;
    }
    match (object(&read.1), object(&action.1)) {
        (Some((key, looked)), Some((same, acted))) => {
            key != same || matches!(key, "name" | "title") || looked == acted
        }
        _ => true,
    }
}

/// Doing these a second time adds or advances something. Others only reach the same state.
fn adds(name: &str) -> bool {
    !name.split('_').any(|word| {
        matches!(
            word,
            "set"
                | "write"
                | "update"
                | "rename"
                | "move"
                | "delete"
                | "trash"
                | "mark"
                | "open"
                | "go"
        )
    })
}

struct Uncertain {
    call: Call,
    tries: usize,
    looked: bool,
    /// A tool that can show the current state is offered.
    checkable: bool,
}

/// Actions that may have happened. The chat keeps them until a lookup settles them, also
/// when the user steers or stops the turn between sending an action and its answer.
#[derive(Default)]
pub(crate) struct OpenActions {
    running: Option<(Call, bool, bool)>,
    uncertain: Vec<Uncertain>,
}

impl OpenActions {
    pub(crate) fn begin_turn(&mut self) {
        if let Some((call, true, checkable)) = self.running.take() {
            self.doubt(call, checkable);
        }
        self.uncertain.retain(|known| known.checkable);
        for known in &mut self.uncertain {
            known.tries = 1;
        }
    }

    pub(crate) fn starting(&mut self, call: Call, checkable: bool) {
        self.running = Some((call, false, checkable));
    }

    /// Approved and handed to the tool.
    pub(crate) fn sent(&mut self) {
        if let Some((_, sent, _)) = &mut self.running {
            *sent = true;
        }
    }

    fn same(known: &Call, call: &Call) -> bool {
        known.0 == call.0
            && match object(&known.1) {
                Some(object_) => object(&call.1) == Some(object_),
                None => object(&call.1).is_none(),
            }
    }

    fn doubt(&mut self, call: Call, checkable: bool) {
        if let Some(known) = self
            .uncertain
            .iter_mut()
            .find(|k| Self::same(&k.call, &call))
        {
            known.tries += 1;
            known.looked = false;
        } else {
            self.uncertain.push(Uncertain {
                call,
                tries: 1,
                looked: false,
                checkable,
            });
        }
    }

    /// Why this call may not run now.
    pub(crate) fn blocks(&self, call: &Call) -> Option<&'static str> {
        let known = self.uncertain.iter().find(|k| Self::same(&k.call, call))?;
        if !known.checkable || known.tries >= TRIES {
            Some(NOT_KNOWN)
        } else {
            (!known.looked).then_some(CHECK_FIRST)
        }
    }

    pub(crate) fn note(&mut self, call: &Call, outcome: Outcome) {
        let running = self.running.take();
        match outcome {
            Outcome::Unknown => {
                self.doubt(
                    call.clone(),
                    running.is_some_and(|(_, _, checkable)| checkable),
                );
            }
            Outcome::Changed => self.uncertain.retain(|k| !Self::same(&k.call, call)),
            Outcome::Read => {
                for known in &mut self.uncertain {
                    known.looked |= shows(call, &known.call);
                }
            }
            Outcome::Failed => {}
        }
    }
}

/// Whether a lookup among `tools` can show what `call` did.
pub(crate) fn checkable<'a>(call: &Call, mut tools: impl Iterator<Item = &'a str>) -> bool {
    tools.any(|tool| family(tool) == family(&call.0))
}

struct Done {
    call: Call,
    told: String,
    /// The step in which the model was told.
    offered: Option<usize>,
}

/// What the model was told in this request, and what already succeeded.
#[derive(Default)]
pub(crate) struct Earlier {
    told: Vec<(Call, String)>,
    done: Vec<Done>,
    lost: Vec<(Call, usize)>,
}

impl Earlier {
    /// The receipt of an identical earlier success, unless this call is meant as another
    /// one: sent again after the model was told.
    pub(crate) fn done(&mut self, call: &Call, step: usize) -> Option<(String, &'static str)> {
        let known = self.done.iter_mut().find(|known| known.call == *call)?;
        if !adds(&call.0) {
            return Some((known.told.clone(), SUCCEEDED));
        }
        if known.offered.is_some_and(|told| told < step) {
            return None;
        }
        known.offered = Some(step);
        Some((known.told.clone(), AGAIN))
    }

    pub(crate) fn succeeded(&self, call: &Call) -> bool {
        self.done.iter().any(|known| known.call == *call)
    }

    /// The app or the connection failed; whether this call may be tried once more. Tries
    /// that surely did not run and tries that may have run count together.
    pub(crate) fn lost(&mut self, call: &Call) -> bool {
        if let Some((_, tries)) = self.lost.iter_mut().find(|(known, _)| known == call) {
            *tries += 1;
            return *tries < TRIES;
        }
        self.lost.push((call.clone(), 1));
        true
    }

    pub(crate) fn exhausted(&self, call: &Call) -> bool {
        self.lost
            .iter()
            .any(|(known, tries)| known == call && *tries >= TRIES)
    }

    pub(crate) fn note(&mut self, call: Call, told: &str, outcome: Outcome) {
        match outcome {
            Outcome::Changed => {
                self.told.clear();
                let target = object(&call.1);
                self.done.retain(|known| {
                    known.call != call
                        && (target.is_none()
                            || family(&known.call.0) != family(&call.0)
                            || object(&known.call.1) != target)
                });
                self.done.push(Done {
                    call,
                    told: told.to_owned(),
                    offered: None,
                });
                return;
            }
            // The state was read again, so setting it again answers what is there now.
            Outcome::Read => self
                .done
                .retain(|known| adds(&known.call.0) || !shows(&call, &known.call)),
            Outcome::Unknown | Outcome::Failed => {}
        }
        self.told.retain(|(known, _)| *known != call);
        self.told
            .push((call, crate::runtime::clip(told, EARLIER_BYTES).to_owned()));
    }

    pub(crate) fn answer(&self, call: &Call) -> Option<&str> {
        self.told
            .iter()
            .find(|(known, _)| known == call)
            .map(|(_, told)| told.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_action_runs_twice_only_when_that_is_safe_or_meant() {
        let call = |name: &str, arguments: Value| (name.to_owned(), arguments);
        let class = || {
            call(
                "calendar_create_event",
                json!({"title": "Pottery", "date": "2027-03-04"}),
            )
        };
        let other = || call("calendar_create_event", json!({"title": "Dentist"}));
        let list = |from: &str| call("calendar_list_events", json!({"from": from}));
        let send = |open: &mut OpenActions, sent: bool| {
            open.starting(class(), true);
            if sent {
                open.sent();
            }
        };

        // Stopped before the user approved it: it never ran.
        let mut open = OpenActions::default();
        send(&mut open, false);
        open.begin_turn();
        assert_eq!(open.blocks(&class()), None);
        // Stopped after it was sent: only a look at that day opens it again.
        send(&mut open, true);
        open.begin_turn();
        assert_eq!(open.blocks(&class()), Some(CHECK_FIRST));
        assert_eq!(open.blocks(&other()), None);
        open.note(&other(), Outcome::Changed);
        open.note(&call("files_list", json!({})), Outcome::Read);
        open.note(&list("2027-04-01"), Outcome::Read);
        assert_eq!(open.blocks(&class()), Some(CHECK_FIRST));
        open.note(&list("2027-03-01"), Outcome::Read);
        assert_eq!(open.blocks(&class()), None);
        send(&mut open, true);
        open.note(&class(), Outcome::Unknown);
        open.note(&list("2027-03-01"), Outcome::Read);
        assert_eq!(open.blocks(&class()), Some(NOT_KNOWN));

        let mut earlier = Earlier::default();
        let blank = call("text_new_document", json!({}));
        earlier.note(blank.clone(), "one", Outcome::Changed);
        assert_eq!(earlier.done(&blank, 0).unwrap().1, AGAIN);
        assert_eq!(earlier.done(&blank, 0).unwrap().1, AGAIN);
        let night = |on: bool| call("set_setting", json!({"id": "night_light", "value": on}));
        earlier.note(night(true), "on", Outcome::Changed);
        assert_eq!(earlier.done(&blank, 1), None);
        assert_eq!(earlier.done(&night(true), 4).unwrap().1, SUCCEEDED);
        earlier.note(night(false), "off", Outcome::Changed);
        assert_eq!(earlier.done(&night(true), 6), None);
        assert!(earlier.lost(&class()) && !earlier.lost(&class()));
    }
}
