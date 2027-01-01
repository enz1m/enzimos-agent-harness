// SPDX-License-Identifier: MIT
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const FOUND: &str = "found_tools";
pub(crate) const GUIDE: &str = "For files and notes, calendar, mail, timers, settings, web or other apps, find the area with list_areas, open it with list_tools and call the tool you need, asking the user if a detail is missing.";

pub(crate) fn finders(catalog: &[Value]) -> Vec<Value> {
    let mut counts = BTreeMap::new();
    for tool in catalog {
        *counts.entry(area(name(tool))).or_insert(0) += 1;
    }
    let definitions = [
        (
            "list_areas",
            "",
            "Explore available apps and areas if you do not know which area to use.",
        ),
        (
            "list_tools",
            "area",
            "Open one area and make its tools callable. Use the area name, e.g. files, calendar or mail.",
        ),
        (
            "load_tool",
            "name",
            "Load one tool by exact name without running it.",
        ),
    ];
    definitions.into_iter().map(|(name, key, description)| {
        let mut parameters = json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
        if !key.is_empty() {
            parameters["properties"][key] = json!({"type":"string"});
            parameters["required"] = json!([key]);
        }
        let paged = match name {
            "list_areas" => counts.len() > AREA_PAGE,
            "list_tools" => counts.values().any(|&count| count > TOOL_PAGE),
            _ => false,
        };
        if paged {
            parameters["properties"]["offset"] = json!({"type":"integer","minimum":0,"description":"Use next_offset for more."});
        }
        json!({"type":"function","function":{"name":name,"description":description,"parameters":parameters}})
    }).collect()
}

const AREA_PAGE: usize = 16;
const TOOL_PAGE: usize = 12;

pub(crate) fn finder(name: &str) -> bool {
    matches!(name, "list_areas" | "list_tools" | "load_tool")
}

pub(crate) fn name(tool: &Value) -> &str {
    tool["function"]["name"].as_str().unwrap_or_default()
}

fn area(name: &str) -> &str {
    match name {
        "files_list" | "file_read" | "file_write" | "file_rename" => "files",
        "find_downloads" => "files",
        "desktop_setting" | "desktop_read_setting" => "settings",
        "desktop_timer" => "clock",
        "desktop_open" => "system",
        "search_settings" | "get_setting" | "set_setting" => "settings",
        "zoom_picture" | "open_app" | "device_status" | "screenshot" | "local_time" | "command" | "bash"
        | "add_extension" => "system",
        "start_timer" => "clock",
        _ => name.split('_').next().unwrap_or(name),
    }
}

fn areas(catalog: &[Value], offset: usize) -> Value {
    let mut areas = json!({});
    for tool in catalog {
        let id = area(name(tool));
        if areas.get(id).is_some() {
            continue;
        }
        areas[id] = match id {
            "files" => {
                json!("Saved notes and files in the workspace, downloads and the Files window.")
            }
            "calendar" => json!("Appointments, meetings and other scheduled events."),
            "clock" => json!("Timers, countdowns and alarms."),
            "mail" => json!("Email messages, folders, drafts and replies."),
            "photos" => json!("Pictures and albums."),
            "music" => json!("Songs, playlists and playback."),
            "settings" => json!("Current values and changes to desktop preferences."),
            "scratch" => json!("Temporary drafts and scripts that expire."),
            "system" => json!("Time, device status, launching apps and system commands."),
            "text" => json!("Open documents in the Text editor."),
            "web" => json!("Information from web pages."),
            "browser" => json!("Pages in the Browser app."),
            "enzui" => json!("Other connected apps and their functions."),
            "mcp" => json!("Tools from connected servers."),
            _ => Value::Null,
        };
    }
    let mut result = json!({"areas":areas.as_object().into_iter().flatten().skip(offset).take(AREA_PAGE).collect::<BTreeMap<_,_>>(),"next":"Use list_tools with an area."});
    if areas
        .as_object()
        .is_some_and(|a| a.len() > offset.saturating_add(AREA_PAGE))
    {
        result["next_offset"] = json!(offset + AREA_PAGE)
    }
    result
}

fn lookup<'a>(catalog: &'a [Value], action: &str, args: &Value) -> (Value, Vec<&'a str>) {
    let offset = args["offset"].as_u64().unwrap_or_default() as usize;
    if action == "list_areas" {
        return (areas(catalog, offset), vec![]);
    }
    let by_area = action == "list_tools";
    let query = args[if by_area { "area" } else { "name" }]
        .as_str()
        .unwrap_or_default()
        .trim();
    let hits = catalog
        .iter()
        .filter(|tool| {
            if by_area {
                area(name(tool)).eq_ignore_ascii_case(query)
            } else {
                name(tool) == query
            }
        })
        .collect::<Vec<_>>();
    if hits.is_empty() {
        return (
            json!({"message":"No match. Use list_areas to check available areas.","areas":areas(catalog,0)["areas"]}),
            vec![],
        );
    }
    let paged = by_area && hits.len() > TOOL_PAGE;
    let names = hits
        .iter()
        .skip(if paged { offset } else { 0 })
        .take(TOOL_PAGE)
        .map(|t| name(t))
        .collect::<Vec<_>>();
    if paged {
        let mut reply = json!({"tools":names,"next":"Use load_tool with a name."});
        if hits.len() > offset.saturating_add(TOOL_PAGE) {
            reply["next_offset"] = json!(offset + TOOL_PAGE)
        }
        return (reply, vec![]);
    }
    (
        json!({"loaded":names,"next":"Call a loaded tool directly with its arguments. Ask if a required detail is missing."}),
        names,
    )
}

pub(crate) fn response(
    catalog: &[Value],
    advertised: &[Value],
    action: &str,
    args: &Value,
    id: &str,
) -> Value {
    let (mut reply, found) = if finder(action) {
        lookup(catalog, action, args)
    } else {
        lookup(catalog, "load_tool", &json!({"name":action}))
    };
    if !found.is_empty()
        && found
            .iter()
            .all(|id| advertised.iter().any(|t| name(t) == *id))
    {
        reply = json!({"already_open":reply["loaded"],"next":"The tools above are already available. Call one directly now or ask for a missing detail."});
    }
    let content = if finder(action) {
        json!({"ok":true,"result":reply})
    } else {
        json!({"ok":false,"error":"Tool was not available. Nothing ran.","result":reply})
    };
    json!({"role":"tool","tool_call_id":id,"content":content.to_string(),(FOUND):found})
}

// Only retained tool results can open definitions. Recheck availability on
// every request, preserving the order in which the model opened the tools.
pub(crate) fn advertised(catalog: &[Value], messages: &[Value]) -> Vec<Value> {
    let mut tools = finders(catalog);
    for id in messages
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m[FOUND].as_array())
        .flatten()
        .filter_map(Value::as_str)
    {
        if !tools.iter().any(|t| name(t) == id)
            && let Some(tool) = catalog.iter().find(|t| name(t) == id)
        {
            tools.push(tool.clone());
        }
    }
    tools
}
