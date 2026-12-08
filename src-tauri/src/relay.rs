//! Local proxy relay. The engine's --proxy-server cannot carry a username and password,
//! so authenticated upstreams are fronted by a no-auth SOCKS5 listener on 127.0.0.1.

use crate::proxy::{ProxyEntry, ProxyKind};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Running relay; dropping it stops the listener and every open tunnel.
pub struct Relay {
    pub addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn needs_relay(p: &ProxyEntry) -> bool {
    !p.username.is_empty() || !p.password.is_empty()
}

pub async fn start(upstream: ProxyEntry) -> Result<Relay> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind local proxy relay")?;
    let addr = listener.local_addr()?;
    let upstream = Arc::new(upstream);
    let task = tokio::spawn(async move {
        let mut tunnels = tokio::task::JoinSet::new();
        while let Ok((client, _)) = listener.accept().await {
            let upstream = upstream.clone();
            tunnels.spawn(async move {
                if let Err(e) = serve(client, &upstream).await {
                    eprintln!("[relay] tunnel closed: {e}");
                }
            });
        }
    });
    Ok(Relay { addr, task })
}

/// SOCKS5 target exactly as the client sent it: ATYP, address bytes, port.
struct Target {
    atyp: u8,
    addr: Vec<u8>,
    port: u16,
}

impl Target {
    fn host(&self) -> String {
        match self.atyp {
            0x01 => std::net::Ipv4Addr::new(self.addr[0], self.addr[1], self.addr[2], self.addr[3])
                .to_string(),
            0x04 => {
                let octets: [u8; 16] = self.addr[..16].try_into().unwrap_or([0; 16]);
                format!("[{}]", std::net::Ipv6Addr::from(octets))
            }
            _ => String::from_utf8_lossy(&self.addr).into_owned(),
        }
    }
}

async fn serve(mut client: TcpStream, upstream: &ProxyEntry) -> Result<()> {
    let target = accept_socks5(&mut client).await?;
    let mut remote = match dial(upstream, &target).await {
        Ok(s) => s,
        Err(e) => {
            // 0x05 = connection refused; the browser shows a proxy error page.
            let _ = client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
            return Err(e);
        }
    };
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    tokio::io::copy_bidirectional(&mut client, &mut remote).await?;
    Ok(())
}

async fn accept_socks5(client: &mut TcpStream) -> Result<Target> {
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != 5 {
        bail!("not a SOCKS5 client");
    }
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        client.write_all(&[5, 0xff]).await?;
        bail!("client offered no no-auth method");
    }
    client.write_all(&[5, 0]).await?;

    let mut req = [0u8; 4];
    client.read_exact(&mut req).await?;
    // Read the whole request before any reply: closing with unread bytes sends a
    // TCP reset, and Windows then drops the reply we already wrote.
    let addr = read_addr(client, req[3]).await?;
    let port = client.read_u16().await?;
    if req[1] != 1 {
        // Only CONNECT: UDP stays off so nothing can leave outside the proxy.
        client.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        bail!("unsupported SOCKS5 command {}", req[1]);
    }
    Ok(Target { atyp: req[3], addr, port })
}

