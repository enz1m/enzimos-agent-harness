// SPDX-License-Identifier: MIT
use crate::{Result, ToolError, desktop, fail, provider::read_line};
use serde_json::{Value, json};
use std::{os::unix::fs::FileTypeExt, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::UnixStream,
};

const FRAME: usize = 4096;
pub(crate) const LOCKED: &str = "The desktop is locked.";
pub(crate) const UNAVAILABLE: &str = "This control or reading is unavailable on this desktop.";
pub(crate) const TIMER_LIMIT: &str = "The desktop timer limit has been reached.";
pub(crate) const APP_UNAVAILABLE: &str = "No unique installed app matched that name.";
pub(crate) const FOLDER_UNAVAILABLE: &str = "That folder is unavailable.";
pub(crate) const NO_BACKLIGHT: &str = "No controllable screen backlight was found.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Setting,
    Preference(&'static str),
    ReadSetting(&'static str),
    Open,
    Timer,
    Status,
    Downloads,
}

impl Tool {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Setting | Self::Preference(_) => "desktop_setting",
            Self::ReadSetting(_) => "desktop_read_setting",
            Self::Open => "desktop_open",
            Self::Timer => "desktop_timer",
            Self::Status => "device_status",
            Self::Downloads => "find_downloads",
        }
    }

    pub(crate) fn changes_state(self) -> bool {
        matches!(
            self,
            Self::Setting | Self::Preference(_) | Self::Open | Self::Timer
        )
    }

    pub(crate) fn accepts_setting(self, setting: &Value) -> bool {
        match self {
            Self::Setting => matches!(
                setting.as_str(),
                Some("dark_mode" | "dnd" | "brightness" | "volume")
            ),
            Self::Preference(target) | Self::ReadSetting(target) => setting == target,
            _ => true,
        }
    }

    pub(crate) fn schema(self) -> Value {
        let (description, properties, required) = match self {
            Self::Setting => (
                "Change a desktop setting. Use on/off for dark mode or Do Not Disturb. Use a percent (e.g. 40) or up/down for brightness or volume. Volume also accepts mute/unmute.",
                json!({"setting":{"enum":["dark_mode","dnd","brightness","volume"]},"value":{"type":"string"}}),
                json!(["setting", "value"]),
            ),
            Self::Preference(setting) => (
                match setting {
                    "night_light" | "notification_previews" => "Use on or off.",
                    "shell_style" => "Use frame or islands.",
                    "wallpaper" => "Use default or a #RRGGBB color.",
                    "power_mode" => "Use power-saver, balanced, or performance.",
                    "keyboard_layout" => "Use comma-separated XKB layout codes such as us,es.",
                    "display_scale" => "Use output=scale, e.g. eDP-1=1.5 for 150%.",
                    _ => "Use the app name or its .desktop ID.",
                },
                json!({"setting":{"enum":[setting]},"value":{"type":"string"}}),
                json!(["setting", "value"]),
            ),
            Self::ReadSetting(setting) => (
                "Read the current desktop setting.",
                json!({"setting":{"enum":[setting]}}),
                json!(["setting"]),
            ),
            Self::Open => (
                "Open an installed app by name. To open a folder, set app to Files and folder to a user folder name or absolute path.",
                json!({"app":{"type":"string"},"folder":{"type":"string"}}),
                json!(["app"]),
            ),
            Self::Timer => (
                "Start a countdown and notify when it ends. Convert the duration to seconds.",
                json!({"seconds":{"type":"integer","minimum":1,"maximum":86400}}),
                json!(["seconds"]),
            ),
            Self::Status => (
                "Read current hardware status. CPU includes the busiest processes.",
                json!({"metric":{"enum":["battery","cpu","memory","network"]}}),
                json!(["metric"]),
            ),
            Self::Downloads => (
                "Find files in Downloads by local modified date and optional extension without the dot. Give the date as today, yesterday, or YYYY-MM-DD.",
                json!({"date":{"type":"string"},"extension":{"type":"string"}}),
                json!(["date"]),
            ),
        };
        json!({"type":"function","function":{"name":self.name(),"description":description,
            "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}})
    }

    pub(crate) fn classify(words: &[&str], first: Option<&str>) -> Option<Self> {
        let words = words
            .iter()
            .map(|word| word.trim_end_matches('.'))
            .collect::<Vec<_>>();
        let any = |choices: &[&str]| {
            words
                .iter()
                .any(|word| choices.contains(&word.trim_end_matches('.')))
        };
        if matches!(
            first,
            Some("explain" | "describe" | "translate" | "write" | "why" | "cómo" | "hogyan")
        ) {
            return None;
        }
        let change = matches!(
            first,
            Some(
                "turn"
                    | "switch"
                    | "set"
                    | "enable"
                    | "disable"
                    | "make"
                    | "dim"
                    | "brighten"
                    | "mute"
                    | "unmute"
                    | "lower"
                    | "raise"
                    | "reduce"
                    | "increase"
                    | "decrease"
                    | "adjust"
                    | "activa"
                    | "desactiva"
                    | "baja"
                    | "sube"
                    | "kapcsold"
                    | "állítsd"
                    | "csökkentsd"
                    | "növeld"
            )
        );
        if let Some(setting) = preference_target(&words) {
            if change {
                return Some(Self::Preference(setting));
            }
            if matches!(
                first,
                Some("what" | "which" | "check" | "show" | "tell" | "is" | "get")
            ) || words.windows(2).any(|pair| pair == ["how", "is"])
            {
                return Some(Self::ReadSetting(setting));
            }
        }
        if let Some((setting, _)) = setting_target(&words) {
            if change {
                return Some(Self::Setting);
            }
            if matches!(setting, "dark_mode" | "dnd")
                && matches!(first, Some("what" | "check" | "show" | "tell" | "is"))
            {
                return Some(Self::ReadSetting(setting));
            }
        }
        if (change || matches!(first, Some("start" | "begin" | "inicia" | "indíts")))
            && any(&["timer", "countdown", "temporizador", "időzítő", "időzítőt"])
        {
            return Some(Self::Timer);
        }
        let dated = any(&["today", "yesterday", "hoy", "ayer", "ma", "tegnap"])
            || words.windows(3).any(|date| {
                date.iter().zip([4, 2, 2]).all(|(part, len)| {
                    part.trim_end_matches('.').len() == len
                        && part
                            .trim_end_matches('.')
                            .bytes()
                            .all(|digit| digit.is_ascii_digit())
                })
            });
        if dated
            && any(&[
                "downloaded",
                "downloads",
                "descargué",
                "descargas",
                "letöltött",
                "letöltések",
            ])
            && !matches!(first, Some("open" | "launch" | "abre" | "nyisd"))
        {
            return Some(Self::Downloads);
        }
        if matches!(first, Some("open" | "launch" | "abre" | "nyisd"))
            && !words
                .iter()
                .any(|word| word.contains('.') && !word.starts_with('/'))
            && !any(&["attachment", "link", "website", "http", "https"])
        {
            return Some(Self::Open);
        }
        let asks_status = matches!(
            first,
            Some(
                "what"
                    | "how"
                    | "check"
                    | "show"
                    | "tell"
                    | "is"
                    | "am"
                    | "report"
                    | "cuánta"
                    | "cuánto"
                    | "milyen"
                    | "mennyi"
            )
        );
        let live = any(&[
            "my",
            "our",
            "this",
            "current",
            "currently",
            "now",
            "using",
            "usage",
            "left",
            "connected",
            "remaining",
            "me",
            "queda",
            "actual",
            "használat",
            "maradt",
            "állapota",
        ]) || matches!(first, Some("check" | "report"));
        let direct_question = first != Some("how")
            || words.windows(2).any(|pair| {
                matches!(
                    pair,
                    ["how", "much" | "many" | "long" | "is" | "full" | "busy"]
                )
            });
        if asks_status && live && direct_question && Self::metric(&words).is_some() {
            return Some(Self::Status);
        }
        None
    }

    pub(crate) fn metric(words: &[&str]) -> Option<&'static str> {
        let choices: &[(&str, &[&str])] = &[
            (
                "battery",
                &["battery", "batería", "akkumulátor", "akku", "töltöttség"],
            ),
            ("cpu", &["cpu", "processor", "procesador", "processzor"]),
            ("memory", &["ram", "memory", "memoria", "memória"]),
            (
                "network",
                &["network", "wifi", "internet", "ethernet", "red", "hálózat"],
            ),
        ];
        let mut found = choices.iter().filter(|(_, variants)| {
            variants.iter().any(|variant| {
                words
                    .iter()
                    .any(|word| word.trim_end_matches('.') == *variant)
            })
        });
        let (metric, _) = found.next()?;
        found.next().is_none().then_some(*metric)
    }
}

fn preference_target(words: &[&str]) -> Option<&'static str> {
    let has = |word| words.contains(&word);
    let mut settings = [
        (has("night") && has("light"), "night_light"),
        (has("wallpaper"), "wallpaper"),
        (
            (has("shell") || has("desktop")) && has("style"),
            "shell_style",
        ),
        (
            has("power") && (has("mode") || has("profile")),
            "power_mode",
        ),
        (
            (has("display") || has("screen")) && (has("scale") || has("scaling")),
            "display_scale",
        ),
        (has("keyboard") && has("layout"), "keyboard_layout"),
        (
            has("notification") && (has("previews") || has("images")),
            "notification_previews",
        ),
        (has("default") && has("browser"), "default_browser"),
        (
            has("default") && (has("mail") || has("email")),
            "default_mail",
        ),
        (has("default") && has("files"), "default_files"),
    ]
    .into_iter()
    .filter_map(|(mentioned, setting)| mentioned.then_some(setting));
    let setting = settings.next()?;
    settings.next().is_none().then_some(setting)
}

