// SPDX-License-Identifier: MIT
//! Explicit OpenAI-compatible chat tool calls through the local AI gateway.
use crate::{Result, ToolError, fail, uid};
use serde_json::{Value, json};
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

pub(crate) const IMAGE_REJECTED: &str = "provider rejected images";
pub(crate) const GATEWAY_UNAVAILABLE: &str = "gateway-unavailable";
pub(crate) const LOCAL_MODELS_UNAVAILABLE: &str = "local-models-unavailable";
pub(crate) const PROVIDER_TIMEOUT: &str = "provider-timeout";
/// A timeout on an online provider's turn, which Local AI settings cannot help.
pub(crate) const ONLINE_PROVIDER_TIMEOUT: &str = "online-provider-timeout";
pub(crate) const LOCAL_MODEL_MISSING: &str = "local-model-missing";
pub(crate) const LOCAL_MODEL_BUSY: &str = "local-model-busy";
pub(crate) const LOCAL_MODEL_OUT_OF_MEMORY: &str = "local-model-out-of-memory";

/// The local model wrote a reply its runtime could not read.
pub(crate) const LOCAL_REPLY_UNREADABLE: &str = "local-reply-unreadable";

/// The chosen provider is not on the Assistant's list.
pub(crate) const PROVIDER_NOT_APPROVED: &str = "provider-not-approved";
/// The chosen provider cannot be reached or gave no usable answer.
pub(crate) const PROVIDER_UNAVAILABLE: &str = "provider-unavailable";
/// The request does not fit the chosen model.
pub(crate) const PROVIDER_CONTEXT_LIMIT: &str = "provider-context-limit";

/// A local reply went on repeating itself and was cut off.
const LOCAL_REPLY_LOOPS: &str = "local-reply-loops";

const LIMIT: usize = 2 * 1024 * 1024;
const REPLY_SILENCE: Duration = Duration::from_secs(180);

/// Runs `work` for as long as `heard` keeps moving, or returns nothing once it is `limit` old.
pub(crate) async fn unless_silent<T>(
    limit: Duration,
    heard: impl Fn() -> tokio::time::Instant,
    mut work: std::pin::Pin<Box<impl Future<Output = T>>>,
) -> Option<T> {
    let started = tokio::time::Instant::now();
    loop {
        let end = heard().max(started) + limit;
        if let Ok(done) = tokio::time::timeout_at(end, &mut work).await {
            return Some(done);
        }
        if heard() + limit <= end {
            return None;
        }
    }
}

// The local inference service's refusals that the user can act on, from
// its status and `error` body. The gateway also serves online providers, so
// only a local turn reads them as local model failures.
fn local_failure(status: u16, error: &Value) -> Option<&'static str> {
    let message = error
        .as_str()
        .or_else(|| error["message"].as_str())
        .unwrap_or_default();
    match status {
        400 if message == "unknown text model" => Some(LOCAL_MODEL_MISSING),
        429 if matches!(message, "local inference busy" | "AI gateway busy") => {
            Some(LOCAL_MODEL_BUSY)
        }
        503 if error["code"] == "model-out-of-memory" => Some(LOCAL_MODEL_OUT_OF_MEMORY),
        500 if message.starts_with("The model produced output that does not match") => {
            Some(LOCAL_REPLY_UNREADABLE)
        }
        _ => None,
    }
}

// Why an online provider or a server turned a request down, with its own words
// after `provider-refused:` when it gave any.
fn online_failure(status: Option<u16>, error: &Value) -> String {
    let message = error
        .as_str()
        .or_else(|| error["message"].as_str())
        .unwrap_or_default();
    let words: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect();
    let words = words.trim();
    let lower = message.to_ascii_lowercase();
    if [&error["code"], &error["type"]]
        .iter()
        .any(|code| *code == "context_length_exceeded" || *code == "exceed_context_size_error")
        || lower.contains("maximum context length")
        || lower.contains("exceeds the available context size")
    {
        PROVIDER_CONTEXT_LIMIT.into()
    } else if words.is_empty()
        || matches!(status, Some(502 | 503))
        || lower.starts_with("your server's ai isn't available")
    {
        PROVIDER_UNAVAILABLE.into()
    } else {
        format!("provider-refused:{words}")
    }
}

