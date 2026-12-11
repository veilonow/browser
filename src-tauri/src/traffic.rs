//! Traffic inspector (beta): watches and pauses a profile's requests from inside Chrome over
//! CDP (Network + Fetch). Chrome keeps its own TLS, so there is no certificate to trust and
//! sites see the profile's real connection fingerprint, unlike a MITM proxy such as Burp.

use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

/// Oldest rows are dropped past this, so a long session can't eat the PC's memory.
const MAX_ENTRIES: usize = 5000;
const TRIM_TO: usize = 4000;

// ---------- CDP connection ----------

struct Cdp {
    out: mpsc::UnboundedSender<String>,
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>,
}

impl Cdp {
    async fn call(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, tx);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.out.send(msg.to_string()).map_err(|_| anyhow!("The browser closed."))?;
        match tokio::time::timeout(std::time::Duration::from_secs(15), rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(anyhow!("{method}: {e}")),
            Ok(Err(_)) => Err(anyhow!("The browser closed.")),
            Err(_) => {
                self.waiting.lock().unwrap().remove(&id);
                Err(anyhow!("{method}: the browser didn't answer"))
            }
        }
    }

    fn resolve(&self, msg: &Value) {
        let Some(id) = msg.get("id").and_then(Value::as_u64) else { return };
        if let Some(tx) = self.waiting.lock().unwrap().remove(&id) {
            let r = match msg.get("error") {
                Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string()),
                None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(r);
        }
    }
}

// ---------- captured traffic ----------

pub type Headers = Vec<(String, String)>;

#[derive(Clone, Serialize, Default)]
pub struct Entry {
    pub id: u64,
    pub rev: u64,
    #[serde(skip)]
    pub(crate) session: String,
    #[serde(skip)]
    pub(crate) request_id: String,
    pub method: String,
    pub url: String,
    pub rtype: String,
    pub status: Option<u16>,
    pub status_text: String,
    pub mime: String,
    pub protocol: String,
    pub remote_ip: String,
    pub req_headers: Headers,
    pub post_data: Option<String>,
    pub resp_headers: Headers,
    pub size: Option<f64>,
    /// Wall-clock start, seconds since 1970.
    pub started: f64,
    #[serde(skip)]
    pub(crate) started_mono: f64,
    pub duration_ms: Option<f64>,
    pub failed: Option<String>,
    pub edited: bool,
    pub done: bool,
    /// Response body kept by the phone proxy (Chrome keeps its own).
    #[serde(skip)]
    pub(crate) resp_body: Option<Vec<u8>>,
}

/// Row for the list: everything except headers and bodies.
#[derive(Serialize)]
pub struct Row {
    pub id: u64,
    pub rev: u64,
    pub method: String,
    pub url: String,
    pub rtype: String,
    pub status: Option<u16>,
    pub mime: String,
    pub size: Option<f64>,
    pub started: f64,
    pub duration_ms: Option<f64>,
    pub failed: Option<String>,
    pub edited: bool,
    pub done: bool,
}

#[derive(Clone, Serialize)]
pub struct Paused {
    pub id: u64,
    #[serde(skip)]
    session: String,
    #[serde(skip)]
    fetch_id: String,
    #[serde(skip)]
    network_id: String,
    pub method: String,
    pub url: String,
    pub rtype: String,
    pub headers: Headers,
    pub post_data: Option<String>,
    /// Match-and-replace rules already changed these headers; forward must send them.
    #[serde(default)]
    rewritten: bool,
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct InterceptCfg {
    pub on: bool,
    /// Only pause URLs containing this text; empty = every URL.
    pub filter: String,
    /// Pause only these CDP resource types; empty = every type (100%).
    pub types: Vec<String>,
    /// Find/replace applied to every request's headers, whether or not paused.
    #[serde(default)]
    pub rules: Vec<ReplaceRule>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct ReplaceRule {
    pub on: bool,
    pub find: String,
    pub replace: String,
    /// Where it applies: req_headers (default), req_body, resp_headers, resp_body.
    #[serde(default = "default_target")]
    pub target: String,
}

fn default_target() -> String {
    "req_headers".to_string()
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    by_key: HashMap<String, u64>,
    extra_req: HashMap<String, Headers>,
    extra_resp: HashMap<String, Headers>,
    edited_ids: HashMap<String, bool>,
    /// Rule-rewritten headers waiting for their Network row to appear.
    edited_req: HashMap<String, Headers>,
    paused: Vec<Paused>,
    sessions: Vec<String>,
    intercept: InterceptCfg,
    next_id: u64,
    rev: u64,
    /// Bumped by Clear so the page drops what it has.
    generation: u64,
}

impl State {
    fn bump(&mut self) -> u64 {
        self.rev += 1;
        self.rev
    }
    fn entry_mut(&mut self, key: &str) -> Option<&mut Entry> {
        let id = *self.by_key.get(key)?;
        let rev = self.bump();
        let e = self.entries.iter_mut().rev().find(|e| e.id == id)?;
        e.rev = rev;
        Some(e)
    }
    fn push(&mut self, mut e: Entry) {
        self.next_id += 1;
        e.id = self.next_id;
        e.rev = self.bump();
        self.by_key.insert(e.request_id.clone(), e.id);
        self.entries.push(e);
        if self.entries.len() > MAX_ENTRIES {
            let cut = self.entries.len() - TRIM_TO;
            self.entries.drain(..cut);
            let keep: std::collections::HashSet<u64> = self.entries.iter().map(|e| e.id).collect();
            self.by_key.retain(|_, id| keep.contains(id));
        }
    }
}

pub struct Inspector {
    /// Browser profiles: Chrome's own debugging connection.
    cdp: Option<Cdp>,
    /// Android phones: Veilo's interception proxy.
    mitm: Option<Arc<crate::mitm::Mitm>>,
    state: Mutex<State>,
    alive: AtomicBool,
}

pub(crate) static INSPECTORS: LazyLock<Mutex<HashMap<String, Arc<Inspector>>>> = LazyLock::new(Default::default);

pub fn get(profile_id: &str) -> Option<Arc<Inspector>> {
    INSPECTORS.lock().unwrap().get(profile_id).cloned().filter(|i| i.alive.load(Ordering::Relaxed))
}

/// Browser-session events carry no sessionId; they are stored as "".
fn session_of(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

fn headers_of(v: Option<&Value>) -> Headers {
    match v {
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|h| (h["name"].as_str().unwrap_or_default().to_string(), h["value"].as_str().unwrap_or_default().to_string()))
            .collect(),
        _ => vec![],
    }
}

fn header_value<'a>(h: &'a Headers, name: &str) -> Option<&'a str> {
    h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// Enabled rules for one target (req_headers, req_body, resp_headers, resp_body).
fn rules_on<'a>(rules: &'a [ReplaceRule], target: &str) -> Vec<&'a ReplaceRule> {
    rules.iter().filter(|r| r.on && !r.find.is_empty() && r.target == target).collect()
}