fn setting_target(words: &[&str]) -> Option<(&'static str, bool)> {
    let has = |choices: &[&str]| choices.iter().any(|word| words.contains(word));
    let dark = words.windows(2).any(|pair| {
        matches!(
            pair,
            ["dark", "mode"] | ["modo", "oscuro"] | ["sötét", "mód" | "módot"]
        )
    });
    let light = words.windows(2).any(|pair| {
        matches!(
            pair,
            ["light", "mode"] | ["modo", "claro"] | ["világos", "mód" | "módot"]
        )
    });
    let dnd = words
        .windows(3)
        .any(|part| part == ["do", "not", "disturb"])
        || words.windows(2).any(|part| part == ["no", "molestar"])
        || words.contains(&"dnd");
    let brightness = has(&[
        "brightness",
        "dim",
        "dimmer",
        "brighten",
        "brighter",
        "brillo",
        "fényerő",
    ]);
    let volume = has(&[
        "volume", "mute", "unmute", "louder", "quieter", "volumen", "hangerő",
    ]);
    let mut settings = [
        (dark || light, "dark_mode"),
        (dnd, "dnd"),
        (brightness, "brightness"),
        (volume, "volume"),
    ]
    .into_iter()
    .filter_map(|(mentioned, setting)| mentioned.then_some(setting));
    let setting = settings.next()?;
    (settings.next().is_none() && !(dark && light)).then_some((setting, light))
}