fn image_error(error: &Value) -> bool {
    let message = error
        .as_str()
        .or_else(|| error["message"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mentions_images = ["image", "vision", "multimodal", "mmproj"]
        .iter()
        .any(|term| message.contains(term));
    let rejects = ["support", "disabled", "unavailable", "only", "requires"]
        .iter()
        .any(|term| message.contains(term));
    mentions_images && rejects
}

#[derive(Clone)]
pub struct Gateway {
    pub path: PathBuf,
}

/// Read one line of at most `limit` bytes; a longer line is cut at `limit + 1`
/// so the caller can reject an overlong line without buffering it.
pub async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    (&mut *reader)
        .take(limit as u64 + 1)
        .read_until(b'\n', line)
        .await
}

/// Read one HTTP response body: chunked, length-delimited or until EOF.
pub async fn read_body<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    headers: &std::collections::HashMap<String, String>,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    read_body_with(reader, headers, limit, &mut |bytes| {
        data.extend_from_slice(bytes);
        Ok(())
    })
    .await?;
    Ok(data)
}

/// Read one HTTP response body as it arrives, handing each piece to `sink`;
/// at most `limit` bytes are read in total.
pub async fn read_body_with<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    headers: &std::collections::HashMap<String, String>,
    limit: usize,
    sink: &mut dyn FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let invalid = || ToolError("invalid response framing".into());
    let mut total = 0usize;
    let mut piece = Vec::new();
    if let Some(transfer) = headers.get("transfer-encoding") {
        if !transfer.eq_ignore_ascii_case("chunked") || headers.contains_key("content-length") {
            return fail("unsupported transfer encoding");
        }
        loop {
            let mut line = Vec::new();
            read_line(reader, &mut line, 128)
                .await
                .map_err(|_| invalid())?;
            if line.len() > 128 {
                return fail("chunk header exceeds limit");
            }
            let text = String::from_utf8_lossy(&line);
            let size = usize::from_str_radix(text.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| invalid())?;
            if size == 0 {
                let mut trailers = 0;
                loop {
                    let mut trailer = Vec::new();
                    let n = read_line(reader, &mut trailer, 8192 - trailers)
                        .await
                        .map_err(|_| invalid())?;
                    trailers += n;
                    if n == 0 || trailers > 8192 {
                        return Err(invalid());
                    }
                    if trailer == b"\r\n" {
                        return Ok(());
                    }
                }
            }
            if size > limit - total {
                return fail("response exceeds limit");
            }
            total += size;
            piece.resize(size, 0);
            reader.read_exact(&mut piece).await.map_err(|_| invalid())?;
            let mut end = [0u8; 2];
            reader.read_exact(&mut end).await.map_err(|_| invalid())?;
            if &end != b"\r\n" {
                return Err(invalid());
            }
            sink(&piece)?;
        }
    }
    if let Some(length) = headers.get("content-length") {
        let length = length.parse::<usize>().map_err(|_| invalid())?;
        if length > limit {
            return fail("response exceeds limit");
        }
        piece.resize(length, 0);
        reader.read_exact(&mut piece).await.map_err(|_| invalid())?;
        return sink(&piece);
    }
    let mut chunk = [0u8; 65536];
    loop {
        let n = reader.read(&mut chunk).await.map_err(|_| invalid())?;
        if n == 0 {
            return Ok(());
        }
        total += n;
        if total > limit {
            return fail("response exceeds limit");
        }
        sink(&chunk[..n])?;
    }
}

/// Text a streamed reply adds, by kind: `"reasoning"` or `"content"`.
pub type Delta = std::rc::Rc<dyn Fn(&str, &str)>;

/// Assembles an OpenAI-format chat completion stream (`data:` lines of
/// `chat.completion.chunk`) into the one assistant message it describes.
#[derive(Default)]
pub struct Assembler {
    local: bool,
    /// The start of a local reply that may still turn out to be reasoning.
    held: Option<String>,
    line: Vec<u8>,
    content: String,
    reasoning: String,
    calls: Vec<Value>,
    bytes: usize,
    output_limit: bool,
    /// The stream's end marker arrived; a stream cut short has none.
    pub done: bool,
}

// With thinking turned off, the on-device model can still reason aloud before a
// chat's first answer. Such text always opens this way and ends in a bare tag.
const REASONING_OPENING: &str = "The user ";
const REASONING_END: &str = "</think>";

/// Whether the last 1,000 bytes or more are one piece of text over and over.
fn loops(text: &str) -> bool {
    let text = text.as_bytes();
    (1..=500).any(|unit| {
        let length = (4 * unit).max(1000);
        text.len() >= length && {
            let tail = &text[text.len() - length..];
            tail[unit..] == tail[..length - unit]
        }
    })
}

