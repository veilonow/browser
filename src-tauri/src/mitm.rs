//! All-apps inspection for Android phones: a transparent HTTPS proxy with Veilo's own CA.
//! The phone's iptables send TCP 443/80 here; TLS is answered with a per-host certificate
//! signed by the CA (installed in the phone's system store), and requests go on through the
//! phone's own upstream proxy. Apps that pin certificates refuse ours; their hosts are then
//! passed through untouched so the app keeps working.

use crate::traffic::{Entry, Headers, Inspector};
use tokio_rustls::rustls;
use anyhow::{anyhow, bail, Context, Result};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair, KeyUsagePurpose};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskCx, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

/// Bytes of each response body kept for the Traffic page; the app still gets all of it.
const BODY_KEEP: usize = 1024 * 1024;

// ---------- certificate authority ----------

fn ca_params() -> Result<CertificateParams> {
    let mut p = CertificateParams::new(Vec::<String>::new())?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Veilo Inspector CA");
    dn.push(DnType::OrganizationName, "Veilo");
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    p.not_before = rcgen::date_time_ymd(2025, 1, 1);
    p.not_after = rcgen::date_time_ymd(2045, 1, 1);
    p.serial_number = Some(rcgen::SerialNumber::from(vec![0x56, 0x45, 0x49, 0x4c, 0x4f]));
    Ok(p)
}

pub struct Ca {
    pub cert_pem: String,
    cert: rcgen::Certificate,
    key: KeyPair,
    leaf_key: KeyPair,
    leaves: Mutex<HashMap<String, Arc<rustls::sign::CertifiedKey>>>,
}

impl Ca {
    /// Loads the CA from `dir`, creating it the first time. Only the key is stored; the
    /// certificate is rebuilt from fixed parameters, so it matches the one on the phones.
    pub fn load_or_create(dir: &std::path::Path) -> Result<Ca> {
        std::fs::create_dir_all(dir)?;
        let key_path = dir.join("veilo-ca.key");
        let key = match std::fs::read_to_string(&key_path) {
            Ok(pem) => KeyPair::from_pem(&pem).context("read the inspector CA key")?,
            Err(_) => {
                let k = KeyPair::generate()?;
                std::fs::write(&key_path, k.serialize_pem())?;
                k
            }
        };
        let cert = ca_params()?.self_signed(&key)?;
        // ECDSA signatures differ on every build; keep the first copy, the one phones trust.
        let pem_path = dir.join("veilo-ca.pem");
        let cert_pem = match std::fs::read_to_string(&pem_path) {
            Ok(p) if p.contains("BEGIN CERTIFICATE") => p,
            _ => {
                std::fs::write(&pem_path, cert.pem())?;
                cert.pem()
            }
        };
        Ok(Ca { cert_pem, cert, key, leaf_key: KeyPair::generate()?, leaves: Mutex::new(HashMap::new()) })
    }

    /// File name Android's certificate store expects: OpenSSL's subject_hash_old plus ".0".
    pub fn android_file_name(&self) -> Result<String> {
        use rustls::pki_types::pem::PemObject;
        let der = rustls::pki_types::CertificateDer::from_pem_slice(self.cert_pem.as_bytes()).map_err(|e| anyhow!("CA PEM: {e}"))?;
        Ok(format!("{:08x}.0", subject_hash_old(&der)?))
    }

    fn leaf(&self, host: &str) -> Result<Arc<rustls::sign::CertifiedKey>> {
        if let Some(k) = self.leaves.lock().unwrap().get(host) {
            return Ok(k.clone());
        }
        let mut p = CertificateParams::new(vec![host.to_string()])?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, host);
        p.distinguished_name = dn;
        let now = time::OffsetDateTime::now_utc();
        p.not_before = now - time::Duration::days(2);
        p.not_after = now + time::Duration::days(390);
        let leaf = p.signed_by(&self.leaf_key, &self.cert, &self.key)?;
        let der_key = rustls::pki_types::PrivateKeyDer::try_from(self.leaf_key.serialize_der()).map_err(|e| anyhow!("{e}"))?;
        let signer = rustls::crypto::ring::sign::any_supported_type(&der_key)?;
        // Leaf only: the phone completes the chain from the CA in its own store.
        let ck = Arc::new(rustls::sign::CertifiedKey::new(vec![leaf.der().clone()], signer));
        self.leaves.lock().unwrap().insert(host.to_string(), ck.clone());
        Ok(ck)
    }
}

