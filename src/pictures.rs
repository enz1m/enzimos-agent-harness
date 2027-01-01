// SPDX-License-Identifier: MIT
//! Full-size pictures of a live chat, and the cut-outs a model asks for.
//!
//! Originals stay in memory with the chat. The saved chat only has the small previews.
use crate::{Result, ToolError, fail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ImageFormat, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, io::Cursor, sync::Arc};

pub(crate) const TOOL: &str = "zoom_picture";
pub(crate) const HINT: &str = "Suggested local actions (optional): Answer from the attached picture. If the text you need is too small to read, call zoom_picture with a box around it.";
pub(crate) const NO_PICTURE: &str = "There is no picture in this chat to look at.";
pub(crate) const UNREADABLE: &str = "That picture could not be opened.";
pub(crate) const ONE_AT_A_TIME: &str = "Look at one part of the picture at a time.";
pub(crate) const BAD_BOX: &str =
    "bbox must be four numbers from 0 to 1000: [left, top, right, bottom].";
pub(crate) const WHOLE: &str =
    "You already see the whole picture. Put the box around only the small text you need.";
pub(crate) const SAME_PART: &str =
    "You already have this part. Answer from it, or look at another part.";
pub(crate) const NO_SUCH_PICTURE: &str =
    "This chat has no picture with that number. 1 is the first. Leave picture out for the newest.";
/// The largest side a client may send, as in the Assistant's own file check.
const MAX_SIDE: u32 = 4096;
const MAX_PIXELS: u64 = 20_000_000;
pub(crate) const MAX_ORIGINAL: usize = 5 * 1024 * 1024;
const MAX_KEPT: usize = 4;
const MAX_KEPT_BYTES: usize = 20 * 1024 * 1024;
const MARGIN: f64 = 1.5;
/// The least share of each side a look shows, and a look inside the part shown last.
const LEAST: f64 = 0.4;
const LEAST_INSIDE: f64 = 0.2;
/// How many cut-outs the on-device model keeps seeing in one turn.
const MAX_LOOKS: usize = 3;
/// Room one picture takes in the on-device model's context, in transcript bytes.
pub(crate) const LOOK_BYTES: usize = 1800;
/// The area and the longest side of a cut-out. The model spends one token on 32 × 32 pixels.
const LOOK_AREA: f64 = 768.0 * 432.0;
const LOOK_SIDE: f64 = 1536.0;
const LOOK_QUALITY: u8 = 85;

#[derive(PartialEq, Eq)]
enum Source {
    /// The digest of the attachment's preview, which the chat's messages hold.
    Attached([u8; 32]),
    /// The id of the screenshot call.
    Screenshot(String),
}

struct Original {
    source: Source,
    bytes: Arc<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Pictures {
    kept: VecDeque<Original>,
    /// The part the model was shown last in this turn, and its picture's place in the chat.
    shown: Option<(usize, Part)>,
    refused: usize,
}

/// What the model asked to look at.
pub(crate) struct Chosen {
    picture: Arc<Vec<u8>>,
    part: Part,
}

fn digest(preview: &str) -> [u8; 32] {
    Sha256::digest(preview.as_bytes()).into()
}

fn format(bytes: &[u8]) -> Result<ImageFormat> {
    image::guess_format(bytes)
        .ok()
        .filter(|format| matches!(format, ImageFormat::Png | ImageFormat::Jpeg))
        .ok_or_else(|| ToolError(UNREADABLE.into()))
}

fn dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
    ImageReader::with_format(Cursor::new(bytes), format(bytes)?)
        .into_dimensions()
        .ok()
        .filter(|(w, h)| *w > 0 && *h > 0 && u64::from(*w) * u64::from(*h) <= MAX_PIXELS)
        .ok_or_else(|| ToolError(UNREADABLE.into()))
}

impl Pictures {
    fn push(&mut self, original: Original) {
        if matches!(original.source, Source::Attached(_)) {
            self.kept.retain(|kept| kept.source != original.source);
        }
        self.kept.push_back(original);
        while self.kept.len() > MAX_KEPT
            || self.kept.iter().map(|kept| kept.bytes.len()).sum::<usize>() > MAX_KEPT_BYTES
        {
            self.kept.pop_front();
        }
    }

