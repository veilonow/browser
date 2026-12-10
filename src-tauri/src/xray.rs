//! VLESS proxies (Veilo connections) via a bundled Xray-core sidecar (MPL-2.0).
//! The engine only speaks HTTP/SOCKS5, so each VLESS profile gets a local SOCKS5 inbound.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Stdio;

pub const XRAY_VERSION: &str = "v26.11.9";

struct XrayArchive {
    file: &'static str,
    sha256: &'static str,
    exe: &'static str,
}

fn host_archive() -> Option<XrayArchive> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Some(XrayArchive {
        file: "Xray-windows-64.zip",
        sha256: "1262522266337b824f07beb8e1375786b437683b3890105469088f8e17e0a69d",
        exe: "xray.exe",
    });
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some(XrayArchive {
        file: "Xray-linux-64.zip",
        sha256: "b651f7e1d9966ee2c1b1ee1bf8b52c72771824d3065dce96bbc8bcc19ed95f82",
        exe: "xray",
    });
    #[allow(unreachable_code)]
    None
}

fn install_dir() -> Result<PathBuf> {
    Ok(crate::runtime::runtime_dir()?.join("xray").join(XRAY_VERSION))
}

/// Path to the xray binary, downloading and verifying it on first use.
pub async fn ensure_installed() -> Result<PathBuf> {
    let a = host_archive().context("Veilo connections are not supported on this platform yet")?;
    let dir = install_dir()?;
    let exe = dir.join(a.exe);
    if exe.exists() {
        return Ok(exe);
    }
    let url = format!(
        "https://github.com/XTLS/Xray-core/releases/download/{XRAY_VERSION}/{}",
        a.file
    );
    let bytes = reqwest::Client::builder()
        .user_agent("veilo-browser")
        .build()?
        .get(&url)
        .send()
        .await?
        .error_for_status()
        .with_context(|| format!("download {url}"))?
        .bytes()
        .await?;
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if digest != a.sha256 {
        bail!("Xray download failed verification (sha256 {digest})");
    }
    let staging = dir.with_extension("part");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    zip::ZipArchive::new(std::io::Cursor::new(bytes))?.extract(&staging)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(staging.join(a.exe), std::fs::Permissions::from_mode(0o755))?;
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&staging, &dir).context("move Xray into place")?;
    Ok(exe)
}

