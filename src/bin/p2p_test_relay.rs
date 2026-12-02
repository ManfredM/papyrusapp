//! REQ-PAP-011 / issue #1004: a loopback iroh relay for the offline system
//! suite. Plain HTTP on 127.0.0.1 with an ephemeral port; prints its relay URL
//! as the first stdout line and runs until stdin closes or it is signalled, so
//! it can never outlive the harness that started it.
use std::io::Read;
use std::net::Ipv4Addr;

use iroh_relay::server::{RelayConfig, Server, ServerConfig};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await?;
    let address = server
        .http_addr()
        .ok_or_else(|| anyhow::anyhow!("the relay has no HTTP address"))?;
    println!("http://{address}");
    let stdin_closed = tokio::task::spawn_blocking(|| {
        let mut sink = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut sink);
    });
    tokio::select! {
        _ = stdin_closed => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    server.shutdown().await?;
    Ok(())
}