impl Assembler {
    fn new(local: bool) -> Self {
        Self {
            local,
            held: local.then(String::new),
            ..Self::default()
        }
    }

    /// Splits new content into the reasoning and answer text that can be shown now.
    fn answer(&mut self, text: &str) -> (String, String) {
        let Some(mut held) = self.held.take() else {
            return (String::new(), text.to_owned());
        };
        held.push_str(text);
        let start = held.trim_start();
        if !start.starts_with(REASONING_OPENING) && !REASONING_OPENING.starts_with(start) {
            return (String::new(), held);
        }
        if let Some((reasoning, answer)) = held.split_once(REASONING_END) {
            return (reasoning.to_owned(), answer.trim_start().to_owned());
        }
        self.held = Some(held);
        (String::new(), String::new())
    }

    /// Feed received bytes; returns the reasoning and content text they added.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(String, String)> {
        let (mut reasoning, mut content) = (String::new(), String::new());
        for &byte in bytes {
            if byte != b'\n' {
                if self.line.len() >= LIMIT {
                    return fail("invalid provider response");
                }
                self.line.push(byte);
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let line = std::str::from_utf8(&line)
                .map_err(|_| ToolError("invalid provider response".into()))?
                .trim_end_matches('\r');
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data == "[DONE]" {
                self.done = true;
                continue;
            }
            let chunk: Value = serde_json::from_str(data)
                .map_err(|_| ToolError("invalid provider response".into()))?;
            if let Some(error) = chunk.get("error") {
                if self.local
                    && let Some(code) = local_failure(500, error)
                {
                    return fail(code);
                }
                return Err(ToolError(if image_error(error) {
                    IMAGE_REJECTED.into()
                } else {
                    online_failure(None, error)
                }));
            }
            let choice = &chunk["choices"][0];
            self.output_limit |= choice["finish_reason"] == "length";
            let delta = &choice["delta"];
            for key in ["reasoning_content", "reasoning"] {
                if let Some(text) = delta[key].as_str() {
                    self.reasoning.push_str(text);
                    reasoning.push_str(text);
                    self.bytes += text.len();
                }
            }
            if let Some(text) = delta["content"].as_str() {
                self.bytes += text.len();
                let (thought, text) = self.answer(text);
                reasoning.push_str(&thought);
                self.content.push_str(&text);
                content.push_str(&text);
            }
            for call in delta["tool_calls"].as_array().into_iter().flatten() {
                let index = call["index"]
                    .as_u64()
                    .map_or(self.calls.len(), |i| i as usize);
                if index > self.calls.len() || index >= 8 {
                    return fail("provider tool batch exceeds limit");
                }
                if index == self.calls.len() {
                    self.calls.push(json!({"id": "", "type": "function", "function": {"name": "", "arguments": ""}}));
                }
                let slot = &mut self.calls[index];
                if let Some(id) = call["id"].as_str() {
                    slot["id"] = json!(id);
                }
                for key in ["name", "arguments"] {
                    if let Some(text) = call["function"][key].as_str() {
                        let joined =
                            format!("{}{text}", slot["function"][key].as_str().unwrap_or(""));
                        slot["function"][key] = json!(joined);
                        self.bytes += text.len();
                    }
                }
            }
            if self.bytes > 256 * 1024 {
                return fail("invalid provider response");
            }
        }
        Ok((reasoning, content))
    }

    /// A small model can get stuck, in its answer or in a tool call.
    fn loops(&self) -> bool {
        let call = self.calls.last();
        self.local
            && (loops(&self.content)
                || call
                    .and_then(|call| call["function"]["arguments"].as_str())
                    .is_some_and(loops))
    }

    /// The assistant message the stream described; reasoning stays out of it.
    pub fn finish(mut self) -> Value {
        self.content.extend(self.held.take());
        let mut message = json!({"role": "assistant", "content": if self.content.is_empty() && !self.calls.is_empty() { Value::Null } else { json!(self.content) }});
        if !self.calls.is_empty() {
            message["tool_calls"] = Value::Array(self.calls);
        }
        if self.output_limit {
            message["finish_reason"] = json!("length");
        }
        message
    }
}