/// Apply a target's find→replace rules to every header value.
fn apply_header_rules(rules: &[ReplaceRule], headers: &Headers, target: &str) -> (Headers, bool) {
    let rs = rules_on(rules, target);
    if rs.is_empty() {
        return (headers.clone(), false);
    }
    let mut out = headers.clone();
    let mut changed = false;
    for (_, value) in out.iter_mut() {
        for r in &rs {
            if value.contains(&r.find) {
                *value = value.replace(&r.find, &r.replace);
                changed = true;
            }
        }
    }
    (out, changed)
}

/// Apply a target's find→replace rules to a body or other text.
fn apply_text_rules(rules: &[ReplaceRule], text: &str, target: &str) -> (String, bool) {
    let mut out = text.to_string();
    let mut changed = false;
    for r in rules_on(rules, target) {
        if out.contains(&r.find) {
            out = out.replace(&r.find, &r.replace);
            changed = true;
        }
    }
    (out, changed)
}

fn needs_request_stage(cfg: &InterceptCfg) -> bool {
    cfg.on || !rules_on(&cfg.rules, "req_headers").is_empty() || !rules_on(&cfg.rules, "req_body").is_empty()
}

fn needs_response_stage(cfg: &InterceptCfg) -> bool {
    !rules_on(&cfg.rules, "resp_headers").is_empty() || !rules_on(&cfg.rules, "resp_body").is_empty()
}

fn b64_decode(s: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).unwrap_or_default()
}