/// MD5 of the DER subject name, first four bytes read little-endian (OpenSSL's old hash).
pub fn subject_hash_old(cert_der: &[u8]) -> Result<u32> {
    use md5::{Digest, Md5};
    let (_, cert) = x509_parser::parse_x509_certificate(cert_der).map_err(|e| anyhow!("parse CA: {e}"))?;
    let d = Md5::digest(cert.subject().as_raw());
    Ok(u32::from_le_bytes([d[0], d[1], d[2], d[3]]))
}

#[derive(Debug)]
struct ByHost(Arc<Ca>);

impl rustls::server::ResolvesServerCert for ByHost {
    fn resolve(&self, hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        self.0.leaf(hello.server_name()?).ok()
    }
}

impl std::fmt::Debug for Ca {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ca")
    }
}

// ---------- ClientHello peeking ----------

/// SNI from a TLS ClientHello; Ok(None) when the record is complete but carries no name,
/// Err when more bytes are needed.
pub fn client_hello_sni(b: &[u8]) -> std::result::Result<Option<String>, ()> {
    if b.len() < 5 {
        return Err(());
    }
    if b[0] != 0x16 {
        return Ok(None);
    }
    let rec_len = u16::from_be_bytes([b[3], b[4]]) as usize;
    if b.len() < 5 + rec_len {
        return Err(());
    }
    let h = &b[5..5 + rec_len];
    let mut i = 4 + 2 + 32; // handshake header, client_version, random
    let get = |i: usize, n: usize| -> Option<&[u8]> { h.get(i..i + n) };
    let skip8 = |i: usize| -> Option<usize> { Some(i + 1 + *get(i, 1)?.first()? as usize) };
    let skip16 = |i: usize| -> Option<usize> { let l = get(i, 2)?; Some(i + 2 + u16::from_be_bytes([l[0], l[1]]) as usize) };
    let mut parse = || -> Option<Option<String>> {
        if *h.first()? != 1 {
            return Some(None);
        }
        i = skip8(i)?; // session id
        i = skip16(i)?; // cipher suites
        i = skip8(i)?; // compression
        let ext_end = skip16(i)?;
        i += 2;
        while i + 4 <= ext_end.min(h.len()) {
            let t = u16::from_be_bytes([h[i], h[i + 1]]);
            let l = u16::from_be_bytes([h[i + 2], h[i + 3]]) as usize;
            if t == 0 {
                let d = get(i + 4, l)?;
                let name_len = u16::from_be_bytes([*d.get(3)?, *d.get(4)?]) as usize;
                return Some(Some(String::from_utf8_lossy(d.get(5..5 + name_len)?).to_ascii_lowercase()));
            }
            i += 4 + l;
        }
        Some(None)
    };
    Ok(parse().flatten())
}

