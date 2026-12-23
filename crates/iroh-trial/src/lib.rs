//! Trial: does iroh build and connect on Android? The app echoes what another
//! device sends it; `examples/ping.rs` is the other device.

use iroh::endpoint::{presets, Connection};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ALPN: &[u8] = b"duly-noted/trial/0";
const MAX_BYTES: usize = 1000;

/// Echo to any device that connects, for as long as the router is kept.
pub async fn serve() -> Result<Router> {
    let endpoint = Endpoint::bind(presets::N0).await?;
    let router = Router::builder(endpoint).accept(ALPN, Echo).spawn();
    router.endpoint().online().await;
    tracing::info!("iroh trial: online as {}", router.endpoint().id());
    Ok(router)
}

/// Send `text` to the device `id` and return its echo.
pub async fn ping(id: EndpointId, text: &str) -> Result<String> {
    let endpoint = Endpoint::bind(presets::N0).await?;
    let connection = endpoint.connect(id, ALPN).await?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send.write_all(text.as_bytes()).await?;
    send.finish()?;
    let echo = recv.read_to_end(MAX_BYTES).await?;
    connection.close(0u32.into(), b"done");
    endpoint.close().await;
    Ok(String::from_utf8(echo)?)
}

#[derive(Debug, Clone)]
struct Echo;

impl ProtocolHandler for Echo {
    async fn accept(&self, connection: Connection) -> std::result::Result<(), AcceptError> {
        tracing::info!("iroh trial: connection from {}", connection.remote_id());
        let (mut send, mut recv) = connection.accept_bi().await?;
        let bytes = tokio::io::copy(&mut recv, &mut send).await?;
        send.finish()?;
        connection.closed().await;
        tracing::info!("iroh trial: echoed {bytes} bytes");
        Ok(())
    }
}
