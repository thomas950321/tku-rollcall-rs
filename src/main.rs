mod auth;
mod config;
mod emis;
mod qr;
mod rollcall;
mod state;
mod tron_api;
mod web;

use anyhow::Result;
use std::net::UdpSocket;
use std::path::Path;
use std::time::Duration;
use tokio::net::TcpListener;
use tracing::info;

use crate::state::SharedState;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "tku_rollcall_rs=info".into()),
        )
        .init();

    let cfg = config::load_or_default(Path::new("config.toml"))?;
    let bind_addr = cfg.web.bind.clone();
    let state = SharedState::new(cfg);

    let bg_state = state.clone();
    tokio::spawn(async move {
        monitor_loop(bg_state).await;
    });

    let app = web::router(state);
    let listener = TcpListener::bind(&bind_addr).await?;
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(8787);
    info!("Local web console: http://127.0.0.1:{}", port);
    if let Some(lan_ip) = detect_lan_ip() {
        info!("Mobile LAN URL:    http://{}:{}", lan_ip, port);
    }

    axum::serve(listener, app).await?;
    Ok(())
}

fn detect_lan_ip() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    Some(sock.local_addr().ok()?.ip().to_string())
}

async fn monitor_loop(state: SharedState) {
    loop {
        let interval = state.poll_interval_secs().await;
        state.tick_all().await;
        tokio::time::sleep(Duration::from_secs(interval)).await;
    }
}