/// A stream that first replays bytes already read from it.
struct Prefixed<S> {
    pre: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut TaskCx<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        if self.pos < self.pre.len() {
            let n = (self.pre.len() - self.pos).min(buf.remaining());
            let start = self.pos;
            buf.put_slice(&self.pre[start..start + n]);
            self.pos += n;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut TaskCx<'_>, b: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, b)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskCx<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskCx<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

// ---------- the proxy ----------

pub enum Decision {
    Forward(Option<crate::traffic::Edit>),
    Drop,
}

pub struct Mitm {
    /// The phone's own proxy ("host:port", plain HTTP), or None to go direct.
    upstream: Option<String>,
    client: reqwest::Client,
    tls: Arc<rustls::ServerConfig>,
    pinned: Mutex<HashSet<String>>,
    pub waiters: Mutex<HashMap<u64, oneshot::Sender<Decision>>>,
    /// Roots for upgrade connections, which bypass reqwest.
    ws_roots: Arc<rustls::RootCertStore>,
    /// Test hook: this host name connects to this address instead of resolving.
    resolve_to: Option<(String, SocketAddr)>,
}

pub struct Listeners {
    pub https: SocketAddr,
    pub http: SocketAddr,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Listeners {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl Mitm {
    pub fn new(ca: Arc<Ca>, upstream: Option<String>) -> Result<Mitm> {
        Self::build(ca, upstream, None, None)
    }

    fn build(ca: Arc<Ca>, upstream: Option<String>, resolve_to: Option<(String, SocketAddr)>, extra_root: Option<Vec<u8>>) -> Result<Mitm> {
        let mut ws_roots = rustls::RootCertStore::empty();
        ws_roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut b = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(20))
            .pool_idle_timeout(std::time::Duration::from_secs(60));
        b = match &upstream {
            Some(u) => b.proxy(reqwest::Proxy::all(format!("http://{u}"))?),
            None => b.no_proxy(),
        };
        if let Some(der) = extra_root {
            b = b.add_root_certificate(reqwest::Certificate::from_der(&der)?);
            ws_roots.add(rustls::pki_types::CertificateDer::from(der))?;
        }
        if let Some((h, a)) = &resolve_to {
            b = b.resolve(h, *a);
        }
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(ByHost(ca.clone())));
        tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Mitm {
            upstream,
            client: b.build()?,
            tls: Arc::new(tls),
            pinned: Mutex::new(HashSet::new()),
            waiters: Mutex::new(HashMap::new()),
            ws_roots: Arc::new(ws_roots),
            resolve_to,
        })
    }

    /// Listens on 127.0.0.1 (the emulator reaches it as 10.0.2.2) for redirected 443 and 80.
    pub async fn listen(self: &Arc<Self>, insp: Arc<Inspector>) -> Result<Listeners> {
        let https = TcpListener::bind("127.0.0.1:0").await?;
        let http = TcpListener::bind("127.0.0.1:0").await?;
        let (ha, pa) = (https.local_addr()?, http.local_addr()?);
        let (m1, i1) = (self.clone(), insp.clone());
        let t1 = tokio::spawn(async move {
            while let Ok((s, _)) = https.accept().await {
                let (m, i) = (m1.clone(), i1.clone());
                tokio::spawn(async move { m.serve_tls(s, i).await });
            }
        });
        let (m2, i2) = (self.clone(), insp);
        let t2 = tokio::spawn(async move {
            while let Ok((s, _)) = http.accept().await {
                let (m, i) = (m2.clone(), i2.clone());
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req| {
                        let (m, i) = (m.clone(), i.clone());
                        async move { Ok::<_, std::convert::Infallible>(m.handle(req, "http", None, i).await) }
                    });
                    let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                        .serve_connection_with_upgrades(TokioIo::new(s), svc)
                        .await;
                });
            }
        });
        Ok(Listeners { https: ha, http: pa, tasks: vec![t1, t2] })
    }

    async fn serve_tls(self: Arc<Self>, mut s: TcpStream, insp: Arc<Inspector>) {
        let mut buf = Vec::with_capacity(2048);
        let sni = loop {
            let mut chunk = [0u8; 4096];
            match tokio::time::timeout(std::time::Duration::from_secs(10), s.read(&mut chunk)).await {
                Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                _ => return,
            }
            match client_hello_sni(&buf) {
                Ok(name) => break name,
                Err(()) if buf.len() < 64 * 1024 => continue,
                Err(()) => return,
            }
        };
        // Without SNI the original address is lost to the phone's DNAT; nothing to connect to.
        let Some(host) = sni else { return };
        if self.pinned.lock().unwrap().contains(&host) {
            self.pass_through(s, buf, host, insp).await;
            return;
        }
        let acceptor = tokio_rustls::TlsAcceptor::from(self.tls.clone());
        let stream = Prefixed { pre: buf, pos: 0, inner: s };
        let tls = match acceptor.accept(stream).await {
            Ok(t) => t,
            Err(e) => {
                // A client that rejects our certificate pins its own; let it through next time.
                if rejected_our_cert(&e) {
                    self.pinned.lock().unwrap().insert(host.clone());
                    insp.record_note(&format!("https://{host}/"), "CONNECT", "Pinned", "app pins its certificate; passing it through uninspected from now on");
                }
                return;
            }
        };
        let svc_host = host.clone();
        let me = self.clone();
        let svc = hyper::service::service_fn(move |req| {
            let (m, i, h) = (me.clone(), insp.clone(), svc_host.clone());
            async move { Ok::<_, std::convert::Infallible>(m.handle(req, "https", Some(h), i).await) }
        });
        let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
            .serve_connection_with_upgrades(TokioIo::new(tls), svc)
            .await;
    }

    /// A TCP connection to host:port, through the phone's upstream proxy when it has one.
    async fn connect(&self, host: &str, port: u16) -> Result<TcpStream> {
        if let Some((h, a)) = &self.resolve_to {
            if h == host {
                return Ok(TcpStream::connect(a).await?);
            }
        }
        let Some(up) = &self.upstream else {
            return Ok(TcpStream::connect((host, port)).await?);
        };
        let mut s = TcpStream::connect(up.as_str()).await.with_context(|| format!("connect to the phone's proxy {up}"))?;
        s.write_all(format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n").as_bytes()).await?;
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if s.read(&mut byte).await? == 0 || head.len() > 8192 {
                bail!("the phone's proxy closed the tunnel");
            }
            head.push(byte[0]);
        }
        let line = String::from_utf8_lossy(&head);
        if !line.split_whitespace().nth(1).is_some_and(|c| c.starts_with('2')) {
            bail!("the phone's proxy refused {host}:{port}: {}", line.lines().next().unwrap_or(""));
        }
        Ok(s)
    }

    async fn pass_through(&self, mut s: TcpStream, hello: Vec<u8>, host: String, insp: Arc<Inspector>) {
        let id = insp.record_open(&format!("https://{host}/"), "TUNNEL", "Pinned");
        let mut up = match self.connect(&host, 443).await {
            Ok(u) => u,
            Err(e) => return insp.record_done(id, None, Some(format!("{e:#}")), 0),
        };
        if up.write_all(&hello).await.is_err() {
            return insp.record_done(id, None, Some("upstream closed".into()), 0);
        }
        let n = tokio::io::copy_bidirectional(&mut s, &mut up).await.map(|(a, b)| a + b).unwrap_or(0);
        insp.record_done(id, None, None, n);
    }

    async fn handle(&self, req: Request<Incoming>, scheme: &str, sni: Option<String>, insp: Arc<Inspector>) -> Response<BoxBody<Bytes, std::io::Error>> {
        let (mut parts, body) = req.into_parts();
        let host = parts
            .uri
            .authority()
            .map(|a| a.to_string())
            .or_else(|| parts.headers.get("host").and_then(|h| h.to_str().ok()).map(str::to_string))
            .or(sni)
            .unwrap_or_default();
        let pq = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/").to_string();
        let mut url = format!("{scheme}://{host}{pq}");
        let mut method = parts.method.to_string();
        let upgrade = parts.headers.get("upgrade").and_then(|v| v.to_str().ok()).map(str::to_ascii_lowercase);
        let mut headers: Headers = parts
            .headers
            .iter()
            .filter(|(k, _)| !is_hop(k.as_str()) || (upgrade.is_some() && matches!(k.as_str(), "upgrade" | "connection")))
            .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).to_string()))
            .collect();
        let body = match body.collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return plain(400, "request body could not be read"),
        };
        let mut post = (!body.is_empty()).then(|| String::from_utf8_lossy(&body).to_string());
        let mut body = body;

        // Match-and-replace on every request's headers, the same rules the browser side uses.
        let rewritten = insp.apply_request_rules(&mut headers);
        let id = insp.record_request(&method, &url, if upgrade.is_some() { "WebSocket" } else { "App" }, headers.clone(), post.clone());
        if rewritten {
            insp.note_rule_edit(id);
        }
        if let Some(rx) = insp.pause_if_wanted(id, &method, &url, &headers, &post) {
            match rx.await {
                Ok(Decision::Forward(Some(e))) => {
                    insp.mark_edited(id, &e);
                    (method, url, headers) = (e.method, e.url, e.headers);
                    post = e.post_data;
                    body = Bytes::from(post.clone().unwrap_or_default());
                }
                Ok(Decision::Forward(None)) => {}
                Ok(Decision::Drop) | Err(_) => {
                    insp.record_done(id, None, Some("dropped".into()), 0);
                    return plain(502, "Dropped in the Veilo traffic inspector");
                }
            }
        }

        if upgrade.is_some() {
            return self.upgrade(&mut parts, &method, &url, &headers, id, insp).await;
        }

        let mut rb = self.client.request(method.parse().unwrap_or(reqwest::Method::GET), &url);
        for (k, v) in &headers {
            if k.eq_ignore_ascii_case("host") {
                continue;
            }
            rb = rb.header(k.as_str(), v.as_str());
        }
        if !body.is_empty() {
            rb = rb.body(body);
        }
        let resp = match rb.send().await {
            Ok(r) => r,
            Err(e) => {
                let msg = error_chain(&e);
                insp.record_done(id, None, Some(msg.clone()), 0);
                return plain(502, &msg);
            }
        };
        let status = resp.status();
        let resp_headers: Headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).to_string()))
            .collect();
        let mime = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        insp.record_response(id, status.as_u16(), status.canonical_reason().unwrap_or(""), &mime, resp_headers);

        let mut out = Response::builder().status(status.as_u16());
        for (k, v) in resp.headers() {
            if !is_hop(k.as_str()) {
                out = out.header(k, v);
            }
        }
        // Finish is dropped with the stream, so a body the app stops reading is still recorded.
        let finish = Finish { id, keep: Mutex::new(Vec::new()), total: std::sync::atomic::AtomicU64::new(0), insp };
        let stream = resp.bytes_stream().map(move |chunk| {
            chunk
                .map(|c| {
                    finish.add(&c);
                    Frame::data(c)
                })
                .map_err(|e| std::io::Error::other(e.to_string()))
        });
        out.body(BodyExt::boxed(StreamBody::new(stream)))
            .unwrap_or_else(|_| plain(502, "bad upstream response"))
    }

    /// WebSocket and other upgrades: replay the handshake upstream and splice the two sides.
    async fn upgrade(
        &self,
        parts: &mut hyper::http::request::Parts,
        method: &str,
        url: &str,
        headers: &Headers,
        id: u64,
        insp: Arc<Inspector>,
    ) -> Response<BoxBody<Bytes, std::io::Error>> {
        let fail = |insp: &Inspector, msg: String| {
            insp.record_done(id, None, Some(msg.clone()), 0);
            plain(502, &msg)
        };
        let Ok(u) = url::Url::parse(url) else { return fail(&insp, "bad URL".into()) };
        let host = u.host_str().unwrap_or("").to_string();
        let tls = u.scheme() == "https";
        let port = u.port_or_known_default().unwrap_or(if tls { 443 } else { 80 });
        let tcp = match self.connect(&host, port).await {
            Ok(t) => t,
            Err(e) => return fail(&insp, format!("{e:#}")),
        };
        let mut head = format!("{method} {}{} HTTP/1.1\r\n", u.path(), u.query().map(|q| format!("?{q}")).unwrap_or_default());
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
            head.push_str(&format!("Host: {}\r\n", u.host_str().unwrap_or("")));
        }
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let up: Box<dyn Io> = if tls {
            let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map(|b| b.with_root_certificates(self.ws_roots.clone()).with_no_client_auth());
            let Ok(mut cfg) = cfg else { return fail(&insp, "TLS setup failed".into()) };
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
            let Ok(name) = rustls::pki_types::ServerName::try_from(host.clone()) else { return fail(&insp, "bad host".into()) };
            match tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await {
                Ok(s) => Box::new(s),
                Err(e) => return fail(&insp, format!("TLS to {host}: {e}")),
            }
        } else {
            Box::new(tcp)
        };
        let mut up = up;
        if up.write_all(head.as_bytes()).await.is_err() {
            return fail(&insp, "upstream closed".into());
        }
        let mut resp_head = Vec::new();
        let mut byte = [0u8; 1];
        while !resp_head.ends_with(b"\r\n\r\n") {
            match up.read(&mut byte).await {
                Ok(1) if resp_head.len() < 16384 => resp_head.push(byte[0]),
                _ => return fail(&insp, "upstream closed during the upgrade".into()),
            }
        }
        let text = String::from_utf8_lossy(&resp_head).to_string();
        let mut lines = text.split("\r\n");
        let status: u16 = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok()).unwrap_or(502);
        let resp_headers: Headers = lines
            .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
            .collect();
        insp.record_response(id, status, "", "", resp_headers.clone());
        let mut out = Response::builder().status(status);
        for (k, v) in &resp_headers {
            out = out.header(k.as_str(), v.as_str());
        }
        if status == 101 {
            let on = hyper::upgrade::on(Request::from_parts(std::mem::replace(parts, Request::new(()).into_parts().0), ()));
            tokio::spawn(async move {
                if let Ok(client) = on.await {
                    let mut client = TokioIo::new(client);
                    let n = tokio::io::copy_bidirectional(&mut client, &mut up).await.map(|(a, b)| a + b).unwrap_or(0);
                    insp.record_done(id, Some(101), None, n);
                }
            });
        } else {
            insp.record_done(id, Some(status), None, 0);
        }
        out.body(Full::new(Bytes::new()).map_err(|n| match n {}).boxed()).unwrap_or_else(|_| plain(502, "bad upgrade"))
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