fn b64_encode(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// A fulfilled body is already decoded, so its length and encoding headers must be dropped.
fn strip_body_headers(headers: &Headers) -> Headers {
    headers.iter().filter(|(k, _)| !matches!(k.to_ascii_lowercase().as_str(), "content-encoding" | "content-length")).cloned().collect()
}

/// Empty type list means pause everything.
fn type_selected(types: &[String], rtype: &str) -> bool {
    types.is_empty() || types.iter().any(|t| t == rtype)
}

fn filter_matches(filter: &str, url: &str) -> bool {
    let f = filter.trim().to_ascii_lowercase();
    f.is_empty() || url.to_ascii_lowercase().contains(&f)
}

fn headers_to_cdp(headers: &Headers) -> Value {
    Value::Array(headers.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect())
}

/// Follow-up CDP work a captured event asks for, run outside the state lock.
enum Act {
    Attach { sid: String, kind: String, waiting: bool },
    Continue { session: String, params: Value },
    Response { session: String, fetch_id: String, net: String, status: u16, headers: Headers, header_changed: bool },
}

impl Inspector {
    fn cdp(&self) -> Result<&Cdp> {
        self.cdp.as_ref().ok_or_else(|| anyhow!("not a browser inspector"))
    }

    /// Apply one CDP event to the captured traffic; returns follow-up work for new sessions.
    fn on_event(&self, msg: &Value) -> Vec<Act> {
        let Some(method) = msg.get("method").and_then(Value::as_str) else { return vec![] };
        let Some(p) = msg.get("params") else { return vec![] };
        let session = msg.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
        let mut st = self.state.lock().unwrap();
        // Request ids carry the renderer's pid, so they are unique across the whole browser.
        let key = |rid: &Value| rid.as_str().unwrap_or_default().to_string();
        match method {
            "Target.attachedToTarget" => {
                let Some(sid) = p["sessionId"].as_str().map(str::to_string) else { return vec![] };
                let kind = p["targetInfo"]["type"].as_str().unwrap_or("").to_string();
                st.sessions.push(sid.clone());
                return vec![Act::Attach { sid, kind, waiting: p["waitingForDebugger"].as_bool().unwrap_or(false) }];
            }
            "Target.detachedFromTarget" => {
                let sid = p["sessionId"].as_str().unwrap_or_default();
                st.sessions.retain(|s| s != sid);
                st.paused.retain(|x| x.session != sid);
            }
            "Network.requestWillBeSent" => {
                let k = key(&p["requestId"]);
                if let Some(redirect) = p.get("redirectResponse") {
                    let (status, text) = (redirect["status"].as_u64().map(|s| s as u16), redirect["statusText"].as_str().unwrap_or("").to_string());
                    let ts = p["timestamp"].as_f64().unwrap_or(0.0);
                    if let Some(e) = st.entry_mut(&k) {
                        e.status = status;
                        e.status_text = text;
                        e.resp_headers = headers_of(redirect.get("headers"));
                        e.duration_ms = Some((ts - e.started_mono) * 1000.0);
                        e.done = true;
                    }
                }
                let r = &p["request"];
                let mut req_headers = headers_of(r.get("headers"));
                if let Some(extra) = st.extra_req.remove(&k) {
                    req_headers = extra;
                }
                if let Some(e) = st.entry_mut(&k).filter(|e| e.session.is_empty() && !e.done) {
                    // Row made from a paused pop-up request; Network has now caught up with it.
                    e.session = session.clone();
                    e.started_mono = p["timestamp"].as_f64().unwrap_or(0.0);
                    return vec![];
                }
                let mut edited = st.edited_ids.remove(&k).unwrap_or(false);
                if let Some(h) = st.edited_req.remove(&k) {
                    req_headers = h;
                    edited = true;
                }
                st.push(Entry {
                    session: session.clone(),
                    request_id: p["requestId"].as_str().unwrap_or_default().to_string(),
                    method: r["method"].as_str().unwrap_or("GET").to_string(),
                    url: format!("{}{}", r["url"].as_str().unwrap_or(""), r["urlFragment"].as_str().unwrap_or("")),
                    rtype: p["type"].as_str().unwrap_or("Other").to_string(),
                    req_headers,
                    post_data: r["postData"].as_str().map(str::to_string),
                    started: p["wallTime"].as_f64().unwrap_or(0.0),
                    started_mono: p["timestamp"].as_f64().unwrap_or(0.0),
                    edited,
                    ..Default::default()
                });
            }
            "Network.requestWillBeSentExtraInfo" => {
                let k = key(&p["requestId"]);
                let h = headers_of(p.get("headers"));
                match st.entry_mut(&k) {
                    Some(e) => e.req_headers = h,
                    None => {
                        st.extra_req.insert(k, h);
                    }
                }
            }
            "Network.responseReceived" => {
                let k = key(&p["requestId"]);
                let r = &p["response"];
                let extra = st.extra_resp.remove(&k);
                if let Some(e) = st.entry_mut(&k) {
                    e.status = r["status"].as_u64().map(|s| s as u16);
                    e.status_text = r["statusText"].as_str().unwrap_or("").to_string();
                    e.mime = r["mimeType"].as_str().unwrap_or("").to_string();
                    e.protocol = r["protocol"].as_str().unwrap_or("").to_string();
                    e.remote_ip = r["remoteIPAddress"].as_str().unwrap_or("").to_string();
                    e.resp_headers = extra.unwrap_or_else(|| headers_of(r.get("headers")));
                }
            }
            "Network.responseReceivedExtraInfo" => {
                let k = key(&p["requestId"]);
                let h = headers_of(p.get("headers"));
                match st.entry_mut(&k) {
                    Some(e) => e.resp_headers = h,
                    None => {
                        st.extra_resp.insert(k, h);
                    }
                }
            }
            "Network.loadingFinished" => {
                let k = key(&p["requestId"]);
                let (ts, len) = (p["timestamp"].as_f64().unwrap_or(0.0), p["encodedDataLength"].as_f64());
                if let Some(e) = st.entry_mut(&k) {
                    e.duration_ms = Some((ts - e.started_mono) * 1000.0);
                    e.size = len;
                    e.done = true;
                }
            }
            "Network.loadingFailed" => {
                let k = key(&p["requestId"]);
                let ts = p["timestamp"].as_f64().unwrap_or(0.0);
                let err = p["errorText"].as_str().unwrap_or("failed").to_string();
                let canceled = p["canceled"].as_bool().unwrap_or(false);
                if let Some(e) = st.entry_mut(&k) {
                    e.duration_ms = Some((ts - e.started_mono) * 1000.0);
                    e.failed = Some(if canceled { "canceled".into() } else { err });
                    e.done = true;
                }
            }
            "Fetch.requestPaused" => {
                let fetch_id = p["requestId"].as_str().unwrap_or_default().to_string();
                let net = p["networkId"].as_str().unwrap_or_default().to_string();

                // Response stage: rewrite response headers here; the body is fetched in run_act.
                if p.get("responseStatusCode").is_some() || p.get("responseErrorReason").is_some() {
                    let status = p["responseStatusCode"].as_u64().unwrap_or(0) as u16;
                    let (headers, header_changed) = apply_header_rules(&st.intercept.rules, &headers_of(p.get("responseHeaders")), "resp_headers");
                    if header_changed && !net.is_empty() {
                        if let Some(e) = st.entry_mut(&net) {
                            e.edited = true;
                            e.resp_headers = headers.clone();
                        }
                    }
                    return vec![Act::Response { session, fetch_id, net, status, headers, header_changed }];
                }

                // Request stage.
                let r = &p["request"];
                let rtype = p["resourceType"].as_str().unwrap_or("Other").to_string();
                let method = r["method"].as_str().unwrap_or("GET").to_string();
                let url = format!("{}{}", r["url"].as_str().unwrap_or(""), r["urlFragment"].as_str().unwrap_or(""));
                let (headers, h_changed) = apply_header_rules(&st.intercept.rules, &headers_of(r.get("headers")), "req_headers");
                let (post, b_changed) = match r["postData"].as_str() {
                    Some(b) => {
                        let (n, c) = apply_text_rules(&st.intercept.rules, b, "req_body");
                        (Some(n), c)
                    }
                    None => (None, false),
                };
                let changed = h_changed || b_changed;

                if !net.is_empty() && !st.by_key.contains_key(&net) {
                    // A new tab's first request can pause before its page session is listening.
                    st.push(Entry {
                        request_id: net.clone(),
                        method: method.clone(),
                        url: url.clone(),
                        rtype: rtype.clone(),
                        req_headers: headers.clone(),
                        post_data: post.clone(),
                        edited: changed,
                        started: now_secs(),
                        ..Default::default()
                    });
                } else if changed && !net.is_empty() {
                    match st.entry_mut(&net) {
                        Some(e) => {
                            e.edited = true;
                            e.req_headers = headers.clone();
                            if b_changed {
                                e.post_data = post.clone();
                            }
                        }
                        None => {
                            st.edited_req.insert(net.clone(), headers.clone());
                        }
                    }
                }

                let pause = st.intercept.on && type_selected(&st.intercept.types, &rtype) && filter_matches(&st.intercept.filter, &url);
                if pause {
                    st.next_id += 1;
                    let id = st.next_id;
                    st.paused.push(Paused { id, session, fetch_id, network_id: net, method, url, rtype, headers, post_data: post, rewritten: changed });
                    return vec![];
                }
                // Not held: send it on now, carrying any rule rewrite.
                let mut params = json!({ "requestId": fetch_id });
                if h_changed {
                    params["headers"] = headers_to_cdp(&headers);
                }
                if b_changed {
                    if let Some(body) = &post {
                        params["postData"] = json!(b64_encode(body.as_bytes()));
                    }
                }
                return vec![Act::Continue { session, params }];
            }
            _ => {}
        }
        vec![]
    }

    async fn run_act(self: Arc<Self>, act: Act) {
        match act {
            Act::Attach { sid, kind, waiting } => self.setup_session(sid, kind, waiting).await,
            Act::Continue { session, params } => {
                if let Ok(cdp) = self.cdp() {
                    let _ = cdp.call(session_of(&session), "Fetch.continueRequest", params).await;
                }
            }
            Act::Response { session, fetch_id, net, status, headers, header_changed } => {
                self.handle_response(session, fetch_id, net, status, headers, header_changed).await;
            }
        }
    }

    /// Release a paused response, rewriting its body if any resp_body rule matches.
    async fn handle_response(&self, session: String, fetch_id: String, net: String, status: u16, headers: Headers, header_changed: bool) {
        let Ok(cdp) = self.cdp() else { return };
        let s = session_of(&session);
        let body_rules: Vec<ReplaceRule> = {
            let st = self.state.lock().unwrap();
            rules_on(&st.intercept.rules, "resp_body").into_iter().cloned().collect()
        };
        // Headers only: let Chrome keep streaming the untouched body.
        let continue_response = |headers: Headers| {
            let mut params = json!({ "requestId": fetch_id });
            if header_changed {
                params["responseCode"] = json!(status);
                params["responseHeaders"] = headers_to_cdp(&headers);
            }
            params
        };
        if body_rules.is_empty() {
            let _ = cdp.call(s, "Fetch.continueResponse", continue_response(headers)).await;
            return;
        }
        // Body rules: fetch the decoded body, rewrite if it is text, then fulfill.
        let got = cdp.call(s, "Fetch.getResponseBody", json!({ "requestId": fetch_id })).await;
        let Ok(got) = got else {
            // No body to read (204, redirect, HEAD): nothing to rewrite.
            let _ = cdp.call(s, "Fetch.continueResponse", continue_response(headers)).await;
            return;
        };
        let raw = got["body"].as_str().unwrap_or("");
        let bytes = if got["base64Encoded"].as_bool().unwrap_or(false) { b64_decode(raw) } else { raw.as_bytes().to_vec() };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            // Binary (image, font, video): don't corrupt it.
            let _ = cdp.call(s, "Fetch.continueResponse", continue_response(headers)).await;
            return;
        };
        let (new_text, body_changed) = apply_text_rules(&body_rules, text, "resp_body");
        if !body_changed && !header_changed {
            let _ = cdp.call(s, "Fetch.continueResponse", json!({ "requestId": fetch_id })).await;
            return;
        }
        let final_bytes = new_text.into_bytes();
        self.update_by_net(&net, |e| {
            e.edited = true;
            if header_changed {
                e.resp_headers = headers.clone();
            }
            e.resp_body = Some(final_bytes.clone());
            e.size = Some(final_bytes.len() as f64);
        });
        let params = json!({
            "requestId": fetch_id,
            "responseCode": status,
            "responseHeaders": headers_to_cdp(&strip_body_headers(&headers)),
            "body": b64_encode(&final_bytes),
        });
        let _ = cdp.call(s, "Fetch.fulfillRequest", params).await;
    }

    fn update_by_net(&self, net: &str, f: impl FnOnce(&mut Entry)) {
        let mut st = self.state.lock().unwrap();
        if let Some(e) = st.entry_mut(net) {
            f(e);
        }
    }

    /// Network on, child frames and workers attached, then resume. Fetch runs browser-wide.
    async fn setup_session(self: &Arc<Self>, sid: String, kind: String, waiting: bool) {
        let s = Some(sid.as_str());
        let Ok(cdp) = self.cdp() else { return };
        if kind != "tab" {
            let _ = cdp.call(s, "Network.enable", json!({ "maxPostDataSize": 65536 })).await;
        }
        if matches!(kind.as_str(), "tab" | "page" | "iframe") {
            let _ = cdp
                .call(s, "Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }))
                .await;
        }
        if waiting {
            let _ = cdp.call(s, "Runtime.runIfWaitingForDebugger", json!({})).await;
        }
    }

    pub fn rows(&self, since_rev: u64, generation: u64) -> Value {
        let st = self.state.lock().unwrap();
        let fresh = generation != st.generation;
        let rows: Vec<Row> = st
            .entries
            .iter()
            .filter(|e| fresh || e.rev > since_rev)
            .map(|e| Row {
                id: e.id,
                rev: e.rev,
                method: e.method.clone(),
                url: e.url.clone(),
                rtype: e.rtype.clone(),
                status: e.status,
                mime: e.mime.clone(),
                size: e.size,
                started: e.started,
                duration_ms: e.duration_ms,
                failed: e.failed.clone(),
                edited: e.edited,
                done: e.done,
            })
            .collect();
        json!({
            "rows": rows,
            "rev": st.rev,
            "generation": st.generation,
            "reset": fresh,
            "paused": st.paused,
            "intercept": st.intercept,
            "alive": self.alive.load(Ordering::Relaxed),
        })
    }

    pub fn entry(&self, id: u64) -> Option<Entry> {
        self.state.lock().unwrap().entries.iter().find(|e| e.id == id).cloned()
    }

    pub fn clear(&self) {
        let mut st = self.state.lock().unwrap();
        st.entries.clear();
        st.by_key.clear();
        st.generation += 1;
    }

    pub async fn body(&self, id: u64) -> Result<(String, bool)> {
        let e = self.entry(id).ok_or_else(|| anyhow!("That request is no longer in the list."))?;
        // A stored body is one we rewrote (phone proxy, or a browser response rule): show that.
        if let Some(b) = self.state.lock().unwrap().entries.iter().find(|x| x.id == id).and_then(|x| x.resp_body.clone()) {
            return Ok(match String::from_utf8(b) {
                Ok(t) => (t, false),
                Err(e) => (b64_encode(&e.into_bytes()), true),
            });
        }
        if self.mitm.is_some() {
            return Err(anyhow!("The response hasn't finished yet, or had no body."));
        }
        anyhow::ensure!(!e.session.is_empty(), "This tab opened before the inspector could read it, so its response wasn't captured. Reload the page to see it.");
        let r = self
            .cdp()?
            .call(Some(&e.session), "Network.getResponseBody", json!({ "requestId": e.request_id }))
            .await
            .context("Chrome no longer has this response body (the page may have moved on)")?;
        Ok((r["body"].as_str().unwrap_or("").to_string(), r["base64Encoded"].as_bool().unwrap_or(false)))
    }

    pub async fn set_intercept(&self, cfg: InterceptCfg) -> Result<()> {
        self.state.lock().unwrap().intercept = cfg.clone();
        if self.mitm.is_some() {
            if !cfg.on {
                self.forward_all().await;
            }
            return Ok(());
        }
        // Fetch runs on the browser session (so a new tab's first request is caught too) and
        // on every request: the type/URL filter decides pausing in our handler, and rules apply
        // whether or not we pause. It stays on while pausing OR while any rule is active.
        let mut patterns: Vec<Value> = vec![];
        if needs_request_stage(&cfg) {
            patterns.push(json!({ "urlPattern": "*", "requestStage": "Request" }));
        }
        if needs_response_stage(&cfg) {
            patterns.push(json!({ "urlPattern": "*", "requestStage": "Response" }));
        }
        if patterns.is_empty() {
            self.forward_all().await;
            self.cdp()?.call(None, "Fetch.disable", json!({})).await?;
        } else {
            self.cdp()?.call(None, "Fetch.enable", json!({ "patterns": patterns })).await?;
        }
        Ok(())
    }

    fn take_paused(&self, id: u64) -> Result<Paused> {
        let mut st = self.state.lock().unwrap();
        let i = st.paused.iter().position(|p| p.id == id).ok_or_else(|| anyhow!("That request was already sent on."))?;
        Ok(st.paused.remove(i))
    }

    /// Send a paused request on, with the user's edits if any.
    pub async fn forward(&self, id: u64, edit: Option<Edit>) -> Result<()> {
        let p = self.take_paused(id)?;
        if let Some(m) = &self.mitm {
            let tx = m.waiters.lock().unwrap().remove(&id).ok_or_else(|| anyhow!("That request was already sent on."))?;
            let _ = tx.send(crate::mitm::Decision::Forward(edit));
            return Ok(());
        }
        let mut params = json!({ "requestId": p.fetch_id });
        // A manual edit wins; otherwise still resend the rule-rewritten headers so they take effect.
        let send = edit
            .map(|e| (e.method, e.url, e.headers, e.post_data, true))
            .or_else(|| p.rewritten.then(|| (p.method.clone(), p.url.clone(), p.headers.clone(), p.post_data.clone(), false)));
        if let Some((method, url, headers, post, mark)) = send {
            params["method"] = json!(method);
            params["url"] = json!(url);
            params["headers"] = headers_to_cdp(&headers);
            if let Some(body) = &post {
                use base64::Engine;
                params["postData"] = json!(base64::engine::general_purpose::STANDARD.encode(body));
            }
            if mark {
                let mut st = self.state.lock().unwrap();
                let key = p.network_id.clone();
                match st.entry_mut(&key) {
                    Some(en) => {
                        en.edited = true;
                        (en.method, en.url, en.req_headers, en.post_data) = (method, url, headers, post);
                    }
                    None => {
                        st.edited_ids.insert(key, true);
                    }
                }
            }
        }
        self.cdp()?.call(session_of(&p.session), "Fetch.continueRequest", params).await?;
        Ok(())
    }

    pub async fn drop_request(&self, id: u64) -> Result<()> {
        let p = self.take_paused(id)?;
        if let Some(m) = &self.mitm {
            if let Some(tx) = m.waiters.lock().unwrap().remove(&id) {
                let _ = tx.send(crate::mitm::Decision::Drop);
            }
            return Ok(());
        }
        self.cdp()?
            .call(session_of(&p.session), "Fetch.failRequest", json!({ "requestId": p.fetch_id, "errorReason": "BlockedByClient" }))
            .await?;
        Ok(())
    }

    pub async fn forward_all(&self) {
        let all: Vec<Paused> = std::mem::take(&mut self.state.lock().unwrap().paused);
        if let Some(m) = &self.mitm {
            for p in all {
                if let Some(tx) = m.waiters.lock().unwrap().remove(&p.id) {
                    let _ = tx.send(crate::mitm::Decision::Forward(None));
                }
            }
            return;
        }
        let Ok(cdp) = self.cdp() else { return };
        for p in all {
            let _ = cdp.call(session_of(&p.session), "Fetch.continueRequest", json!({ "requestId": p.fetch_id })).await;
        }
    }

    // ---- recording for the phone proxy ----

    pub fn new_mitm(mitm: Arc<crate::mitm::Mitm>) -> Arc<Inspector> {
        Arc::new(Inspector {
            cdp: None,
            mitm: Some(mitm),
            state: Mutex::new(State::default()),
            alive: AtomicBool::new(true),
        })
    }

    /// Rewrite request headers in place by the active rules; true if anything changed. Phone side.
    pub fn apply_request_rules(&self, headers: &mut Headers) -> bool {
        let st = self.state.lock().unwrap();
        let (new, changed) = apply_header_rules(&st.intercept.rules, headers, "req_headers");
        if changed {
            *headers = new;
        }
        changed
    }

    pub fn note_rule_edit(&self, id: u64) {
        self.with_entry(id, |e| e.edited = true);
    }

    pub fn record_request(&self, method: &str, url: &str, rtype: &str, headers: Headers, post: Option<String>) -> u64 {
        let mut st = self.state.lock().unwrap();
        let rid = format!("m{}", st.next_id + 1);
        let mut e = crate::mitm::entry_for(method, url, rtype, headers, post);
        e.request_id = rid;
        st.push(e);
        st.next_id
    }

    fn with_entry(&self, id: u64, f: impl FnOnce(&mut Entry)) {
        let mut st = self.state.lock().unwrap();
        let rev = st.bump();
        if let Some(e) = st.entries.iter_mut().rev().find(|e| e.id == id) {
            e.rev = rev;
            f(e);
        }
    }

    pub fn record_response(&self, id: u64, status: u16, text: &str, mime: &str, headers: Headers) {
        self.with_entry(id, |e| {
            e.status = Some(status);
            e.status_text = text.to_string();
            e.mime = mime.to_string();
            e.resp_headers = headers;
            e.rtype = kind_of(mime, &e.rtype);
        });
    }

    pub fn record_body(&self, id: u64, body: Vec<u8>, total: u64) {
        let now = now_secs();
        self.with_entry(id, |e| {
            e.resp_body = Some(body);
            e.size = Some(total as f64);
            e.duration_ms = Some((now - e.started) * 1000.0);
            e.done = true;
        });
    }

    pub fn record_done(&self, id: u64, status: Option<u16>, failed: Option<String>, bytes: u64) {
        let now = now_secs();
        self.with_entry(id, |e| {
            if status.is_some() {
                e.status = status;
            }
            e.failed = failed;
            e.size = Some(bytes as f64);
            e.duration_ms = Some((now - e.started) * 1000.0);
            e.done = true;
        });
    }

    pub fn record_open(&self, url: &str, method: &str, rtype: &str) -> u64 {
        self.record_request(method, url, rtype, vec![], None)
    }

    pub fn record_note(&self, url: &str, method: &str, rtype: &str, failed: &str) {
        let id = self.record_open(url, method, rtype);
        self.record_done(id, None, Some(failed.to_string()), 0);
    }

    pub fn mark_edited(&self, id: u64, e: &Edit) {
        let (m, u, h, p) = (e.method.clone(), e.url.clone(), e.headers.clone(), e.post_data.clone());
        self.with_entry(id, |en| {
            en.edited = true;
            (en.method, en.url, en.req_headers, en.post_data) = (m, u, h, p);
        });
    }

    /// Pauses a phone request when Intercept is on and its URL matches the filter.
    pub fn pause_if_wanted(&self, id: u64, method: &str, url: &str, headers: &Headers, post: &Option<String>) -> Option<oneshot::Receiver<crate::mitm::Decision>> {
        let m = self.mitm.as_ref()?;
        let mut st = self.state.lock().unwrap();
        let f = st.intercept.filter.trim().to_ascii_lowercase();
        if !st.intercept.on || (!f.is_empty() && !url.to_ascii_lowercase().contains(&f)) {
            return None;
        }
        let rtype = st.entries.iter().rev().find(|e| e.id == id).map(|e| e.rtype.clone()).unwrap_or_default();
        st.next_id += 1;
        let pid = st.next_id;
        st.paused.push(Paused {
            id: pid,
            session: String::new(),
            fetch_id: String::new(),
            network_id: String::new(),
            method: method.to_string(),
            url: url.to_string(),
            rtype,
            headers: headers.clone(),
            post_data: post.clone(),
            rewritten: false,
        });
        let (tx, rx) = oneshot::channel();
        m.waiters.lock().unwrap().insert(pid, tx);
        Some(rx)
    }

    #[cfg(test)]
    pub(crate) fn state_entries(&self) -> Vec<Entry> {
        self.state.lock().unwrap().entries.clone()
    }

    #[cfg(test)]
    pub(crate) fn paused_list(&self) -> Vec<Paused> {
        self.state.lock().unwrap().paused.clone()
    }

    pub fn har(&self) -> Value {
        har_of(&self.state.lock().unwrap().entries)
    }
}

#[derive(Deserialize)]
pub struct Edit {
    pub method: String,
    pub url: String,
    pub headers: Headers,
    pub post_data: Option<String>,
}

/// Connect to a profile's browser and start watching every tab, frame and worker.
pub async fn attach(profile_id: &str, ws_url: &str) -> Result<Arc<Inspector>> {
    if let Some(i) = get(profile_id) {
        return Ok(i);
    }
    let (ws, _) = tokio_tungstenite::connect_async(ws_url).await.context("connect to the browser")?;
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let insp = Arc::new(Inspector {
        cdp: Some(Cdp { out: tx, next: AtomicU64::new(1), waiting: Mutex::new(HashMap::new()) }),
        mitm: None,
        state: Mutex::new(State { intercept: InterceptCfg::default(), ..Default::default() }),
        alive: AtomicBool::new(true),
    });
    tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(Message::Text(m)).await.is_err() {
                break;
            }
        }
    });
    let reader = insp.clone();
    tokio::spawn(async move {
        while let Some(Ok(m)) = stream.next().await {
            let Message::Text(t) = m else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
            if v.get("id").is_some() {
                if let Some(c) = &reader.cdp {
                    c.resolve(&v);
                }
            } else {
                for act in reader.on_event(&v) {
                    let i = reader.clone();
                    tokio::spawn(async move { i.run_act(act).await });
                }
            }
        }
        reader.alive.store(false, Ordering::Relaxed);
        if let Some(c) = &reader.cdp {
            c.waiting.lock().unwrap().clear();
        }
    });
    // Tabs first: a page under an attached tab is held until its Network is on, so a new
    // tab's or pop-up's first request is logged too.
    let filter = json!([{ "type": "browser", "exclude": true }, { "type": "page", "exclude": true }, {}]);
    insp.cdp()?
        .call(None, "Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": filter }))
        .await?;
    INSPECTORS.lock().unwrap().insert(profile_id.to_string(), insp.clone());
    Ok(insp)
}

