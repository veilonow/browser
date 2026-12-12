//! Profile warm-up: drive a short headless run of the profile through a handful
//! of everyday sites so it carries real history and cookies before first use — a
//! brand-new profile that has never been anywhere is itself a weak signal.

use crate::{launch, settings};
use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio_tungstenite::tungstenite::Message;

/// Live per-page progress the UI shows while a warm-up runs.
#[derive(Debug, Clone, Serialize)]
struct WarmupProgress {
    profile_id: String,
    url: String,
    index: usize,
    total: usize,
    ok: bool,
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Everyday, cookie-setting, low-risk sites a warm-up visits by default.
pub fn default_sites() -> Vec<String> {
    [
        "https://www.google.com",
        "https://www.youtube.com",
        "https://www.wikipedia.org",
        "https://www.reddit.com",
        "https://www.amazon.com",
        "https://www.bing.com",
        "https://www.nytimes.com",
        "https://www.weather.com",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[derive(Serialize)]
pub struct WarmupReport {
    pub visited: usize,
    pub failed: usize,
}

/// Seconds to dwell on each page, clamped so a stray setting can't hang or race.
fn dwell(secs: u64) -> Duration {
    Duration::from_secs(secs.clamp(2, 30))
}

/// The sites and per-page dwell for a run, from Settings with sane fallbacks.
pub fn plan() -> (Vec<String>, Duration) {
    let s = settings::load().unwrap_or_default();
    let sites = if s.warmup_sites.is_empty() {
        default_sites()
    } else {
        s.warmup_sites
    };
    let secs = if s.warmup_dwell_secs == 0 {
        8
    } else {
        s.warmup_dwell_secs
    };
    (sites, dwell(secs))
}

/// Warm up a profile. Must not already be open (the engine is single-instance
/// per user-data dir). Launches headless with automation on, visits each site,
/// then closes the browser.
pub async fn warm_up(app: &AppHandle, profile_id: &str) -> Result<WarmupReport> {
    anyhow::ensure!(
        !crate::is_profile_running(profile_id),
        "Close this profile's window first — warm-up runs its own private session."
    );
    let (sites, dwell) = plan();
    let out = launch::launch_profile(profile_id, true, true)
        .await
        .context("start the profile for warm-up")?;
    let ws_url = out
        .cdp
        .ok_or_else(|| anyhow!("the browser started but never opened its automation port"))?
        .web_socket_debugger_url;
    run_cdp(app, profile_id, &ws_url, &sites, dwell).await
}

async fn run_cdp(app: &AppHandle, profile_id: &str, ws_url: &str, sites: &[String], dwell: Duration) -> Result<WarmupReport> {
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(20),
        tokio_tungstenite::connect_async(ws_url),
    )
    .await
    .context("connect to the browser")?
    .context("connect to the browser")?;
    let mut next_id = 0u64;

    let target = call(
        &mut ws,
        &mut next_id,
        None,
        "Target.createTarget",
        json!({ "url": "about:blank" }),
    )
    .await?;
    let target_id = target["targetId"]
        .as_str()
        .ok_or_else(|| anyhow!("no targetId"))?
        .to_string();
    let att = call(
        &mut ws,
        &mut next_id,
        None,
        "Target.attachToTarget",
        json!({ "targetId": target_id, "flatten": true }),
    )
    .await?;
    let session = att["sessionId"]
        .as_str()
        .ok_or_else(|| anyhow!("no sessionId"))?
        .to_string();
    let _ = call(
        &mut ws,
        &mut next_id,
        Some(&session),
        "Page.enable",
        json!({}),
    )
    .await;

    let (mut visited, mut failed) = (0usize, 0usize);
    let total = sites.len();
    for (i, url) in sites.iter().enumerate() {
        let ok = call(
            &mut ws,
            &mut next_id,
            Some(&session),
            "Page.navigate",
            json!({ "url": url }),
        )
        .await
        .is_ok();
        // Tell the UI which page is being warmed up, live.
        let _ = app.emit(
            "warmup:progress",
            WarmupProgress { profile_id: profile_id.to_string(), url: url.clone(), index: i + 1, total, ok },
        );
        if ok {
            visited += 1;
            tokio::time::sleep(dwell).await;
        } else {
            failed += 1;
        }
    }
    // Shut the headless run down cleanly; there is no window for the user to close.
    let _ = call(&mut ws, &mut next_id, None, "Browser.close", json!({})).await;
    Ok(WarmupReport { visited, failed })
}

/// Send one CDP method and wait for the reply with its id, skipping events and
/// other ids. Times out so a wedged page can't hang the warm-up.
async fn call(
    ws: &mut Ws,
    next_id: &mut u64,
    session: Option<&str>,
    method: &str,
    params: Value,
) -> Result<Value> {
    *next_id += 1;
    let id = *next_id;
    let mut msg = json!({ "id": id, "method": method, "params": params });
    if let Some(s) = session {
        msg["sessionId"] = json!(s);
    }
    ws.send(Message::Text(msg.to_string()))
        .await
        .map_err(|_| anyhow!("the browser closed"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let m = tokio::time::timeout(left, ws.next())
            .await
            .map_err(|_| anyhow!("{method}: the browser didn't answer"))?
            .ok_or_else(|| anyhow!("{method}: the browser closed"))?
            .map_err(|_| anyhow!("{method}: the browser closed"))?;
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t)?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(e) = v.get("error") {
                    return Err(anyhow!(
                        "{method}: {}",
                        e.get("message").and_then(Value::as_str).unwrap_or("error")
                    ));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_sites_are_all_https_and_nonempty() {
        let s = default_sites();
        assert!(s.len() >= 5);
        assert!(s.iter().all(|u| u.starts_with("https://")));
    }

    #[test]
    fn dwell_is_clamped_both_ways() {
        assert_eq!(dwell(0), Duration::from_secs(2));
        assert_eq!(dwell(6), Duration::from_secs(6));
        assert_eq!(dwell(9999), Duration::from_secs(30));
    }
}