const PREFERENCES: &[&str] = &[
    "night_light",
    "wallpaper",
    "shell_style",
    "power_mode",
    "display_scale",
    "keyboard_layout",
    "notification_previews",
    "default_browser",
    "default_mail",
    "default_files",
];

pub(crate) fn local_tools() -> Vec<Tool> {
    let mut tools = vec![
        Tool::Open,
        Tool::Timer,
        Tool::Status,
        Tool::Downloads,
        Tool::Setting,
        Tool::ReadSetting("dark_mode"),
        Tool::ReadSetting("dnd"),
    ];
    for key in PREFERENCES {
        tools.extend([Tool::Preference(key), Tool::ReadSetting(key)]);
    }
    tools
}

pub(crate) fn local_schemas(tools: &[Tool]) -> Vec<Value> {
    let mut schemas: Vec<Value> = Vec::new();
    for &tool in tools {
        // Several validated settings share one wire name. Advertise that name only once.
        if let Tool::Preference(key) | Tool::ReadSetting(key) = tool
            && let Some(schema) = schemas
                .iter_mut()
                .find(|s| s["function"]["name"] == tool.name())
        {
            schema["function"]["parameters"]["properties"]["setting"]["enum"]
                .as_array_mut()
                .expect("setting schema has an enum")
                .push(json!(key));
        } else {
            schemas.push(tool.schema());
        }
    }
    schemas
}

