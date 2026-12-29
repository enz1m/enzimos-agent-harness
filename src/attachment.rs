use std::io::Cursor;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, codecs::jpeg::JpegEncoder};
use serde_json::{Value, json};

use crate::{Result, ToolError, fail};

pub(crate) const INVALID: &str = "invalid-attachments";
pub(crate) const VISION_REQUIRED: &str = "attachment-vision-required";

const MAX_FILES: usize = 3;
const MAX_TEXT: usize = 4096;
const MAX_IMAGE: usize = 192 * 1024;
const MAX_SIDE: u32 = 1536;
/// The longer side of a picture unless the local model is quick enough for more.
pub(crate) const IMAGE_SIDE: u32 = 1024;
/// Enough for a picture without text, and quicker to read.
const PHOTO_SIDE: u32 = 768;

pub(crate) fn validate(value: Option<&Value>) -> Result<Vec<Value>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let files = value
        .as_array()
        .filter(|files| files.len() <= MAX_FILES)
        .ok_or_else(|| ToolError(INVALID.into()))?;
    let mut validated = Vec::with_capacity(files.len());
    let mut text_bytes = 0;
    for file in files {
        let name = file["name"]
            .as_str()
            .filter(|name| !name.is_empty() && name.len() <= 255)
            .ok_or_else(|| ToolError(INVALID.into()))?;
        match (file["text"].as_str(), file["jpeg"].as_str()) {
            (Some(text), None) if !text.contains('\0') => {
                text_bytes += text.len();
                if text_bytes > MAX_TEXT {
                    return fail(INVALID);
                }
                validated.push(json!({"name": name, "text": text}));
            }
            (None, Some(encoded)) if encoded.len() <= MAX_IMAGE => {
                if !STANDARD.decode(encoded).is_ok_and(|bytes| {
                    ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg)
                        .into_dimensions()
                        .is_ok_and(|(w, h)| {
                            (1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h)
                        })
                }) {
                    return fail(INVALID);
                }
                validated.push(json!({"name": name, "jpeg": encoded}));
            }
            _ => return fail(INVALID),
        }
    }
    Ok(validated)
}

pub(crate) fn has_images(files: &[Value]) -> bool {
    files.iter().any(|file| file["jpeg"].is_string())
}

/// Reduces pictures to `side`. Several share the space of one.
pub(crate) fn reduce_images(files: &mut [Value], side: u32) {
    let images = files.iter().filter(|file| file["jpeg"].is_string()).count();
    let side = if images > 1 {
        side.min(IMAGE_SIDE)
    } else {
        side
    };
    for file in files {
        let side = if side == IMAGE_SIDE && file["recognized"] == "" {
            PHOTO_SIDE
        } else {
            side
        };
        let Some(picture) = file["jpeg"]
            .as_str()
            .and_then(|encoded| STANDARD.decode(encoded).ok())
            .and_then(|bytes| image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg).ok())
            .filter(|picture| picture.width().max(picture.height()) > side)
        else {
            continue;
        };
        let mut jpeg = Vec::new();
        let reduced = picture.thumbnail(side, side).to_rgb8();
        if JpegEncoder::new_with_quality(&mut jpeg, 78)
            .encode_image(&reduced)
            .is_ok()
        {
            file["jpeg"] = json!(STANDARD.encode(jpeg));
        }
    }
}

/// Adds the text in each picture, so the model need not read small letters itself.
pub(crate) async fn recognize_images(files: &mut [Value]) {
    for file in files {
        if let Some(picture) = file["jpeg"]
            .as_str()
            .and_then(|jpeg| STANDARD.decode(jpeg).ok())
            && let Some(text) = crate::recognize::text(picture, MAX_TEXT).await
        {
            file["recognized"] = json!(text);
        }
    }
}

