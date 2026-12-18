// SPDX-License-Identifier: MIT
//! Desktop Control pins the listening process before it sends an attachment.
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Command;
use std::time::Duration;

#[tokio::test(flavor = "current_thread")]
async fn cold_and_warm_connections_identify_the_harness() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = root.join("config.json");
    let socket = root.join("service.sock");
    let state = root.join("state");
    std::fs::create_dir(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        &config,
        serde_json::json!({"gateway_socket":root.join("gateway/service.sock")}).to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    let binary = env!("CARGO_BIN_EXE_enzimos-agent-harness");
    let mut child = Command::new(binary)
        .arg("--config")
        .arg(config)
        .arg("--state")
        .arg(state)
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut peers = Vec::new();
        for _ in 0..2 {
            let client = tokio::net::UnixStream::connect(&socket).await?;
            let pid = client.peer_cred()?.pid().unwrap();
            let exe = std::fs::metadata(format!("/proc/{pid}/exe"))?;
            peers.push((pid as u32, exe.dev(), exe.ino()));
        }
        Ok::<_, std::io::Error>(peers)
    })
    .await;
    let _ = child.kill();
    child.wait().unwrap();
    let expected = std::fs::metadata(binary).unwrap();
    assert_eq!(
        result.unwrap().unwrap(),
        vec![(child.id(), expected.dev(), expected.ino()); 2]
    );
}