/// Status code and lowercase headers (duplicates refused) up to the blank line.
pub async fn read_head<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<(u16, std::collections::HashMap<String, String>)> {
    let invalid = || ToolError("invalid response head".into());
    let mut head = Vec::new();
    loop {
        let room = 16384 - head.len();
        let n = read_line(reader, &mut head, room)
            .await
            .map_err(|_| invalid())?;
        if n == 0 || head.len() > 16384 {
            return Err(invalid());
        }
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let text = std::str::from_utf8(&head).map_err(|_| invalid())?;
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(invalid)?;
    let mut headers = std::collections::HashMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let (key, value) = line.split_once(':').ok_or_else(invalid)?;
        if headers
            .insert(key.to_ascii_lowercase(), value.trim().to_owned())
            .is_some()
        {
            return fail("duplicate response header");
        }
    }
    Ok((status, headers))
}

impl Gateway {
    async fn connect(&self) -> Result<UnixStream> {
        let info = std::fs::symlink_metadata(&self.path).map_err(|error| {
            ToolError(if error.kind() == std::io::ErrorKind::NotFound {
                GATEWAY_UNAVAILABLE.into()
            } else {
                "private owned gateway socket required".into()
            })
        })?;
        let parent = self
            .path
            .parent()
            .and_then(|p| std::fs::metadata(p).ok())
            .ok_or_else(|| ToolError("private owned gateway socket required".into()))?;
        if !info.file_type().is_socket()
            || info.uid() != uid()
            || info.mode() & 0o077 != 0
            || parent.uid() != uid()
            || parent.mode() & 0o077 != 0
        {
            return fail("private owned gateway socket required");
        }
        let stream = UnixStream::connect(&self.path)
            .await
            .map_err(|_| ToolError(GATEWAY_UNAVAILABLE.into()))?;
        if stream.peer_cred().map(|c| c.uid()).ok() != Some(uid()) {
            return fail("gateway peer refused");
        }
        Ok(stream)
    }

    pub(crate) async fn local_models(&self) -> Result<Value> {
        self.models("local").await
    }

    pub(crate) async fn supports_effort(
        &self,
        provider: &str,
        model: &str,
        level: &str,
    ) -> Result<bool> {
        let catalogue = self.models(provider).await?;
        let rows = catalogue["data"]
            .as_array()
            .ok_or_else(|| ToolError("invalid model list".into()))?;
        Ok(rows
            .iter()
            .find(|row| row["id"] == model && row["kind"] != "speech")
            .and_then(|row| row["supported_reasoning_levels"].as_array())
            .is_some_and(|levels| {
                levels
                    .iter()
                    .any(|entry| entry == level || entry["effort"] == level)
            }))
    }

    async fn models(&self, provider: &str) -> Result<Value> {
        let query: String = url::form_urlencoded::byte_serialize(provider.as_bytes()).collect();
        self.get(&format!("/v1/models?provider={query}")).await
    }