pub(crate) fn cpu_answer(result: &Value) -> Option<String> {
    let usage = result["cpu_percent"].as_f64()?;
    let mut answer = format!("CPU usage is {usage:.0}% overall.");
    let busiest = result["busiest"].as_array()?;
    if busiest.is_empty() {
        answer.push_str(" No busy processes were detected in the sample.");
    } else {
        use std::fmt::Write as _;
        answer.push_str("\n\nBusiest processes");
        for process in busiest {
            let name = process["process"].as_str()?.replace('`', "'");
            let usage = process["cpu_percent_of_one_core"].as_f64()?;
            let _ = write!(answer, "\n- `{name}` at {usage:.0}% of one core");
        }
    }
    Some(answer)
}

pub(crate) fn download_answer(result: &Value) -> Option<String> {
    use std::fmt::Write as _;
    let date = result["date"].as_str()?;
    let files = result["files"].as_array()?;
    let mut answer = if files.is_empty() {
        format!("No matching files were found in Downloads for {date}.")
    } else {
        format!("Matching files in Downloads for {date}.")
    };
    for file in files {
        let name = file.as_str()?;
        let fence = "`".repeat(1 + name.bytes().filter(|byte| *byte == b'`').count());
        let _ = write!(answer, "\n- {fence} {name} {fence}");
    }
    if result["truncated"] == true {
        answer.push_str("\n\nMore files may match.");
    }
    Some(answer)
}

fn socket_path() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    runtime
        .is_absolute()
        .then(|| runtime.join("enzui-assistant-control.sock"))
}

pub(crate) fn legacy_enabled() -> bool {
    std::env::var_os("ENZIMOS_ASSISTANT_LEGACY_DEVICE").is_some_and(|value| value == "1")
}

pub(crate) fn available() -> bool {
    socket_path()
        .and_then(|path| std::fs::symlink_metadata(path).ok())
        .is_some_and(|meta| meta.file_type().is_socket())
}

pub(crate) async fn invoke(tool: Tool, arguments: Value) -> Result<Value> {
    let path = socket_path().ok_or_else(|| ToolError(desktop::UNAVAILABLE.into()))?;
    let mut frame =
        json!({"method":"device_tool","tool":tool.name(),"arguments":arguments}).to_string();
    if frame.len() >= FRAME {
        return fail("invalid tool arguments");
    }
    frame.push('\n');
    let exchange = async {
        let socket = UnixStream::connect(path).await.ok()?;
        let peer = desktop::ShellPeer::new(&socket)?;
        let mut socket = BufReader::new(socket);
        socket.get_mut().write_all(frame.as_bytes()).await.ok()?;
        let mut line = Vec::new();
        let len = read_line(&mut socket, &mut line, FRAME).await.ok()?;
        if len > FRAME || !line.ends_with(b"\n") || !peer.alive() {
            return None;
        }
        serde_json::from_slice::<Value>(&line).ok()
    };
    let result = tokio::time::timeout(Duration::from_secs(5), exchange)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| ToolError(desktop::UNAVAILABLE.into()))?;
    if result["ok"] == true {
        return result
            .get("result")
            .cloned()
            .ok_or_else(|| ToolError(desktop::INVALID.into()));
    }
    fail(match result["error"].as_str() {
        Some("locked") => LOCKED,
        Some("unavailable") => UNAVAILABLE,
        Some("limit") => TIMER_LIMIT,
        Some("app") => APP_UNAVAILABLE,
        Some("folder") => FOLDER_UNAVAILABLE,
        Some("no_backlight") => NO_BACKLIGHT,
        _ => desktop::INVALID,
    })
}