pub fn register(key: &str, insp: Arc<Inspector>) {
    INSPECTORS.lock().unwrap().insert(key.to_string(), insp);
}

pub async fn detach(profile_id: &str) {
    let insp = INSPECTORS.lock().unwrap().remove(profile_id);
    if let Some(i) = insp {
        i.forward_all().await;
        if let Ok(c) = i.cdp() {
            let _ = c.call(None, "Fetch.disable", json!({})).await;
        }
        i.alive.store(false, Ordering::Relaxed);
    }
}

fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// A row type for phone traffic from the response's content type.
fn kind_of(mime: &str, current: &str) -> String {
    let m = mime.to_ascii_lowercase();
    let k = if m.contains("json") {
        "JSON"
    } else if m.contains("html") {
        "Document"
    } else if m.starts_with("image/") {
        "Image"
    } else if m.contains("javascript") {
        "Script"
    } else if m.contains("css") {
        "Stylesheet"
    } else if m.starts_with("video/") || m.starts_with("audio/") {
        "Media"
    } else if m.contains("protobuf") || m.contains("grpc") {
        "Protobuf"
    } else {
        return current.to_string();
    };
    k.to_string()
}

fn iso8601(secs: f64) -> String {
    let ms = (secs * 1000.0) as i64;
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default()
}