    /// Keeps the file behind an attachment whose `preview` the client is about to send.
    pub(crate) fn keep_attached(&mut self, preview: &str, original: &str) -> Result<()> {
        let decode = |text: &str| {
            STANDARD
                .decode(text)
                .map_err(|_| ToolError(UNREADABLE.into()))
        };
        if original.len() > MAX_ORIGINAL.div_ceil(3) * 4 {
            return fail(UNREADABLE);
        }
        let bytes = decode(original)?;
        let (w, h) = dimensions(&bytes)?;
        let (pw, ph) = dimensions(&decode(preview)?)?;
        // Rounding the preview's short side moves it by less than one pixel.
        let expected = f64::from(pw.max(ph)) / f64::from(w.max(h));
        let matches = (f64::from(w) * expected - f64::from(pw)).abs() <= 1.0
            && (f64::from(h) * expected - f64::from(ph)).abs() <= 1.0;
        if w.max(h) > MAX_SIDE || !matches {
            return fail(UNREADABLE);
        }
        self.push(Original {
            source: Source::Attached(digest(preview)),
            bytes: Arc::new(bytes),
        });
        Ok(())
    }

    pub(crate) fn resized(&mut self, before: &str, after: &str) {
        let source = Source::Attached(digest(before));
        if let Some(original) = self.kept.iter_mut().find(|item| item.source == source) {
            original.source = Source::Attached(digest(after));
        } else if let Ok(bytes) = STANDARD.decode(before) {
            self.push(Original {
                source: Source::Attached(digest(after)),
                bytes: Arc::new(bytes),
            });
        }
    }

    pub(crate) fn keep_screenshot(&mut self, call_id: &str, bytes: Vec<u8>) {
        self.push(Original {
            source: Source::Screenshot(call_id.to_owned()),
            bytes: Arc::new(bytes),
        });
    }

    pub(crate) fn forget_screenshots(&mut self) {
        self.kept
            .retain(|kept| !matches!(kept.source, Source::Screenshot(_)));
    }

    fn kept(&self, source: &Source) -> Option<Arc<Vec<u8>>> {
        self.kept
            .iter()
            .find(|kept| kept.source == *source)
            .map(|kept| Arc::clone(&kept.bytes))
    }

