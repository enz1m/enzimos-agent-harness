// SPDX-License-Identifier: MIT
//! Text recognition by the on-device AI service, which reads small text a picture model cannot.
use crate::runtime;
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    io::{Seek, Write},
    os::fd::AsFd,
    time::Duration,
};
use zbus::{
    Connection, Proxy,
    zvariant::{Fd, OwnedObjectPath, OwnedValue, Value as Variant},
};

const SERVICE: &str = "dev.enzim.AI1";
const PATH: &str = "/dev/enzim/AI1";

/// The text in a PNG or JPEG, at most `limit` bytes. `None` when there is none, or when the
/// service or its model is missing, busy or off.
pub(crate) async fn text(picture: Vec<u8>, limit: usize) -> Option<String> {
    let text = tokio::time::timeout(Duration::from_secs(20), recognize(picture))
        .await
        .ok()??;
    let text = text.trim();
    (!text.is_empty()).then(|| text[..text.floor_char_boundary(limit)].to_owned())
}

/// The request ends with its connection, so a stopped turn stops it too.
async fn recognize(picture: Vec<u8>) -> Option<String> {
    let mut file = tempfile::tempfile().ok()?;
    file.write_all(&picture).ok()?;
    file.rewind().ok()?;
    let connection = Connection::session().await.ok()?;
    let token = runtime::token();
    let sender = connection
        .unique_name()?
        .trim_start_matches(':')
        .replace('.', "_");
    let path = format!("{PATH}/request/{sender}/{token}");
    let request = Proxy::new(&connection, SERVICE, path, "dev.enzim.AI1.Request")
        .await
        .ok()?;
    let mut response = request.receive_signal("Response").await.ok()?;
    let options = HashMap::from([("handle_token", Variant::from(token))]);
    let _: OwnedObjectPath = Proxy::new(&connection, SERVICE, PATH, "dev.enzim.AI1.OCR")
        .await
        .ok()?
        .call("Recognize", &(Fd::from(file.as_fd()), options))
        .await
        .ok()?;
    let message = response.next().await?;
    let (code, mut results): (u32, HashMap<String, OwnedValue>) =
        message.body().deserialize().ok()?;
    (code == 0)
        .then(|| results.remove("text")?.try_into().ok())
        .flatten()
}