/// Display name from a share link's #fragment, percent-decoded.
pub fn link_name(link: &str) -> String {
    link.split_once('#')
        .map(|(_, f)| {
            url::form_urlencoded::parse(format!("n={}", f.replace('+', "%2B")).as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

/// Xray outbound for a `vless://uuid@host:port?params#name` share link.
pub fn vless_outbound(link: &str) -> Result<Value> {
    let u = url::Url::parse(link.trim()).context("not a valid VLESS link")?;
    if u.scheme() != "vless" {
        bail!("only vless:// links are supported");
    }
    let id = u.username();
    if id.is_empty() {
        bail!("VLESS link has no user id");
    }
    let host = u.host_str().context("VLESS link has no host")?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = u.port().context("VLESS link has no port")?;
    let q: Map<String, Value> = u
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
        .collect();
    let p = |k: &str| q.get(k).and_then(Value::as_str).unwrap_or("").to_string();

    let mut user = json!({ "id": id, "encryption": if p("encryption").is_empty() { "none".into() } else { p("encryption") } });
    if !p("flow").is_empty() {
        user["flow"] = json!(p("flow"));
    }
    let network = if p("type").is_empty() { "tcp".to_string() } else { p("type") };
    let security = if p("security").is_empty() { "none".to_string() } else { p("security") };
    let mut stream = json!({ "network": network, "security": security });

    match security.as_str() {
        "reality" => {
            stream["realitySettings"] = json!({
                "serverName": p("sni"),
                "fingerprint": if p("fp").is_empty() { "chrome".into() } else { p("fp") },
                "publicKey": p("pbk"),
                "shortId": p("sid"),
                "spiderX": p("spx"),
            });
        }
        "tls" => {
            let mut tls = json!({
                "serverName": if p("sni").is_empty() { host.to_string() } else { p("sni") },
                "fingerprint": if p("fp").is_empty() { "chrome".into() } else { p("fp") },
            });
            if !p("alpn").is_empty() {
                tls["alpn"] = json!(p("alpn").split(',').collect::<Vec<_>>());
            }
            stream["tlsSettings"] = tls;
        }
        "none" => {}
        other => bail!("unsupported VLESS security \"{other}\""),
    }

    let path_host = || json!({ "path": if p("path").is_empty() { "/".into() } else { p("path") }, "host": p("host") });
    match network.as_str() {
        "tcp" | "raw" => {}
        "ws" => stream["wsSettings"] = path_host(),
        "httpupgrade" => stream["httpupgradeSettings"] = path_host(),
        "xhttp" | "splithttp" => {
            let mut x = path_host();
            if !p("mode").is_empty() {
                x["mode"] = json!(p("mode"));
            }
            stream["xhttpSettings"] = x;
        }
        "grpc" => {
            stream["grpcSettings"] = json!({
                "serviceName": p("serviceName"),
                "multiMode": p("mode") == "multi",
            });
        }
        other => bail!("unsupported VLESS transport \"{other}\""),
    }

    Ok(json!({
        "protocol": "vless",
        "settings": { "vnext": [{ "address": host, "port": port, "users": [user] }] },
        "streamSettings": stream,
    }))
}

/// Full Xray config: no-auth SOCKS5 on 127.0.0.1:port, TCP only, out through the link.
pub fn client_config(link: &str, port: u16) -> Result<Value> {
    Ok(json!({
        "log": { "loglevel": "warning" },
        "inbounds": [{
            "listen": "127.0.0.1",
            "port": port,
            "protocol": "socks",
            "settings": { "auth": "noauth", "udp": false },
        }],
        "outbounds": [vless_outbound(link)?],
    }))
}

/// Xray outbound for any saved proxy: VLESS links, or SOCKS5/HTTP(S) with optional login.
pub fn proxy_outbound(p: &crate::proxy::ProxyEntry) -> Result<Value> {
    use crate::proxy::ProxyKind;
    if p.kind == ProxyKind::Vless {
        return vless_outbound(&p.link);
    }
    let mut server = json!({ "address": p.host, "port": p.port });
    if !p.username.is_empty() || !p.password.is_empty() {
        server["users"] = json!([{ "user": p.username, "pass": p.password }]);
    }
    Ok(match p.kind {
        ProxyKind::Socks5 => json!({ "protocol": "socks", "settings": { "servers": [server] } }),
        ProxyKind::Http => json!({ "protocol": "http", "settings": { "servers": [server] } }),
        ProxyKind::Https => json!({
            "protocol": "http", "settings": { "servers": [server] },
            "streamSettings": { "security": "tls", "tlsSettings": { "serverName": p.host } },
        }),
        ProxyKind::Vless => unreachable!(),
    })
}

/// No-auth HTTP proxy on `listen`:port in front of `p`, for Android's system proxy setting.
pub fn http_front_config(p: &crate::proxy::ProxyEntry, listen: &str, port: u16) -> Result<Value> {
    Ok(json!({
        "log": { "loglevel": "warning" },
        "inbounds": [{ "listen": listen, "port": port, "protocol": "http", "settings": {} }],
        "outbounds": [proxy_outbound(p)?],
    }))
}

/// Running Xray for one profile or test; the child is killed when this drops.
pub struct XrayTunnel {
    pub addr: SocketAddr,
    _child: tokio::process::Child,
    _config: tempfile::TempPath,
}

pub async fn start(link: &str) -> Result<XrayTunnel> {
    let port = free_port()?;
    run(client_config(link, port)?, port).await
}

/// HTTP front for a saved proxy (see `http_front_config`), on a free local port.
pub async fn start_http_front(p: &crate::proxy::ProxyEntry) -> Result<XrayTunnel> {
    let port = free_port()?;
    run(http_front_config(p, "127.0.0.1", port)?, port).await
}

fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

async fn run(cfg: Value, port: u16) -> Result<XrayTunnel> {
    let exe = ensure_installed().await?;
    let mut file = tempfile::Builder::new().prefix("veilo-xray-").suffix(".json").tempfile()?;
    std::io::Write::write_all(&mut file, serde_json::to_string(&cfg)?.as_bytes())?;
    let path = file.into_temp_path();

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.arg("run").arg("-c").arg(&*path);
    cmd.current_dir(exe.parent().unwrap_or(std::path::Path::new(".")));
    cmd.stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    let mut child = cmd.spawn().context("start Xray")?;

    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return Ok(XrayTunnel { addr, _child: child, _config: path });
        }
        if let Some(status) = child.try_wait()? {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                use tokio::io::AsyncReadExt;
                let _ = e.read_to_string(&mut err).await;
            }
            bail!("Xray exited ({status}): {}", err.lines().last().unwrap_or("").trim());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    bail!("Xray did not open its local port in time")
}

#[cfg(test)]
mod tests {
    use super::*;

    const REALITY: &str = "vless://5f0c0f6e-1111-4c7a-9d0e-2a1b3c4d5e6f@vpn.example.com:443?type=tcp&security=reality&pbk=Xk2pubkey&fp=chrome&sni=www.microsoft.com&sid=6ba85179&spx=%2F&flow=xtls-rprx-vision#Veilo%20%F0%9F%87%A9%F0%9F%87%AA%20Germany";

    fn entry(kind: crate::proxy::ProxyKind, user: &str) -> crate::proxy::ProxyEntry {
        crate::proxy::ProxyEntry {
            id: "p1".into(), name: "x".into(), kind, host: "1.2.3.4".into(), port: 1080,
            username: user.into(), password: if user.is_empty() { String::new() } else { "pw".into() },
            country: String::new(), notes: String::new(), link: String::new(),
        }
    }

    #[test]
    fn http_front_carries_the_proxy_login_to_xray() {
        use crate::proxy::ProxyKind;
        let c = http_front_config(&entry(ProxyKind::Socks5, "bob"), "127.0.0.1", 4100).unwrap();
        assert_eq!(c["inbounds"][0], json!({ "listen": "127.0.0.1", "port": 4100, "protocol": "http", "settings": {} }));
        assert_eq!(c["outbounds"][0], json!({ "protocol": "socks", "settings": { "servers": [
            { "address": "1.2.3.4", "port": 1080, "users": [{ "user": "bob", "pass": "pw" }] }] } }));
        let h = proxy_outbound(&entry(ProxyKind::Http, "")).unwrap();
        assert_eq!(h, json!({ "protocol": "http", "settings": { "servers": [{ "address": "1.2.3.4", "port": 1080 }] } }));
        let s = proxy_outbound(&entry(ProxyKind::Https, "")).unwrap();
        assert_eq!(s["streamSettings"]["security"], "tls");
        let mut v = entry(ProxyKind::Vless, "");
        v.link = REALITY.into();
        assert_eq!(proxy_outbound(&v).unwrap()["protocol"], "vless");
    }

    #[test]
    fn reality_link_maps_to_vless_outbound() {
        let o = vless_outbound(REALITY).unwrap();
        assert_eq!(
            o,
            json!({
                "protocol": "vless",
                "settings": { "vnext": [{ "address": "vpn.example.com", "port": 443, "users": [{
                    "id": "5f0c0f6e-1111-4c7a-9d0e-2a1b3c4d5e6f", "encryption": "none", "flow": "xtls-rprx-vision"
                }]}]},
                "streamSettings": {
                    "network": "tcp", "security": "reality",
                    "realitySettings": {
                        "serverName": "www.microsoft.com", "fingerprint": "chrome",
                        "publicKey": "Xk2pubkey", "shortId": "6ba85179", "spiderX": "/"
                    }
                }
            })
        );
        assert_eq!(link_name(REALITY), "Veilo 🇩🇪 Germany");
    }

    #[test]
    fn ws_tls_link_and_ipv6_host() {
        let o = vless_outbound("vless://id1@[2001:db8::1]:8443?type=ws&security=tls&path=%2Fws&host=cdn.example.com&alpn=h2,http%2F1.1").unwrap();
        assert_eq!(o["settings"]["vnext"][0]["address"], "2001:db8::1");
        assert_eq!(o["streamSettings"]["wsSettings"], json!({ "path": "/ws", "host": "cdn.example.com" }));
        assert_eq!(
            o["streamSettings"]["tlsSettings"],
            json!({ "serverName": "2001:db8::1", "fingerprint": "chrome", "alpn": ["h2", "http/1.1"] })
        );
        assert!(o["settings"]["vnext"][0]["users"][0].get("flow").is_none());
    }

    #[test]
    fn unsupported_links_are_rejected_with_reason() {
        let e = vless_outbound("vmess://abc").unwrap_err();
        assert_eq!(e.to_string(), "only vless:// links are supported");
        let e = vless_outbound("vless://id@h:1?type=kcp").unwrap_err();
        assert_eq!(e.to_string(), "unsupported VLESS transport \"kcp\"");
    }

    /// Downloads Xray and runs a real VLESS server + client: cargo test --lib -- --ignored xray_e2e
    #[tokio::test]
    #[ignore]
    async fn xray_e2e_tunnel_reaches_target_through_vless_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let exe = ensure_installed().await.unwrap();
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tport = target.local_addr().unwrap().port();
        tokio::spawn(async move {
            // VLESS dials only once the client sends, so the target answers a ping.
            let (mut s, _) = target.accept().await.unwrap();
            let mut ping = [0u8; 4];
            s.read_exact(&mut ping).await.unwrap();
            s.write_all(b"hello-through-vless").await.unwrap();
        });
        let sport = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let uuid = "5f0c0f6e-1111-4c7a-9d0e-2a1b3c4d5e6f";
        let server = json!({
            "inbounds": [{ "listen": "127.0.0.1", "port": sport, "protocol": "vless",
                "settings": { "clients": [{ "id": uuid }], "decryption": "none" } }],
            // Freedom blocks private targets behind a VLESS inbound unless allowed.
            "outbounds": [{ "protocol": "freedom", "settings": { "finalRules": [{ "action": "allow" }] } }]
        });
        let cfg = tempfile::Builder::new().suffix(".json").tempfile().unwrap();
        std::fs::write(cfg.path(), server.to_string()).unwrap();
        let _srv = tokio::process::Command::new(&exe).arg("run").arg("-c").arg(cfg.path())
            .stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;

        let t = start(&format!("vless://{uuid}@127.0.0.1:{sport}?type=tcp&security=none#t")).await.unwrap();
        let mut c = tokio::net::TcpStream::connect(t.addr).await.unwrap();
        c.write_all(&[5, 1, 0]).await.unwrap();
        let mut b = [0u8; 2];
        c.read_exact(&mut b).await.unwrap();
        let mut req = vec![5, 1, 0, 1, 127, 0, 0, 1];
        req.extend_from_slice(&tport.to_be_bytes());
        c.write_all(&req).await.unwrap();
        let mut rep = [0u8; 10];
        c.read_exact(&mut rep).await.unwrap();
        assert_eq!(rep[1], 0);
        c.write_all(b"ping").await.unwrap();
        let mut body = [0u8; 19];
        c.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"hello-through-vless");
    }
}