/// Address bytes for an ATYP; for domains this is the name without its length byte.
async fn read_addr(s: &mut TcpStream, atyp: u8) -> Result<Vec<u8>> {
    let len = match atyp {
        0x01 => 4,
        0x04 => 16,
        0x03 => s.read_u8().await? as usize,
        other => bail!("bad SOCKS5 address type {other}"),
    };
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn dial(up: &ProxyEntry, target: &Target) -> Result<TcpStream> {
    let mut s = TcpStream::connect((up.host.as_str(), up.port))
        .await
        .with_context(|| format!("connect upstream proxy {}:{}", up.host, up.port))?;
    s.set_nodelay(true)?;
    match up.kind {
        ProxyKind::Socks5 => socks5_connect(&mut s, up, target).await?,
        ProxyKind::Http | ProxyKind::Https => http_connect(&mut s, up, target).await?,
        ProxyKind::Vless => bail!("VLESS links go through Xray, not the relay"),
    }
    Ok(s)
}

async fn socks5_connect(s: &mut TcpStream, up: &ProxyEntry, t: &Target) -> Result<()> {
    s.write_all(&[5, 1, 2]).await?;
    let mut sel = [0u8; 2];
    s.read_exact(&mut sel).await?;
    match sel[1] {
        2 => {
            let (u, p) = (up.username.as_bytes(), up.password.as_bytes());
            if u.len() > 255 || p.len() > 255 {
                bail!("proxy username or password longer than 255 bytes");
            }
            let mut auth = vec![1, u.len() as u8];
            auth.extend_from_slice(u);
            auth.push(p.len() as u8);
            auth.extend_from_slice(p);
            s.write_all(&auth).await?;
            let mut res = [0u8; 2];
            s.read_exact(&mut res).await?;
            if res[1] != 0 {
                bail!("upstream SOCKS5 proxy rejected the username/password");
            }
        }
        0 => {}
        _ => bail!("upstream SOCKS5 proxy accepts no usable auth method"),
    }

    let mut req = vec![5, 1, 0, t.atyp];
    if t.atyp == 0x03 {
        req.push(t.addr.len() as u8);
    }
    req.extend_from_slice(&t.addr);
    req.extend_from_slice(&t.port.to_be_bytes());
    s.write_all(&req).await?;

    let mut rep = [0u8; 4];
    s.read_exact(&mut rep).await?;
    if rep[1] != 0 {
        bail!("upstream SOCKS5 CONNECT failed (code {})", rep[1]);
    }
    read_addr(s, rep[3]).await?;
    s.read_u16().await?;
    Ok(())
}

async fn http_connect(s: &mut TcpStream, up: &ProxyEntry, t: &Target) -> Result<()> {
    let authority = format!("{}:{}", t.host(), t.port);
    let creds = base64::engine::general_purpose::STANDARD
        .encode(format!("{}:{}", up.username, up.password));
    let req = format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await?;

    // Read byte-wise up to the blank line so no tunnel payload is consumed.
    let mut head = Vec::with_capacity(256);
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            bail!("upstream HTTP proxy sent an oversized response header");
        }
        head.push(s.read_u8().await?);
    }
    let status_line = String::from_utf8_lossy(&head);
    let code = status_line.split_whitespace().nth(1).unwrap_or("");
    if code != "200" {
        bail!("upstream HTTP proxy answered CONNECT with {code}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: ProxyKind, port: u16) -> ProxyEntry {
        ProxyEntry {
            id: "p".into(),
            name: "p".into(),
            kind,
            host: "127.0.0.1".into(),
            port,
            username: "alice".into(),
            password: "s3cret".into(),
            country: String::new(),
            notes: String::new(),
            link: String::new(),
        }
    }

    /// Upstream SOCKS5 proxy that demands alice/s3cret, then answers the tunnel with
    /// the host it was asked for, proving auth and the target both crossed the relay.
    async fn fake_socks5_upstream() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut g = [0u8; 3];
            s.read_exact(&mut g).await.unwrap();
            assert_eq!(g, [5, 1, 2]);
            s.write_all(&[5, 2]).await.unwrap();
            let mut a = [0u8; 2];
            s.read_exact(&mut a).await.unwrap();
            let mut user = vec![0u8; a[1] as usize];
            s.read_exact(&mut user).await.unwrap();
            let plen = s.read_u8().await.unwrap();
            let mut pass = vec![0u8; plen as usize];
            s.read_exact(&mut pass).await.unwrap();
            let ok = user == b"alice" && pass == b"s3cret";
            s.write_all(&[1, if ok { 0 } else { 1 }]).await.unwrap();
            if !ok {
                return;
            }
            let mut r = [0u8; 4];
            s.read_exact(&mut r).await.unwrap();
            let host = read_addr(&mut s, r[3]).await.unwrap();
            let port = s.read_u16().await.unwrap();
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            let msg = format!("{}:{port}", String::from_utf8_lossy(&host));
            s.write_all(msg.as_bytes()).await.unwrap();
        });
        port
    }

    async fn fake_http_upstream() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(s.read_u8().await.unwrap());
            }
            let text = String::from_utf8(head).unwrap();
            // base64("alice:s3cret")
            let authed = text.contains("Proxy-Authorization: Basic YWxpY2U6czNjcmV0\r\n");
            if !authed {
                s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n").await.unwrap();
                return;
            }
            let target = text.split_whitespace().nth(1).unwrap().to_string();
            s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
            s.write_all(target.as_bytes()).await.unwrap();
        });
        port
    }

    /// Browser side: no-auth SOCKS5 CONNECT to example.com:443, returns tunnel bytes.
    async fn browser_connect(relay: &Relay) -> (u8, String) {
        let mut c = TcpStream::connect(relay.addr).await.unwrap();
        c.write_all(&[5, 1, 0]).await.unwrap();
        let mut sel = [0u8; 2];
        c.read_exact(&mut sel).await.unwrap();
        assert_eq!(sel, [5, 0]);
        let host = b"example.com";
        let mut req = vec![5, 1, 0, 3, host.len() as u8];
        req.extend_from_slice(host);
        req.extend_from_slice(&443u16.to_be_bytes());
        c.write_all(&req).await.unwrap();
        let mut rep = [0u8; 10];
        c.read_exact(&mut rep).await.unwrap();
        let mut body = String::new();
        if rep[1] == 0 {
            c.read_to_string(&mut body).await.unwrap();
        }
        (rep[1], body)
    }

    #[tokio::test]
    async fn socks5_upstream_receives_credentials_and_domain_target() {
        let up = fake_socks5_upstream().await;
        let relay = start(entry(ProxyKind::Socks5, up)).await.unwrap();
        assert_eq!(browser_connect(&relay).await, (0, "example.com:443".into()));
    }

    #[tokio::test]
    async fn http_upstream_receives_basic_auth_connect() {
        let up = fake_http_upstream().await;
        let relay = start(entry(ProxyKind::Http, up)).await.unwrap();
        assert_eq!(browser_connect(&relay).await, (0, "example.com:443".into()));
    }

    #[tokio::test]
    async fn wrong_password_surfaces_as_socks_failure() {
        let up = fake_http_upstream().await;
        let mut e = entry(ProxyKind::Http, up);
        e.password = "wrong".into();
        let relay = start(e).await.unwrap();
        assert_eq!(browser_connect(&relay).await, (5, String::new()));
    }

    #[tokio::test]
    async fn udp_associate_is_refused() {
        let relay = start(entry(ProxyKind::Socks5, 9)).await.unwrap();
        let mut c = TcpStream::connect(relay.addr).await.unwrap();
        c.write_all(&[5, 1, 0]).await.unwrap();
        let mut sel = [0u8; 2];
        c.read_exact(&mut sel).await.unwrap();
        c.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
        let mut rep = [0u8; 2];
        c.read_exact(&mut rep).await.unwrap();
        assert_eq!(rep, [5, 7]);
    }
}
