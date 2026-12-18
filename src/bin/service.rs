// SPDX-License-Identifier: MIT
//! enzimos-agent-harness --config FILE --socket PATH --state DIR
use enzimos_agent_harness::service::{Service, bind, config_file};
use std::{path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let mut listeners = listenfd::ListenFd::from_env();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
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
        let activated = listeners.len() != 0;
        let listener = if activated {
            let Ok(Some(listener)) = listeners.take_unix_listener(0) else {
                return ExitCode::FAILURE;
            };
            if listeners.len() != 1
                || listener.local_addr().ok().as_ref().and_then(|a| a.as_pathname()) != Some(&socket)
                || listener.set_nonblocking(true).is_err()
            {
                return ExitCode::FAILURE;
            }
            let Ok(listener) = tokio::net::UnixListener::from_std(listener) else {
                return ExitCode::FAILURE;
            };
            listener
        } else {
            match bind(&socket) {
                Ok(listener) => listener,
                Err(error) => {
                    eprintln!("agent harness: {}", error.0);
                    return ExitCode::FAILURE;
                }
            }
        };
        let service = match Service::new(config, &state, None, &protected) {
            Ok(service) => {
                service.watch_config(&config_path);
                service
            }
            Err(error) => {
                if !activated {
                    let _ = std::fs::remove_file(&socket);
                }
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
        let timeout = activated.then_some(std::time::Duration::from_secs(120));
        tokio::select! {
            () = service.clone().serve_until_idle(listener, timeout) => {}
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        service.close();
        if !activated {
            let _ = std::fs::remove_file(&socket);
        }
        ExitCode::SUCCESS
    })
}

fn usage() -> ExitCode {
    eprintln!("usage: enzimos-agent-harness --config FILE --socket PATH --state DIR");
    ExitCode::from(2)
}
