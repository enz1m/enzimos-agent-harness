// SPDX-License-Identifier: MIT
use crate::device;
use serde_json::{Value, json};
use std::sync::LazyLock;

const LOCAL_CONTEXT: &str = "Answer general questions directly from your knowledge. Choose familiar, accurate examples that fit the requested category. Use tools for live information and requested actions. Suggestions are optional. Only act when requested. The command sandbox cannot run in the user's terminal. Confirm actions from successful results. This desktop uses enzimOS (Arch Linux), Store, flatpak, pacman and Settings.";

pub(crate) const DESKTOP_CONTEXT: &str = "This computer runs enzimOS, an Arch Linux desktop. Install apps with the Store app or `flatpak install`, system packages with `sudo pacman -S`, and change options in the enzimOS Settings app. Use your tools first. Never give Windows or macOS steps or keys.";

static PROFILES: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("local_profiles.json"))
        .expect("built-in local profiles must be valid JSON")
});

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Task {
    Text,
    Files,
    Write,
    Rename,
    Screen,
    Device(device::Tool),
    Full,
}

impl Task {
    pub(crate) fn uses_browser(prompt: &str) -> bool {
        let lower = prompt.to_lowercase();
        ["browser", "web page", "website", "https://", "http://"]
            .iter()
            .any(|keyword| lower.contains(keyword))
    }

    pub(crate) fn asks_for_screenshot(prompt: &str) -> bool {
        let instruction = prompt
            .split([':', '\n'])
            .next()
            .unwrap_or(prompt)
            .trim()
            .to_lowercase();
        let instruction = ["please ", "can you ", "could you "]
            .iter()
            .fold(instruction.as_str(), |text, prefix| {
                text.strip_prefix(prefix).unwrap_or(text)
            });
        [
            "look at my screen",
            "look at the screen",
            "what's on my screen",
        ]
        .iter()
        .any(|request| instruction.starts_with(request))
            || (["take ", "capture ", "grab ", "get "]
                .iter()
                .any(|verb| instruction.starts_with(verb))
                && (instruction.split_whitespace().any(|word| {
                    word.trim_matches(|ch: char| !ch.is_alphanumeric()) == "screenshot"
                }) || instruction.contains("screen shot")
                    || instruction.contains("screen capture")
                    || instruction.contains("capture the screen")
                    || instruction.contains("capture my screen")))
    }

    pub(crate) fn classify(prompt: &str, follows_tools: bool) -> Self {
        Self::classify_with_device(prompt, follows_tools, device::legacy_enabled())
    }

    fn classify_with_device(prompt: &str, follows_tools: bool, legacy_device: bool) -> Self {
        let lower = prompt.to_lowercase();
        if [
            "scratch",
            "mcp server",
            "skill folder",
            "add a skill",
            "add this skill",
            "install a skill",
            "install this skill",
        ]
        .iter()
        .any(|keyword| lower.contains(keyword))
            || Self::uses_browser(prompt)
        {
            return Self::Full;
        }
        if Self::asks_for_screenshot(prompt) {
            return Self::Screen;
        }
        let instruction = prompt.split([':', '\n']).next().unwrap_or(prompt);
        let lower = instruction.trim().to_lowercase();
        let words = lower
            .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '.' | '/' | '_'))
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>();
        let command = |word| matches!(word, "run" | "execute" | "invoke");
        let first_action = match words.as_slice() {
            ["can" | "could" | "would", "you", rest @ ..] => rest,
            words => words,
        }
        .iter()
        .find(|word| **word != "please");
        if first_action.is_some_and(|word| command(*word))
            || (words.iter().copied().any(command)
                && ["command", "script", "terminal", "shell", "tool"]
                    .iter()
                    .any(|word| words.contains(word)))
        {
            return Self::Full;
        }
        if legacy_device && let Some(tool) = device::Tool::classify(&words, first_action.copied()) {
            return Self::Device(tool);
        }
        let file = words.iter().any(|word| {
            let word = word.trim_end_matches('.');
            (word.contains('/') && word.chars().any(char::is_alphabetic))
                || word.rsplit_once('.').is_some_and(|(stem, extension)| {
                    (stem.is_empty() || stem.chars().any(char::is_alphabetic))
                        && (1..=12).contains(&extension.len())
                        && extension.chars().all(|ch| ch.is_ascii_alphabetic())
                })
        });
        let workspace = words.iter().any(|word| {
            matches!(
                *word,
                "workspace"
                    | "folder"
                    | "directory"
                    | "carpeta"
                    | "directorio"
                    | "mappa"
                    | "mappában"
                    | "mappát"
                    | "mappámban"
            )
        });
        let action = |word| {
            matches!(
                word,
                "list"
                    | "read"
                    | "write"
                    | "create"
                    | "look"
                    | "check"
                    | "find"
                    | "open"
                    | "show"
                    | "replace"
                    | "edit"
                    | "update"
                    | "save"
                    | "summarize"
                    | "summarise"
                    | "rename"
            )
        };
        let named_file = first_action.is_some_and(|word| action(*word))
            && ["file", "files", "readme", "license", "makefile"]
                .iter()
                .any(|word| words.contains(word));
        let reference = words
            .iter()
            .any(|word| matches!(*word, "it" | "them" | "there"));
        if file
            || workspace
            || named_file
            || (follows_tools && reference && words.iter().copied().any(action))
        {
            if first_action == Some(&"rename") {
                return Self::Rename;
            }
            let writing = words.iter().any(|word| {
                matches!(
                    *word,
                    "write" | "create" | "replace" | "edit" | "update" | "save"
                )
            });
            if writing { Self::Write } else { Self::Files }
        } else {
            Self::Text
        }
    }

    pub(crate) fn from_turn(prompt: &str, history: &[Value]) -> Self {
        let follows_tools = history
            .iter()
            .rev()
            .take_while(|message| message["role"] != "user")
            .any(|message| message["role"] == "tool");
        Self::classify(prompt, follows_tools)
    }
}