    /// The chat's pictures in order. An attachment without its original counts by its preview.
    fn all<'a>(&'a self, messages: &'a [Value]) -> impl DoubleEndedIterator<Item = Picture<'a>> {
        messages.iter().flat_map(|message| {
            let attached = message["attachments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|file| file["jpeg"].as_str())
                .map(Picture::Attached);
            let shot = message["tool_call_id"]
                .as_str()
                .and_then(|id| self.kept(&Source::Screenshot(id.to_owned())))
                .map(Picture::Screenshot);
            attached.chain(shot)
        })
    }

    pub(crate) fn any(&self, messages: &[Value]) -> bool {
        self.all(messages).next().is_some()
    }

    /// A new turn starts from whole pictures, as the model no longer sees the last cut-outs.
    pub(crate) fn start_turn(&mut self) {
        self.shown = None;
        self.refused = 0;
    }

    /// A repeated look gets an answer that says so, until it is refused twice.
    pub(crate) fn may_repeat(&self, tool: &str) -> bool {
        tool == TOOL && self.refused < 2
    }

    pub(crate) fn choose(
        &mut self,
        messages: &[Value],
        arguments: &Map<String, Value>,
    ) -> Result<Chosen> {
        let chosen = self.part(messages, arguments);
        self.refused = if chosen.is_ok() { 0 } else { self.refused + 1 };
        chosen
    }

    fn part(&mut self, messages: &[Value], arguments: &Map<String, Value>) -> Result<Chosen> {
        let part = Part::parse(arguments.get("bbox")).ok_or_else(|| ToolError(BAD_BOX.into()))?;
        let mut all: Vec<_> = self.all(messages).collect();
        let index = match arguments.get("picture") {
            None | Some(Value::Null) => all.len().checked_sub(1),
            Some(number) => self::number(number)
                .and_then(|number| (number.round() as usize).checked_sub(1))
                .filter(|index| *index < all.len()),
        };
        let index = index.ok_or_else(|| {
            ToolError(
                if all.is_empty() {
                    NO_PICTURE
                } else {
                    NO_SUCH_PICTURE
                }
                .into(),
            )
        })?;
        let turn = messages
            .iter()
            .rposition(|message| message["role"] == "user");
        let in_view = index >= self.all(&messages[..turn.unwrap_or(0)]).count();
        let picture = match all.swap_remove(index) {
            Picture::Screenshot(bytes) => bytes,
            Picture::Attached(preview) => self
                .kept(&Source::Attached(digest(preview)))
                .or_else(|| STANDARD.decode(preview).ok().map(Arc::new))
                .ok_or_else(|| ToolError(UNREADABLE.into()))?,
        };
        let last = self
            .shown
            .filter(|(shown, _)| *shown == index)
            .map(|(_, part)| part);
        let part = part.widen(if last.is_some_and(|last| last.contains(&part)) {
            LEAST_INSIDE
        } else {
            LEAST
        });
        let whole = part.right - part.left >= 1.0 && part.bottom - part.top >= 1.0;
        if whole && in_view {
            return fail(WHOLE);
        }
        if last == Some(part) {
            return fail(SAME_PART);
        }
        self.shown = Some((index, part));
        Ok(Chosen { picture, part })
    }
}

enum Picture<'a> {
    Attached(&'a str),
    Screenshot(Arc<Vec<u8>>),
}

/// The pictures the on-device model sees inside this turn's tool results, by call id.
#[derive(Default)]
pub(crate) struct Looks(VecDeque<(String, Value)>);

impl Looks {
    /// Takes the picture part of a `visual` message.
    pub(crate) fn add(&mut self, call_id: &str, visual: &Value) {
        self.0
            .push_back((call_id.to_owned(), visual["content"][1].clone()));
        while self.0.len() > MAX_LOOKS {
            self.0.pop_front();
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.0.len() * LOOK_BYTES
    }

    /// Drops the oldest pictures until the rest fit `room`, and always keeps the newest.
    pub(crate) fn fit(&mut self, room: usize) {
        while self.0.len() > 1 && self.bytes() > room {
            self.0.pop_front();
        }
    }

    /// Puts each picture into its tool result, and marks the results whose picture is gone.
    pub(crate) fn attach(&self, messages: &mut [Value]) {
        for message in messages {
            match self
                .0
                .iter()
                .find(|(id, _)| message["tool_call_id"] == id.as_str())
            {
                Some((_, picture)) => {
                    let text = message["content"].take();
                    message["content"] = json!([{"type": "text", "text": text}, picture]);
                }
                None => mark_unseen(message),
            }
        }
    }
}

/// Corrects a tool result whose picture is not in the request.
pub(crate) fn mark_unseen(message: &mut Value) {
    if message["role"] == "tool"
        && let Some(content) = message["content"].as_str()
        && content.contains("\"image_attached\"")
        && let Ok(mut result) = serde_json::from_str::<Value>(content)
        && result["result"]["image_attached"] == true
    {
        result["result"]["image_attached"] = json!(false);
        message["content"] = json!(result.to_string());
    }
}

/// A part of a picture, as shares of its width and height.
#[derive(Clone, Copy, PartialEq)]
struct Part {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Part {
    /// The box the model gave, on its scale of 0 to 1000 or as shares.
    fn parse(value: Option<&Value>) -> Option<Self> {
        let parsed;
        let numbers = match value? {
            Value::String(text) => {
                parsed = serde_json::from_str::<Value>(text).ok()?;
                parsed.as_array()?
            }
            value => value.as_array()?,
        };
        let numbers: Vec<_> = numbers.iter().map(number).collect::<Option<_>>()?;
        let [x1, y1, x2, y2] = *numbers.as_slice() else {
            return None;
        };
        let scale = if numbers.iter().all(|number| *number <= 1.0) {
            1.0
        } else {
            1000.0
        };
        let share = |number: f64| (number / scale).clamp(0.0, 1.0);
        Some(Self {
            left: share(x1.min(x2)),
            top: share(y1.min(y2)),
            right: share(x1.max(x2)),
            bottom: share(y1.max(y2)),
        })
    }