/// The names of a message's text attachments.
pub(crate) fn documents(message: &Value) -> impl Iterator<Item = &str> {
    message["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|file| file["text"].is_string())
        .filter_map(|file| file["name"].as_str())
}

pub(crate) fn names(message: &Value) -> Vec<&str> {
    message["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| file["name"].as_str())
        .collect()
}

pub(crate) const REF_PREFIX: &str = "attachment:";

pub(crate) fn reference(index: usize, name: &str) -> String {
    format!("{REF_PREFIX}{index}/{name}")
}

pub(crate) fn parse_reference(path: &str) -> Option<(usize, &str)> {
    let rest = path.strip_prefix(REF_PREFIX)?;
    let (id, name) = rest.split_once('/')?;
    let index = id.parse::<usize>().ok().filter(|&n| n >= 1)?;
    (!name.is_empty()).then_some((index, name))
}

/// The number, if given, and file name of a reference a model spelled its own way,
/// such as `/attachment/1/a.txt`, `~/Downloads/a.txt` or only `a.txt`.
pub(crate) fn loose_reference(path: &str) -> (Option<usize>, &str) {
    let path = path.trim_start_matches("./").trim_start_matches('/');
    path.strip_prefix("attachment")
        .and_then(|rest| rest.trim_start_matches([':', '/']).split_once('/'))
        .and_then(|(id, name)| Some((Some(id.parse().ok()?), name)))
        .unwrap_or_else(|| (None, path.rsplit('/').next().unwrap_or(path)))
}

pub(crate) fn provider_message(message: &mut Value, active: bool, next_id: &mut usize) {
    let Some(files) = message
        .as_object_mut()
        .and_then(|m| m.remove("attachments"))
    else {
        return;
    };
    let mut text = message["content"].as_str().unwrap_or_default().to_owned();
    let mut images = Vec::new();
    for file in files.as_array().into_iter().flatten() {
        let name = file["name"].as_str().unwrap_or_default();
        if let Some(content) = file["text"].as_str() {
            let id = *next_id;
            *next_id = next_id.saturating_add(1);
            let ref_path = reference(id, name);
            text.push_str(&format!(
                "\n\nAttached document {name:?} (reference: {ref_path}):\n{content}"
            ));
        } else if let Some(encoded) = file["jpeg"].as_str() {
            let state = if active {
                "Attached image"
            } else {
                "Image shown here earlier, no longer attached"
            };
            text.push_str(&format!("\n\n{state}: {name:?}"));
            if let Some(recognized) = file["recognized"].as_str().filter(|text| !text.is_empty()) {
                text.push_str(&format!("\n\nText recognized in {name:?}:\n{recognized}"));
            }
            if active {
                images.push(json!({"type": "image_url", "image_url": {
                    "url": format!("data:image/jpeg;base64,{encoded}")
                }}));
            }
        }
    }
    message["content"] = if images.is_empty() {
        json!(text)
    } else {
        // The small local model answers better with the question after the picture.
        images.push(json!({"type": "text", "text": text}));
        json!(images)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_picture_known_to_have_no_text_becomes_smaller() {
        let mut jpeg = Vec::new();
        JpegEncoder::new(&mut jpeg)
            .encode_image(&image::RgbImage::new(1200, 900))
            .unwrap();
        let picture = json!({"jpeg": STANDARD.encode(jpeg)});
        let side = |recognized: Option<&str>, side| {
            let mut file = picture.clone();
            if let Some(text) = recognized {
                file["recognized"] = json!(text);
            }
            reduce_images(std::slice::from_mut(&mut file), side);
            let bytes = STANDARD.decode(file["jpeg"].as_str().unwrap()).unwrap();
            image::load_from_memory(&bytes).unwrap().width()
        };
        assert_eq!(side(Some(""), IMAGE_SIDE), 768);
        assert_eq!(side(Some("Exit 12"), IMAGE_SIDE), 1024);
        assert_eq!(side(None, IMAGE_SIDE), 1024);
        assert_eq!(side(Some(""), MAX_SIDE), 1200);
    }
}