struct Finish {
    id: u64,
    keep: Mutex<Vec<u8>>,
    total: std::sync::atomic::AtomicU64,
    insp: Arc<Inspector>,
}

impl Finish {
    fn add(&self, c: &[u8]) {
        self.total.fetch_add(c.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let mut k = self.keep.lock().unwrap();
        if k.len() < BODY_KEEP {
            let room = BODY_KEEP - k.len();
            k.extend_from_slice(&c[..c.len().min(room)]);
        }
    }
}

impl Drop for Finish {
    fn drop(&mut self) {
        let body = std::mem::take(&mut *self.keep.lock().unwrap());
        self.insp.record_body(self.id, body, self.total.load(std::sync::atomic::Ordering::Relaxed));
    }
}

/// The client sent a TLS alert about our certificate (as opposed to just hanging up).
fn rejected_our_cert(e: &std::io::Error) -> bool {
    let m = e.to_string();
    m.contains("received fatal alert") && ["Certificate", "UnknownCA", "BadCertificate", "DecryptError"].iter().any(|k| m.contains(k))
}

fn is_hop(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "te" | "trailer" | "upgrade" | "proxy-authorization"
    )
}

fn plain(status: u16, msg: &str) -> Response<BoxBody<Bytes, std::io::Error>> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(msg.to_string())).map_err(|n| match n {}).boxed())
        .unwrap()
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        msg = format!("{msg}: {inner}");
        src = inner.source();
    }
    msg
}

