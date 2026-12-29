// SPDX-License-Identifier: MIT
//! enzimos-agent-harness --config FILE --socket PATH --state DIR
//! enzimos-agent-harness --prepare CONFIG GATEWAY-SOCKET
use enzimos_agent_harness::service::{Service, bind, config_file, prepare};
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if let [flag, socket] = args.as_slice()
        && flag == "--mcp-bridge"
    {
        return bridge(std::path::Path::new(socket));
    }
    if let [flag, config, gateway] = args.as_slice()
        && flag == "--prepare"
    {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return ExitCode::FAILURE;
        };
        let work = prepare(config.as_ref(), gateway.as_ref());
        // A service that is not ready yet is asked again at the next run.
        let _ = tokio::task::LocalSet::new().block_on(&runtime, work);
        return ExitCode::SUCCESS;
    }
    let (mut config, mut socket, mut state) = (None, None, None);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().map(PathBuf::from);
        match flag.as_str() {
            "--config" => config = value,
            "--socket" => socket = value,
            "--state" => state = value,
            _ => return usage(),
        }
    }
    let (Some(config_path), Some(socket), Some(state)) = (config, socket, state) else {
        return usage();
    };
    let config = match config_file(&config_path) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("agent harness: {}", error.0);
            return ExitCode::FAILURE;
        }
    };
    let absolute = |p: &std::path::Path| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut protected = vec![
        absolute(&config_path),
        absolute(socket.parent().unwrap_or(&socket)),
    ];
    if let Some(gateway) = config["gateway_socket"]
        .as_str()
        .and_then(|g| std::path::Path::new(g).parent())
    {
        protected.push(absolute(gateway));
    }
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, async move {
        let listener = match bind(&socket) {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("agent harness: {}", error.0);
                return ExitCode::FAILURE;
            }
        };
        let service = match Service::new(config, &state, None, &protected) {
            Ok(service) => {
                service.watch_config(&config_path);
                if let Some(folder) = socket.parent() {
                    service.set_runtime_folder(&absolute(folder));
                }
                service
            }
            Err(error) => {
                let _ = std::fs::remove_file(&socket);
                eprintln!("agent harness: {}", error.0);
                return ExitCode::FAILURE;
            }
        };
        let (Ok(mut term), Ok(mut int)) = (
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()),
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()),
        ) else {
            return ExitCode::FAILURE;
        };
        tokio::select! {
            () = service.clone().serve(listener) => {}
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        service.close();
        let _ = std::fs::remove_file(&socket);
        ExitCode::SUCCESS
    })
}

/// Serves an agent program's MCP client from its chat's session.
fn bridge(socket: &std::path::Path) -> ExitCode {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    let done = runtime.block_on(enzimos_agent_harness::agents::relay(socket));
    // A blocked read of standard input must not hold the exit.
    runtime.shutdown_background();
    if done.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: enzimos-agent-harness --config FILE --socket PATH --state DIR\n       enzimos-agent-harness --prepare CONFIG GATEWAY-SOCKET"
    );
    ExitCode::from(2)
}