fn har_headers(h: &Headers) -> Value {
    Value::Array(h.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect())
}

/// HAR 1.2, which Burp, Chrome DevTools and Fiddler can all open.
pub fn har_of(entries: &[Entry]) -> Value {
    let list: Vec<Value> = entries
        .iter()
        .map(|e| {
            let http = match e.protocol.as_str() {
                "h2" => "HTTP/2.0",
                "h3" => "HTTP/3",
                "http/1.0" => "HTTP/1.0",
                _ => "HTTP/1.1",
            };
            let query: Vec<Value> = url::Url::parse(&e.url)
                .map(|u| u.query_pairs().map(|(k, v)| json!({ "name": k, "value": v })).collect())
                .unwrap_or_default();
            let mut request = json!({
                "method": e.method, "url": e.url, "httpVersion": http, "cookies": [],
                "headers": har_headers(&e.req_headers), "queryString": query, "headersSize": -1,
                "bodySize": e.post_data.as_ref().map(|b| b.len() as i64).unwrap_or(0),
            });
            if let Some(body) = &e.post_data {
                let mime = header_value(&e.req_headers, "content-type").unwrap_or("application/octet-stream");
                request["postData"] = json!({ "mimeType": mime, "text": body });
            }
            let time = e.duration_ms.unwrap_or(0.0).max(0.0);
            json!({
                "startedDateTime": iso8601(e.started),
                "time": time,
                "request": request,
                "response": {
                    "status": e.status.unwrap_or(0), "statusText": e.status_text, "httpVersion": http, "cookies": [],
                    "headers": har_headers(&e.resp_headers),
                    "content": { "size": e.size.unwrap_or(0.0) as i64, "mimeType": e.mime },
                    "redirectURL": header_value(&e.resp_headers, "location").unwrap_or(""),
                    "headersSize": -1, "bodySize": e.size.map(|s| s as i64).unwrap_or(-1),
                },
                "cache": {},
                "timings": { "send": 0, "wait": time, "receive": 0 },
                "serverIPAddress": e.remote_ip,
                "_resourceType": e.rtype,
            })
        })
        .collect();
    json!({ "log": { "version": "1.2", "creator": { "name": "Veilo Browser", "version": env!("CARGO_PKG_VERSION") }, "pages": [], "entries": list } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insp() -> Inspector {
        let (tx, _rx) = mpsc::unbounded_channel();
        Inspector { cdp: Some(Cdp { out: tx, next: AtomicU64::new(1), waiting: Mutex::new(HashMap::new()) }), mitm: None, state: Mutex::default(), alive: AtomicBool::new(true) }
    }

    fn ev(i: &Inspector, method: &str, params: Value) {
        i.on_event(&json!({ "method": method, "sessionId": "S1", "params": params }));
    }

    #[test]
    fn a_redirect_becomes_two_rows_and_late_extra_headers_replace_the_basic_ones() {
        let i = insp();
        ev(&i, "Network.requestWillBeSent", json!({ "requestId": "1", "type": "Document", "timestamp": 10.0, "wallTime": 1765400000.0,
            "request": { "method": "GET", "url": "http://a.test/", "headers": { "Accept": "*/*" } } }));
        ev(&i, "Network.requestWillBeSent", json!({ "requestId": "1", "type": "Document", "timestamp": 10.2, "wallTime": 1765400000.2,
            "redirectResponse": { "status": 301, "statusText": "Moved", "headers": { "Location": "https://a.test/" } },
            "request": { "method": "GET", "url": "https://a.test/", "headers": {} } }));
        ev(&i, "Network.requestWillBeSentExtraInfo", json!({ "requestId": "1", "headers": { "cookie": "sid=1" } }));
        ev(&i, "Network.responseReceived", json!({ "requestId": "1", "response": { "status": 200, "statusText": "OK", "mimeType": "text/html", "protocol": "h2", "headers": {} } }));
        ev(&i, "Network.loadingFinished", json!({ "requestId": "1", "timestamp": 10.5, "encodedDataLength": 1234.0 }));
        let st = i.state.lock().unwrap();
        assert_eq!(st.entries.len(), 2);
        assert_eq!((st.entries[0].status, st.entries[0].url.as_str()), (Some(301), "http://a.test/"));
        let second = &st.entries[1];
        assert_eq!((second.status, second.size, second.done), (Some(200), Some(1234.0), true));
        assert_eq!(second.req_headers, vec![("cookie".to_string(), "sid=1".to_string())]);
        assert_eq!(second.duration_ms.map(|d| d.round()), Some(300.0));
    }

    #[test]
    fn a_paused_request_nobody_logged_still_gets_a_row_and_network_then_fills_it_in() {
        let i = insp();
        i.on_event(&json!({ "method": "Fetch.requestPaused", "params": { "requestId": "interception-1", "networkId": "N1",
            "resourceType": "Document", "request": { "method": "GET", "url": "https://pop.test/", "headers": {} } } }));
        assert_eq!(i.state.lock().unwrap().entries.len(), 1);
        ev(&i, "Network.requestWillBeSent", json!({ "requestId": "N1", "timestamp": 5.0, "wallTime": 1.0, "request": { "method": "GET", "url": "https://pop.test/" } }));
        ev(&i, "Network.responseReceived", json!({ "requestId": "N1", "response": { "status": 200, "headers": {} } }));
        let st = i.state.lock().unwrap();
        assert_eq!(st.entries.len(), 1);
        assert_eq!((st.entries[0].status, st.entries[0].session.as_str()), (Some(200), "S1"));
    }

    #[test]
    fn rows_since_a_rev_return_only_what_changed() {
        let i = insp();
        ev(&i, "Network.requestWillBeSent", json!({ "requestId": "1", "timestamp": 1.0, "wallTime": 1.0, "request": { "method": "GET", "url": "https://x/1" } }));
        ev(&i, "Network.requestWillBeSent", json!({ "requestId": "2", "timestamp": 1.0, "wallTime": 1.0, "request": { "method": "GET", "url": "https://x/2" } }));
        let rev = i.rows(0, 0)["rev"].as_u64().unwrap();
        ev(&i, "Network.responseReceived", json!({ "requestId": "1", "response": { "status": 404, "headers": {} } }));
        let r = i.rows(rev, 0);
        let rows = r["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["url"], "https://x/1");
        assert_eq!(rows[0]["status"], 404);
    }

    #[test]
    fn empty_type_list_pauses_every_type_and_a_list_narrows_it() {
        assert!(type_selected(&[], "Image"), "no types chosen means 100%");
        assert!(type_selected(&["XHR".into()], "XHR"));
        assert!(!type_selected(&["XHR".into()], "Image"));
        assert!(filter_matches("", "https://a.test/x"));
        assert!(filter_matches(" API/Login ", "https://a.test/api/login?x=1"));
        assert!(!filter_matches("checkout", "https://a.test/api/login"));
    }

    #[test]
    fn replace_rules_rewrite_header_values_and_report_change() {
        let rules = vec![
            ReplaceRule { on: true, find: "TOKEN_HERE".into(), replace: "secret-123".into(), target: "req_headers".into() },
            ReplaceRule { on: true, find: "gzip, deflate, br".into(), replace: "identity".into(), target: "req_headers".into() },
            ReplaceRule { on: false, find: "Mozilla".into(), replace: "nope".into(), target: "req_headers".into() },
        ];
        let headers = vec![
            ("Authorization".to_string(), "Bearer TOKEN_HERE".to_string()),
            ("Accept-Encoding".to_string(), "gzip, deflate, br".to_string()),
            ("User-Agent".to_string(), "Mozilla/5.0".to_string()),
        ];
        let (out, changed) = apply_header_rules(&rules, &headers, "req_headers");
        assert!(changed);
        assert_eq!(out[0].1, "Bearer secret-123");
        assert_eq!(out[1].1, "identity");
        assert_eq!(out[2].1, "Mozilla/5.0", "disabled rule leaves the value alone");
        let (_, changed2) = apply_header_rules(&rules, &vec![("X".to_string(), "nothing to match".to_string())], "req_headers");
        assert!(!changed2);
    }

    #[test]
    fn paused_request_carries_rule_rewrites_and_a_narrowed_type_skips_others() {
        let i = insp();
        {
            let mut st = i.state.lock().unwrap();
            st.intercept = InterceptCfg {
                on: true,
                filter: String::new(),
                types: vec!["Document".into()],
                rules: vec![ReplaceRule { on: true, find: "PLACEHOLDER".into(), replace: "real".into(), target: "req_headers".into() }],
            };
        }
        // A Document request matches the type filter: it pauses, with the rule already applied.
        let acts = i.on_event(&json!({ "method": "Fetch.requestPaused", "params": {
            "requestId": "fetch-1", "networkId": "N1", "resourceType": "Document",
            "request": { "method": "GET", "url": "https://a.test/", "headers": { "X-Auth": "PLACEHOLDER" } } } }));
        assert!(acts.is_empty(), "a paused request waits, it is not auto-continued");
        let paused = i.paused_list();
        assert_eq!(paused.len(), 1);
        assert_eq!(paused[0].headers, vec![("X-Auth".to_string(), "real".to_string())]);
        assert!(paused[0].rewritten);

        // An Image request does not match the type filter: it is sent on, carrying the rewrite.
        let acts = i.on_event(&json!({ "method": "Fetch.requestPaused", "params": {
            "requestId": "fetch-2", "networkId": "N2", "resourceType": "Image",
            "request": { "method": "GET", "url": "https://a.test/p.gif", "headers": { "X-Auth": "PLACEHOLDER" } } } }));
        assert_eq!(i.paused_list().len(), 1, "the image was not held");
        match acts.as_slice() {
            [Act::Continue { params, .. }] => assert_eq!(params["headers"], json!([{ "name": "X-Auth", "value": "real" }])),
            _ => panic!("expected one continue action carrying the rewrite"),
        }
    }

    #[test]
    fn har_entry_carries_method_status_query_and_post_body() {
        let e = Entry {
            method: "POST".into(), url: "https://a.test/login?next=%2Fhome".into(), status: Some(302), protocol: "h2".into(),
            req_headers: vec![("Content-Type".into(), "application/json".into())], post_data: Some("{\"u\":1}".into()),
            resp_headers: vec![("location".into(), "/home".into())], started: 1765400000.5, duration_ms: Some(42.0), ..Default::default()
        };
        let h = har_of(&[e]);
        let x = &h["log"]["entries"][0];
        assert_eq!(x["startedDateTime"], "2025-12-10T20:53:20.500Z");
        assert_eq!(x["request"]["httpVersion"], "HTTP/2.0");
        assert_eq!(x["request"]["queryString"], json!([{ "name": "next", "value": "/home" }]));
        assert_eq!(x["request"]["postData"], json!({ "mimeType": "application/json", "text": "{\"u\":1}" }));
        assert_eq!((x["response"]["status"].clone(), x["response"]["redirectURL"].clone()), (json!(302), json!("/home")));
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Live check against a real Chrome: `VEILO_CHROME=/path cargo test --lib -- --ignored traffic_live`.
    #[tokio::test]
    #[ignore]
    async fn traffic_live_pause_edit_forward_and_read_body() {
        let chrome = std::env::var("VEILO_CHROME").unwrap_or("/usr/bin/google-chrome".into());
        let srv = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = srv.local_addr().unwrap().port();
        let (seen_tx, mut seen_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = srv.accept().await.unwrap();
                let tx = seen_tx.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let _ = tx.send(head.lines().next().unwrap_or("").to_string());
                    let body = format!("<p>served {}</p>", head.lines().next().unwrap_or(""));
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        let udd = std::env::temp_dir().join(format!("veilo-traffic-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&udd);
        let mut child = tokio::process::Command::new(chrome)
            .args(["--headless=new", "--no-sandbox", "--remote-debugging-port=0", "--no-first-run", "about:blank"])
            .arg(format!("--user-data-dir={}", udd.display()))
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
            .spawn().unwrap();
        let mut ws = None;
        for _ in 0..100 {
            if let Ok(t) = std::fs::read_to_string(udd.join("DevToolsActivePort")) {
                let l: Vec<&str> = t.lines().collect();
                if l.len() >= 2 { ws = Some(format!("ws://127.0.0.1:{}{}", l[0], l[1])); break; }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let insp = attach("live", &ws.expect("DevToolsActivePort")).await.unwrap();
        insp.set_intercept(InterceptCfg { on: true, filter: "original".into(), types: vec!["Document".into()], rules: vec![] }).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // As a user would: type the address into a tab that is already open.
        insp.cdp().unwrap().call(None, "Target.createTarget", json!({ "url": "about:blank" })).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let page = {
            let st = insp.state.lock().unwrap();
            st.sessions.last().cloned().unwrap()
        };
        insp.cdp().unwrap().call(Some(&page), "Page.navigate", json!({ "url": format!("http://127.0.0.1:{port}/original?x=1") })).await.ok();

        let mut paused = None;
        for _ in 0..100 {
            if let Some(p) = insp.state.lock().unwrap().paused.first().cloned() { paused = Some(p); break; }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        if paused.is_none() {
            let st = insp.state.lock().unwrap();
            eprintln!("DEBUG sessions={:?} entries={:?}", st.sessions, st.entries.iter().map(|e| (&e.url, e.status, &e.rtype)).collect::<Vec<_>>());
        }
        let p = paused.expect("the page load should pause");
        assert!(seen_rx.try_recv().is_err(), "nothing may reach the server while paused");
        let mut headers = p.headers.clone();
        headers.push(("X-Veilo".into(), "edited".into()));
        insp.forward(p.id, Some(Edit { method: "GET".into(), url: format!("http://127.0.0.1:{port}/rewritten"), headers, post_data: None })).await.unwrap();
        let line = tokio::time::timeout(std::time::Duration::from_secs(10), seen_rx.recv()).await.unwrap().unwrap();
        assert_eq!(line, "GET /rewritten HTTP/1.1");

        let mut done = None;
        for _ in 0..100 {
            let e = insp.state.lock().unwrap().entries.iter().find(|e| e.done && e.rtype == "Document").cloned();
            if e.is_some() { done = e; break; }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let e = done.expect("the document should finish");
        assert_eq!((e.status, e.edited), (Some(200), true));
        let (body, b64) = insp.body(e.id).await.unwrap();
        assert_eq!((body.as_str(), b64), ("<p>served GET /rewritten HTTP/1.1</p>", false));
        detach("live").await;
        let _ = child.kill().await;
        let _ = std::fs::remove_dir_all(&udd);
    }

    /// Live check that a resp_body rule changes what the page actually renders.
    #[tokio::test]
    #[ignore]
    async fn traffic_live_rewrites_the_response_body_the_page_sees() {
        let chrome = std::env::var("VEILO_CHROME").unwrap_or("/usr/bin/google-chrome".into());
        let srv = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = srv.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = srv.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    let _ = s.read(&mut buf).await;
                    let body = "<html><body><h1>ORIGINAL_MARKER</h1></body></html>";
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        let udd = std::env::temp_dir().join(format!("veilo-traffic-resp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&udd);
        let mut child = tokio::process::Command::new(chrome)
            .args(["--headless=new", "--no-sandbox", "--remote-debugging-port=0", "--no-first-run", "about:blank"])
            .arg(format!("--user-data-dir={}", udd.display()))
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
            .spawn().unwrap();
        let mut ws = None;
        for _ in 0..100 {
            if let Ok(t) = std::fs::read_to_string(udd.join("DevToolsActivePort")) {
                let l: Vec<&str> = t.lines().collect();
                if l.len() >= 2 { ws = Some(format!("ws://127.0.0.1:{}{}", l[0], l[1])); break; }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let insp = attach("resp", &ws.expect("DevToolsActivePort")).await.unwrap();
        // No manual pause; a response-body rule only.
        insp.set_intercept(InterceptCfg {
            on: false, filter: String::new(), types: vec![],
            rules: vec![ReplaceRule { on: true, find: "ORIGINAL_MARKER".into(), replace: "SWAPPED_MARKER".into(), target: "resp_body".into() }],
        }).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        insp.cdp().unwrap().call(None, "Target.createTarget", json!({ "url": "about:blank" })).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let page = { insp.state.lock().unwrap().sessions.last().cloned().unwrap() };
        insp.cdp().unwrap().call(Some(&page), "Page.navigate", json!({ "url": format!("http://127.0.0.1:{port}/") })).await.ok();

        // What the renderer ended up with — proof the browser received the rewritten body.
        let mut rendered = String::new();
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if let Ok(v) = insp.cdp().unwrap().call(Some(&page), "Runtime.evaluate",
                json!({ "expression": "document.body ? document.body.innerText : ''", "returnByValue": true })).await {
                rendered = v["result"]["value"].as_str().unwrap_or("").to_string();
                if rendered.contains("SWAPPED_MARKER") || rendered.contains("ORIGINAL_MARKER") { break; }
            }
        }
        assert!(rendered.contains("SWAPPED_MARKER"), "page should show the rewritten text, got {rendered:?}");
        assert!(!rendered.contains("ORIGINAL_MARKER"), "the original text should be gone");
        let e = insp.state.lock().unwrap().entries.iter().find(|e| e.rtype == "Document" && e.edited).cloned();
        assert!(e.is_some(), "the document row should be marked edited");
        detach("resp").await;
        let _ = child.kill().await;
        let _ = std::fs::remove_dir_all(&udd);
    }
}