    fn contains(&self, other: &Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    /// Adds room around the box, as models point close to the text but rarely right at it.
    fn widen(self, least: f64) -> Self {
        let span = |from: f64, to: f64| {
            let length = ((to - from) * MARGIN).clamp(least, 1.0);
            let start = (f64::midpoint(from, to) - length / 2.0).clamp(0.0, 1.0 - length);
            (start, start + length)
        };
        let (left, right) = span(self.left, self.right);
        let (top, bottom) = span(self.top, self.bottom);
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

pub(crate) fn schema() -> Value {
    json!({"type": "function", "function": {
        "name": TOOL,
        "description": "Look closer at part of the picture in this chat. Use it to read small text before you answer.",
        "parameters": {
            "type": "object",
            "properties": {
                "bbox": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4,
                    "description": "[x1, y1, x2, y2] around the part, each from 0 to 1000"},
                "picture": {"type": "integer", "description": "1 is the first picture in the chat; leave out for the newest"}
            },
            "required": ["bbox"],
            "additionalProperties": false
        }
    }})
}

/// A cut-out for the model, with the tool's answer about it.
pub(crate) struct Look {
    pub url: String,
    pub result: Value,
}

pub(crate) async fn cut(chosen: Chosen) -> Result<Look> {
    let Chosen { picture, part } = chosen;
    let jpeg = tokio::task::spawn_blocking(move || enlarge(&picture, part))
        .await
        .map_err(|_| ToolError(UNREADABLE.into()))??;
    Ok(Look {
        url: format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)),
        result: json!({"image_attached": true}),
    })
}

fn enlarge(bytes: &[u8], part: Part) -> Result<Vec<u8>> {
    let unreadable = || ToolError(UNREADABLE.into());
    dimensions(bytes)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format(bytes)?);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 4);
    reader.limits(limits);
    let picture = reader.decode().map_err(|_| unreadable())?;
    let pixels = |share: f64, side: u32| (share * f64::from(side)).round() as u32;
    let (left, top) = (
        pixels(part.left, picture.width()),
        pixels(part.top, picture.height()),
    );
    let width = (pixels(part.right, picture.width()) - left).max(1);
    let height = (pixels(part.bottom, picture.height()) - top).max(1);
    let cut = picture.crop_imm(left, top, width, height);
    let (width, height) = (f64::from(cut.width()), f64::from(cut.height()));
    let scale = (LOOK_AREA / (width * height))
        .sqrt()
        .min(LOOK_SIDE / width.max(height));
    let side = |pixels: f64| ((pixels * scale).round() as u32).max(1);
    let filter = if scale > 1.0 {
        FilterType::Lanczos3
    } else {
        FilterType::Triangle
    };
    let look = cut.resize_exact(side(width), side(height), filter);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, LOOK_QUALITY)
        .encode_image(&DynamicImage::ImageRgb8(look.to_rgb8()))
        .map_err(|_| unreadable())?;
    Ok(jpeg)
}

/// Small models also write numbers as text.
fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|number: &f64| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> String {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(width, height)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        STANDARD.encode(bytes.into_inner())
    }

    #[test]
    fn boxes_get_room_and_a_box_inside_the_last_part_goes_closer() {
        let shown =
            json!({"role": "user", "attachments": [{"name": "a.png", "jpeg": png(160, 90)}]});
        let messages = [
            shown.clone(),
            json!({"role": "user", "content": "And now?"}),
        ];
        let mut pictures = Pictures::default();
        let mut look = |arguments: Value| {
            pictures
                .choose(&messages, arguments.as_object().unwrap())
                .map(|chosen| {
                    [
                        chosen.part.left,
                        chosen.part.top,
                        chosen.part.right,
                        chosen.part.bottom,
                    ]
                    .map(|share| (share * 1000.0).round() as u32)
                })
                .map_err(|error| error.0)
        };
        assert_eq!(
            look(json!({"bbox": [880, 200, 960, 240]})),
            Ok([600, 20, 1000, 420])
        );
        let closer = Ok([800, 120, 1000, 320]);
        assert_eq!(look(json!({"bbox": ["960", 240, 880, 200]})), closer);
        assert_eq!(
            look(json!({"bbox": [880, 200, 960, 240]})),
            Err(SAME_PART.into())
        );
        assert_eq!(
            look(json!({"bbox": "[100, 200, 180, 240]"})),
            Ok([0, 20, 400, 420])
        );
        assert_eq!(
            look(json!({"bbox": [0, 0, 1000, 1000]})),
            Ok([0, 0, 1000, 1000])
        );
        assert_eq!(look(json!({"bbox": [1, 2, 3]})), Err(BAD_BOX.into()));

        assert_eq!(
            look(json!({"bbox": [1, 2, 3, 4], "picture": 2})),
            Err(NO_SUCH_PICTURE.into())
        );
        let whole = json!({"bbox": [0, 0, 1000, 1000]});
        let refused = Pictures::default().choose(&[shown], whole.as_object().unwrap());
        assert_eq!(refused.err().unwrap().0, WHOLE);
    }

    #[test]
    fn only_the_original_of_the_preview_is_kept_and_the_number_is_bounded() {
        let mut pictures = Pictures::default();
        assert!(
            pictures
                .keep_attached(&png(160, 90), &png(900, 1600))
                .is_err()
        );
        for side in 1..=6 {
            pictures
                .keep_attached(&png(160 * side, 90 * side), &png(1600, 900))
                .unwrap();
        }
        assert_eq!(pictures.kept.len(), MAX_KEPT);
    }
}