pub(crate) struct Profile {
    pub(crate) instructions: String,
    pub(crate) tools: Vec<Value>,
}

impl Profile {
    // Leave room for template framing and output in the runtime’s 4,608-token default context.
    pub(crate) const MESSAGE_BYTES: usize = 11 * 1024;
    pub(crate) const RESULT_BYTES: usize = 3 * 1024;
    pub(crate) const VISION_MODEL: &str = "lfm3-vl-2b";

    pub(crate) fn is_builtin(provider: &str, model: &str) -> bool {
        provider == "local" && PROFILES["models"].get(model).is_some()
    }

    /// Whether the catalogue says the model reads pictures. The bundled model can miss the
    /// file it needs for that.
    pub(crate) fn is_vision_model(model: &str, catalog: Option<&Value>) -> bool {
        Self::image_side(model, catalog).is_some()
    }

    pub(crate) fn image_side(model: &str, catalog: Option<&Value>) -> Option<u32> {
        let Some(catalog) = catalog else {
            return (model == Self::VISION_MODEL).then_some(crate::attachment::IMAGE_SIDE);
        };
        let entry = catalog["data"]
            .as_array()?
            .iter()
            .find(|entry| entry["id"] == model)?;
        (entry["vision"] == true).then(|| match entry["image_side"].as_u64() {
            Some(1536) => 1536,
            _ => crate::attachment::IMAGE_SIDE,
        })
    }

    /// Whether the model's template takes a system message after the question. The date
    /// goes there, so the prompt before it stays reusable from day to day.
    pub(crate) fn takes_late_system(model: &str) -> bool {
        model.starts_with("lfm3")
    }

    pub(crate) fn for_model(
        provider: &str,
        model: &str,
        full_instructions: &str,
        full_tools: &[Value],
    ) -> Option<Self> {
        if provider != "local" {
            return None;
        }
        let model_prompt = PROFILES["models"].get(model)?.as_str()?;
        let mut instructions = format!(
            "{} {LOCAL_CONTEXT}{model_prompt}",
            PROFILES["prompt"].as_str()?
        );
        if !full_instructions.is_empty() {
            instructions.push('\n');
            instructions.push_str(full_instructions);
        }
        let compact = PROFILES["tools"].as_array()?;
        let tools = full_tools
            .iter()
            .map(|schema| {
                let name = &schema["function"]["name"];
                if let Some(tool) = compact.iter().find(|t| t["name"] == *name) {
                    json!({"type":"function", "function":tool})
                } else {
                    schema.clone()
                }
            })
            .collect();
        Some(Self {
            instructions,
            tools,
        })
    }

    pub(crate) fn sample(body: &mut Value) {
        let model = body["model"].as_str().map(str::to_owned);
        if let (Some(request), Some(sampling)) =
            (body.as_object_mut(), PROFILES["sampling"].as_object())
        {
            request.extend(sampling.clone());
            if let Some(override_sampling) = model
                .as_deref()
                .and_then(|id| PROFILES["model_sampling"].get(id))
                .and_then(Value::as_object)
            {
                request.extend(override_sampling.clone());
            }
            // MiniCPM can narrate tool results in the answer. Let its template
            // close the reasoning section naturally, with room for the reply.
            if model.as_deref() == Some("minicpm5-1b")
                && request
                    .get("messages")
                    .and_then(Value::as_array)
                    .and_then(|messages| messages.last())
                    .is_some_and(|last| last["role"] == "tool")
            {
                request.insert("chat_template_kwargs".into(), json!({"enable_thinking": true}));
                request.insert("max_tokens".into(), json!(512));
            }
        }
    }
}