    /// Whether `provider` answers through the user's ChatGPT plan.
    pub(crate) async fn on_chatgpt_plan(&self, provider: &str) -> Result<bool> {
        let providers = self.get("/v1/providers").await?;
        Ok(providers["providers"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["id"] == provider && row["kind"] == "chatgpt-login")
        }))
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let exchange = async {
            let (reader, mut writer) = self.connect().await?.into_split();
            let request =
                format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
            writer
                .write_all(request.as_bytes())
                .await
                .map_err(|_| ToolError(GATEWAY_UNAVAILABLE.into()))?;
            let mut reader = BufReader::new(reader);
            let (status, headers) = read_head(&mut reader).await?;
            if status != 200 {
                return fail(LOCAL_MODELS_UNAVAILABLE);
            }
            let data = read_body(&mut reader, &headers, LIMIT).await?;
            serde_json::from_slice(&data).map_err(|_| ToolError("invalid model list".into()))
        };
        tokio::time::timeout(Duration::from_secs(15), exchange)
            .await
            .map_err(|_| ToolError(PROVIDER_TIMEOUT.into()))?
    }

    pub(crate) async fn warmup(&self, model: Option<&str>, prefix: Option<Value>) -> Result<Value> {
        self.warm(model, prefix, false).await
    }

    /// Asks the local service to prepare the prompt when the computer is idle.
    pub(crate) async fn prepare(&self, model: &str, prefix: Value) -> Result<Value> {
        self.warm(Some(model), Some(prefix), true).await
    }

    async fn warm(
        &self,
        model: Option<&str>,
        prefix: Option<Value>,
        background: bool,
    ) -> Result<Value> {
        let (reader, mut writer) = self.connect().await?.into_split();
        let mut body = json!({"provider": "local"});
        if let Some(model) = model {
            body["model"] = json!(model);
        }
        if let Some(prefix) = prefix {
            body["prefix"] = prefix;
        }
        if background {
            body["background"] = json!(true);
        }
        let body = body.to_string();
        let request = format!(
            "POST /v1/models/warmup HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        writer
            .write_all(request.as_bytes())
            .await
            .map_err(|_| ToolError(GATEWAY_UNAVAILABLE.into()))?;
        let mut reader = BufReader::new(reader);
        let (status, headers) = read_head(&mut reader).await?;
        if status != 200 {
            return fail(LOCAL_MODELS_UNAVAILABLE);
        }
        let data = read_body(&mut reader, &headers, 4096).await?;
        serde_json::from_slice(&data).map_err(|_| ToolError("invalid warm-up response".into()))
    }

    /// Request one completion and forward any streamed text to `delta`.
    pub async fn complete(&self, body: Value, delta: Delta) -> Result<Value> {
        let has_image = body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|message| {
                message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|part| part["type"] == "image_url")
            });
        let local = body["provider"] == "local";
        let raw = body.to_string();
        if raw.len() > LIMIT {
            return fail("provider request exceeds limit");
        }
        let heard = std::cell::Cell::new(tokio::time::Instant::now());
        let exchange = async {
            let stream = self.connect().await?;
            let (reader, mut writer) = stream.into_split();
            let request = format!(
                "POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{raw}",
                raw.len()
            );
            writer
                .write_all(request.as_bytes())
                .await
                .map_err(|_| ToolError(GATEWAY_UNAVAILABLE.into()))?;
            let mut reader = BufReader::new(reader);
            let (status, headers) = read_head(&mut reader).await?;
            if status != 200 {
                let error = read_body(&mut reader, &headers, 32 * 1024)
                    .await
                    .ok()
                    .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
                    .map_or(Value::Null, |mut value| {
                        value.get_mut("error").map(Value::take).unwrap_or(value)
                    });
                if let Some(code) = local.then(|| local_failure(status, &error)).flatten() {
                    return fail(code);
                }
                if has_image && (image_error(&error) || !local && matches!(status, 400 | 415 | 422))
                {
                    return fail(IMAGE_REJECTED);
                }
                if status == 504 {
                    return fail(PROVIDER_TIMEOUT);
                }
                return Err(ToolError(online_failure(Some(status), &error)));
            }
            let streamed = headers
                .get("content-type")
                .is_some_and(|t| t.starts_with("text/event-stream"));
            if streamed {
                let mut assembler = Assembler::new(local);
                let read = read_body_with(&mut reader, &headers, LIMIT, &mut |bytes| {
                    heard.set(tokio::time::Instant::now());
                    let (reasoning, content) = assembler.feed(bytes)?;
                    if !reasoning.is_empty() {
                        delta("reasoning", &reasoning);
                    }
                    if !content.is_empty() {
                        delta("content", &content);
                    }
                    if assembler.loops() {
                        return fail(LOCAL_REPLY_LOOPS);
                    }
                    Ok(())
                })
                .await;
                match read {
                    // Leaving here closes the connection, which stops the model.
                    Err(error) if error.0 == LOCAL_REPLY_LOOPS => assembler.output_limit = true,
                    read => read?,
                }
                if !assembler.done && !assembler.output_limit {
                    return fail(PROVIDER_UNAVAILABLE);
                }
                return Ok(assembler.finish());
            }
            let data = read_body(&mut reader, &headers, LIMIT).await?;
            let response: Value = serde_json::from_slice(&data)
                .map_err(|_| ToolError("invalid provider response".into()))?;
            response["choices"][0]
                .get("message")
                .cloned()
                .ok_or_else(|| ToolError("invalid provider response".into()))
        };
        unless_silent(REPLY_SILENCE, || heard.get(), Box::pin(exchange))
            .await
            .ok_or_else(|| ToolError(PROVIDER_TIMEOUT.into()))?
            .map_err(|error| match error.0.as_str() {
                IMAGE_REJECTED
                | GATEWAY_UNAVAILABLE
                | PROVIDER_TIMEOUT
                | LOCAL_MODEL_MISSING
                | LOCAL_MODEL_BUSY
                | LOCAL_MODEL_OUT_OF_MEMORY
                | LOCAL_REPLY_UNREADABLE => error,
                _ if local => ToolError("selected provider response unavailable".into()),
                code if code.starts_with("provider-") => error,
                _ => ToolError(PROVIDER_UNAVAILABLE.into()),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunked() -> std::collections::HashMap<String, String> {
        [("transfer-encoding".to_owned(), "chunked".to_owned())].into()
    }

    #[test]
    fn unmarked_local_reasoning_is_kept_out_of_the_answer() {
        let reply = |parts: &[&str]| {
            let mut stream = Assembler::new(true);
            let mut shown = (String::new(), String::new());
            for part in parts {
                let chunk = json!({"choices": [{"delta": {"content": part}}]});
                let (reasoning, content) = stream
                    .feed(format!("data: {chunk}\n\n").as_bytes())
                    .unwrap();
                shown.0 += &reasoning;
                shown.1 += &content;
            }
            (shown.0, shown.1, stream.finish()["content"].clone())
        };
        assert_eq!(
            reply(&[
                "The",
                " user asks 2+2. No tool needed.",
                "</think>",
                "Four."
            ]),
            (
                "The user asks 2+2. No tool needed.".into(),
                "Four.".into(),
                json!("Four.")
            )
        );
        let real = "The user guide is in Help.";
        assert_eq!(reply(&["The user", " guide is in Help."]).2, json!(real));
        let tag = "The </think> tag ends reasoning.";
        assert_eq!(reply(&[tag]).1, tag);
    }

    #[test]
    fn an_online_failure_keeps_the_providers_reason() {
        let own = json!({"code": "ai-off", "message": "Local AI is off on\nthis server."});
        for (status, error, code) in [
            (403, own, "provider-refused:Local AI is off on this server."),
            (
                400,
                json!({"type": "exceed_context_size_error", "message": "too many tokens"}),
                PROVIDER_CONTEXT_LIMIT,
            ),
            (
                503,
                json!("selected provider unavailable"),
                PROVIDER_UNAVAILABLE,
            ),
            (500, Value::Null, PROVIDER_UNAVAILABLE),
        ] {
            assert_eq!(online_failure(Some(status), &error), code);
        }
    }

    #[test]
    fn a_stream_assembles_text_and_tool_call_fragments() {
        let mut stream = Assembler::default();
        let chunk = |delta: Value| format!("data: {}\n\n", json!({"choices": [{"delta": delta}]}));
        let first = chunk(json!({"role": "assistant", "reasoning_content": "think"}))
            + &chunk(json!({"content": "Hi"}));
        let (split_at, rest) = first.split_at(first.len() - 5);
        assert_eq!(
            stream.feed(split_at.as_bytes()).unwrap(),
            ("think".to_owned(), String::new())
        );
        assert_eq!(
            stream.feed(rest.as_bytes()).unwrap(),
            (String::new(), "Hi".to_owned())
        );
        let calls = chunk(
            json!({"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "file_read", "arguments": "{\"pa"}}]}),
        ) + &chunk(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "th\":\"a\"}"}}]}),
        ) + "data: [DONE]\n\n";
        assert!(!stream.done);
        stream.feed(calls.as_bytes()).unwrap();
        assert!(stream.done);
        assert_eq!(
            stream.finish(),
            json!({"role": "assistant", "content": "Hi", "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "file_read", "arguments": "{\"path\":\"a\"}"}}]})
        );
        let mut skipping = Assembler::default();
        let gap = chunk(json!({"tool_calls": [{"index": 1, "id": "c2"}]}));
        assert!(skipping.feed(gap.as_bytes()).is_err());
    }

    #[tokio::test]
    async fn only_silence_ends_work_that_keeps_answering() {
        let step = Duration::from_millis(40);
        for (parts, pause, finished) in [(6, step / 2, true), (1, step * 5, false)] {
            let heard = std::cell::Cell::new(tokio::time::Instant::now());
            let work = async {
                for _ in 0..parts {
                    tokio::time::sleep(pause).await;
                    heard.set(tokio::time::Instant::now());
                }
            };
            let done = unless_silent(step * 2, || heard.get(), Box::pin(work)).await;
            assert_eq!(done.is_some(), finished);
        }
    }

    #[tokio::test]
    async fn hostile_framing_is_refused_without_unbounded_buffering() {
        let endless = vec![b'a'; 64 * 1024];
        assert!(read_head(&mut BufReader::new(&endless[..])).await.is_err());
        let overflow = b"1\r\na\r\nffffffffffffffff\r\n".to_vec();
        assert!(
            read_body(&mut BufReader::new(&overflow[..]), &chunked(), 1024)
                .await
                .is_err()
        );
        let ok = b"3\r\nabc\r\n0\r\n\r\n".to_vec();
        assert_eq!(
            read_body(&mut BufReader::new(&ok[..]), &chunked(), 1024)
                .await
                .unwrap(),
            b"abc"
        );
    }
}