pub fn entry_for(method: &str, url: &str, rtype: &str, headers: Headers, post: Option<String>) -> Entry {
    Entry {
        method: method.to_string(),
        url: url.to_string(),
        rtype: rtype.to_string(),
        req_headers: headers,
        post_data: post,
        started: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0),
        ..Default::default()
    }
}

#[cfg(test)]
pub(crate) fn test_mitm(ca: Arc<Ca>, origin: SocketAddr, origin_root_der: Vec<u8>) -> Result<Mitm> {
    Mitm::build(ca, None, Some(("origin.test".into(), origin)), Some(origin_root_der))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traffic::InterceptCfg;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("veilo-mitm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn android_file_name_matches_openssl_subject_hash_old_and_survives_a_reload() {
        let dir = tmpdir("hash");
        let ca = Ca::load_or_create(&dir).unwrap();
        let out = std::process::Command::new("openssl")
            .args(["x509", "-noout", "-subject_hash_old", "-in"])
            .arg(dir.join("veilo-ca.pem"))
            .output()
            .expect("openssl");
        let want = format!("{}.0", String::from_utf8_lossy(&out.stdout).trim());
        assert_eq!(ca.android_file_name().unwrap(), want);
        let again = Ca::load_or_create(&dir).unwrap();
        assert_eq!(again.android_file_name().unwrap(), want, "same key, same subject: phones keep trusting it");
        assert_eq!(again.cert_pem, ca.cert_pem);
    }

    /// A real rustls ClientHello, captured from the wire.
    async fn captured_hello(name: &str) -> Vec<u8> {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let name = name.to_string();
        tokio::spawn(async move {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
            let sn = rustls::pki_types::ServerName::try_from(name).unwrap();
            let _ = tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(sn, tcp).await;
        });
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let n = s.read(&mut buf).await.unwrap();
        buf.truncate(n);
        buf
    }

    #[tokio::test]
    async fn sni_is_read_from_a_real_client_hello_and_partial_records_ask_for_more() {
        let hello = captured_hello("api.example.test").await;
        assert_eq!(client_hello_sni(&hello), Ok(Some("api.example.test".into())));
        assert_eq!(client_hello_sni(&hello[..hello.len() - 1]), Err(()));
        assert_eq!(client_hello_sni(b"GET / HTTP/1.1\r\n"), Ok(None));
    }

    /// HTTPS origin for origin.test that answers with the request line it got.
    async fn origin() -> (SocketAddr, Vec<u8>, Arc<std::sync::Mutex<Vec<String>>>) {
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["origin.test".to_string()]).unwrap().self_signed(&key).unwrap();
        let der_key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], der_key).unwrap();
        let acc = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let (acc, seen) = (acc.clone(), seen2.clone());
                tokio::spawn(async move {
                    let Ok(tls) = acc.accept(s).await else { return };
                    let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                        let seen = seen.clone();
                        async move {
                            let line = format!("{} {} x-veilo={}", req.method(), req.uri(), req.headers().get("x-veilo").and_then(|v| v.to_str().ok()).unwrap_or("-"));
                            seen.lock().unwrap().push(line.clone());
                            Ok::<_, std::convert::Infallible>(Response::builder().header("content-type", "application/json")
                                .body(Full::new(Bytes::from(format!("{{\"got\":\"{line}\"}}")))).unwrap())
                        }
                    });
                    let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new()).serve_connection(TokioIo::new(tls), svc).await;
                });
            }
        });
        (addr, cert.der().to_vec(), seen)
    }

    async fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
        for _ in 0..100 {
            if let Some(v) = f() { return v; }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("timed out");
    }

    #[tokio::test]
    async fn phone_requests_are_logged_paused_edited_and_pinned_apps_pass_through() {
        let ca = Arc::new(Ca::load_or_create(&tmpdir("e2e")).unwrap());
        let (origin_addr, origin_root, seen) = origin().await;
        let mitm = Arc::new(test_mitm(ca.clone(), origin_addr, origin_root.clone()).unwrap());
        let origin_root = reqwest::Certificate::from_der(&origin_root).unwrap();
        let insp = Inspector::new_mitm(mitm.clone());
        let ls = mitm.listen(insp.clone()).await.unwrap();

        // A phone app that trusts the installed Veilo CA.
        let app = reqwest::Client::builder()
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_pem(ca.cert_pem.as_bytes()).unwrap())
            .resolve("origin.test", ls.https).no_proxy().build().unwrap();
        let r = app.get("https://origin.test/hello?x=1").send().await.unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(r.text().await.unwrap(), r#"{"got":"GET /hello?x=1 x-veilo=-"}"#);
        let row = wait_for(|| insp.state_entries().into_iter().find(|e| e.done && e.url == "https://origin.test/hello?x=1")).await;
        let want = r#"{"got":"GET /hello?x=1 x-veilo=-"}"#;
        assert_eq!((row.status, row.rtype.as_str(), row.size), (Some(200), "JSON", Some(want.len() as f64)));
        assert_eq!(insp.body(row.id).await.unwrap(), (r#"{"got":"GET /hello?x=1 x-veilo=-"}"#.to_string(), false));

        // Intercept: the request waits, then goes out with the edits.
        insp.set_intercept(InterceptCfg { on: true, filter: "checkout".into(), types: vec![], rules: vec![] }).await.unwrap();
        let pending = tokio::spawn({ let app = app.clone(); async move { app.post("https://origin.test/checkout").body("a=1").send().await.unwrap().text().await.unwrap() } });
        let p = wait_for(|| insp.paused_list().first().cloned()).await;
        assert_eq!((p.method.as_str(), p.url.as_str(), p.post_data.as_deref()), ("POST", "https://origin.test/checkout", Some("a=1")));
        assert!(!seen.lock().unwrap().iter().any(|l| l.contains("checkout")), "held until forwarded");
        let mut headers = p.headers.clone();
        headers.push(("x-veilo".into(), "edited".into()));
        insp.forward(p.id, Some(crate::traffic::Edit { method: "PUT".into(), url: "https://origin.test/checkout?step=2".into(), headers, post_data: Some("a=2".into()) })).await.unwrap();
        assert_eq!(pending.await.unwrap(), r#"{"got":"PUT /checkout?step=2 x-veilo=edited"}"#);
        insp.set_intercept(InterceptCfg { on: false, filter: String::new(), types: vec![], rules: vec![] }).await.unwrap();

        // An app that pins its own certificate refuses ours once, then is passed through untouched.
        let pinned = reqwest::Client::builder()
            .tls_built_in_root_certs(false).add_root_certificate(origin_root)
            .resolve("origin.test", ls.https).no_proxy().build().unwrap();
        assert!(pinned.get("https://origin.test/first").send().await.is_err());
        wait_for(|| insp.state_entries().into_iter().find(|e| e.rtype == "Pinned" && e.method == "CONNECT")).await;
        let r = pinned.get("https://origin.test/second").send().await.unwrap();
        assert_eq!(r.text().await.unwrap(), r#"{"got":"GET /second x-veilo=-"}"#);
        drop(ls);
    }

    #[tokio::test]
    async fn websockets_are_relayed_both_ways_and_logged_as_101() {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        let ca = Arc::new(Ca::load_or_create(&tmpdir("ws")).unwrap());
        // TLS WebSocket echo server for origin.test.
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["origin.test".to_string()]).unwrap().self_signed(&key).unwrap();
        let der_key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], der_key).unwrap();
        let acc = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let tls = acc.accept(s).await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tls).await.unwrap();
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Text(t) = m { ws.send(Message::Text(format!("echo {t}"))).await.unwrap(); }
            }
        });
        let mitm = Arc::new(Mitm::build(ca.clone(), None, Some(("origin.test".into(), origin_addr)), Some(cert.der().to_vec())).unwrap());
        let insp = Inspector::new_mitm(mitm.clone());
        let ls = mitm.listen(insp.clone()).await.unwrap();

        // The phone app's side: it trusts only the installed Veilo CA.
        let mut roots = rustls::RootCertStore::empty();
        roots.add(rustls::pki_types::CertificateDer::from(rustls::pki_types::pem::PemObject::from_pem_slice(ca.cert_pem.as_bytes()).map(|c: rustls::pki_types::CertificateDer| c.into_owned()).unwrap())).unwrap();
        let ccfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
        let tcp = TcpStream::connect(ls.https).await.unwrap();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(ccfg))
            .connect(rustls::pki_types::ServerName::try_from("origin.test").unwrap(), tcp).await.unwrap();
        let (mut ws, resp) = tokio_tungstenite::client_async("wss://origin.test/chat", tls).await.expect("handshake through the proxy");
        assert_eq!(resp.status(), 101);
        ws.send(Message::Text("hi".into())).await.unwrap();
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(got, Message::Text("echo hi".into()));
        let row = wait_for(|| insp.state_entries().into_iter().find(|e| e.rtype == "WebSocket")).await;
        assert_eq!((row.url.as_str(), row.status), ("https://origin.test/chat", Some(101)));
    }
}
