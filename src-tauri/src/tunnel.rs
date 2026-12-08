//! Local front for a profile's proxy: the engine's --proxy-server takes only a plain
//! HTTP/SOCKS5 address, so authenticated proxies and VLESS links get a local listener.

use crate::proxy::{ProxyEntry, ProxyKind};
use anyhow::Result;
use std::net::SocketAddr;

/// Keeps the local listener alive; dropping it stops the relay or Xray process.
#[allow(dead_code)] // held only for its Drop
pub enum Tunnel {
    Relay(crate::relay::Relay),
    Xray(crate::xray::XrayTunnel),
}

/// A no-auth SOCKS5 entry for a local listener.
pub fn local_socks(addr: SocketAddr) -> ProxyEntry {
    ProxyEntry {
        id: String::new(),
        name: "local".into(),
        kind: ProxyKind::Socks5,
        host: addr.ip().to_string(),
        port: addr.port(),
        username: String::new(),
        password: String::new(),
        country: String::new(),
        notes: String::new(),
        link: String::new(),
    }
}

/// The address the engine should use for `p`, plus the tunnel that must outlive the browser.
pub async fn open(p: &ProxyEntry) -> Result<(ProxyEntry, Option<Tunnel>)> {
    if p.kind == ProxyKind::Vless {
        let t = crate::xray::start(&p.link).await?;
        return Ok((local_socks(t.addr), Some(Tunnel::Xray(t))));
    }
    if crate::relay::needs_relay(p) {
        let r = crate::relay::start(p.clone()).await?;
        return Ok((local_socks(r.addr), Some(Tunnel::Relay(r))));
    }
    Ok((p.clone(), None))
}