pub(crate) fn pick_model(catalog: &Value, task: Task, prefer_vision: bool) -> Option<String> {
    let models = catalog["data"].as_array()?;
    let text_models = models.iter().filter(|model| model["kind"] == "llm");
    if prefer_vision {
        let vision = || text_models.clone().filter_map(|model| model["id"].as_str());
        let sees = |id: &&str| Profile::is_vision_model(id, Some(catalog));
        if let Some(id) = vision()
            .filter(sees)
            .find(|id| *id == Profile::VISION_MODEL)
            .or_else(|| vision().find(sees))
            .or_else(|| vision().find(|id| *id == Profile::VISION_MODEL))
        {
            return Some(id.to_owned());
        }
    }
    let id = |entry: &Value| entry["id"].as_str().map(str::to_owned);
    let preferred = [Profile::VISION_MODEL, "minicpm5-1b"]
        .into_iter()
        .find(|name| text_models.clone().any(|model| model["id"] == *name))
        .map(str::to_owned);
    let default = || {
        text_models
            .clone()
            .find(|model| model["default"] == true && model["id"] != "qwen3.5-0.8b")
            .and_then(id)
    };
    match task {
        Task::Text | Task::Screen | Task::Device(_) => default().or(preferred),
        _ => preferred.or_else(default),
    }
    .or_else(|| {
        text_models
            .clone()
            .filter(|model| model["id"] != "qwen3.5-0.8b")
            .find_map(id)
    })
    .or_else(|| text_models.filter_map(id).next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_evidence_suggests_file_tools_independently_of_language() {
        assert!(Task::classify("What is the capital of France?", false) == Task::Text);
        assert!(Task::classify("How does CPU scheduling work?", false) == Task::Text);
        assert!(Task::classify("What is a battery?", false) == Task::Text);
        assert!(
            Task::classify_with_device("How much RAM is this computer using?", false, true)
                == Task::Device(device::Tool::Status)
        );
        for request in [
            "Please lower the volume",
            "Enable dark mode.",
            "Activa el modo oscuro.",
        ] {
            assert!(
                Task::classify_with_device(request, false, true)
                    == Task::Device(device::Tool::Setting)
            );
        }
        assert!(
            Task::classify_with_device("Locate the ZIP I downloaded yesterday", false, true)
                == Task::Device(device::Tool::Downloads)
        );
        assert!(Task::classify("Read todo.txt", false) == Task::Files);
        assert!(Task::classify("Mi van ebben a mappában?", false) == Task::Files);
        assert!(Task::classify("olvasd el a todo.txt fájlt", false) == Task::Files);
        assert!(Task::classify("Fordítsd le angolra: Hamarosan találkozunk.", false) == Task::Text);
        assert!(
            Task::classify("Could you rename photos/old.jpg to new.jpg", false) == Task::Rename
        );
        assert!(Task::classify("¿Qué hay en mi carpeta?", false) == Task::Files);
        assert!(Task::classify("¿Puedes explicar la fotosíntesis?", false) == Task::Text);
        assert!(Task::classify("Fogalmazz meg egy születésnapi üdvözletet.", false) == Task::Text);
    }
}

#[cfg(test)]
mod vision_detection_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_catalogue_says_which_models_read_pictures() {
        let mut catalog = json!({"data": [
            {"id": "deepseek-vl-7b", "kind": "llm"},
            {"id": "custom", "kind": "llm", "vision": true},
            {"id": "lfm3-vl-2b", "kind": "llm", "vision": true, "image_side": 1536}
        ]});
        assert!(!Profile::is_vision_model("deepseek-vl-7b", Some(&catalog)));
        let pick = |catalog: &Value| pick_model(catalog, Task::Full, true);
        assert_eq!(pick(&catalog).as_deref(), Some("lfm3-vl-2b"));
        assert_eq!(
            Profile::image_side("lfm3-vl-2b", Some(&catalog)),
            Some(1536)
        );
        catalog["data"][2]["vision"] = json!(false);
        assert_eq!(pick(&catalog).as_deref(), Some("custom"));
        catalog["data"].as_array_mut().unwrap().remove(1);
        assert_eq!(pick(&catalog).as_deref(), Some("lfm3-vl-2b"));
        assert_eq!(Profile::image_side("lfm3-vl-2b", Some(&catalog)), None);
    }
}
