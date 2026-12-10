use crate::{settings, store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

static CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();

fn child_slot() -> &'static Mutex<Option<Child>> {
    CHILD.get_or_init(|| Mutex::new(None))
}

#[derive(Debug, Clone, Serialize)]
pub struct AndroidManagerStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub base_url: String,
    pub config_path: String,
}

#[derive(Debug, Clone, Deserialize)]
struct AndroidPostBody {
    #[serde(default)]
    body: Value,
}

fn base_url(s: &settings::Settings) -> String {
    format!(
        "http://{}:{}",
        s.android_manager_host, s.android_manager_port
    )
}

fn status_with(
    s: &settings::Settings,
    child: Option<&Child>,
    externally_running: bool,
) -> Result<AndroidManagerStatus, String> {
    Ok(AndroidManagerStatus {
        running: child.is_some() || externally_running,
        pid: child.and_then(|c| c.id()),
        base_url: base_url(s),
        config_path: store::android_manager_config_path()
            .map_err(|e| e.to_string())?
            .display()
            .to_string(),
    })
}

async fn manager_health_ok(s: &settings::Settings) -> bool {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_millis(700))
        .build()
    {
        Ok(client) => client,
        Err(_) => return false,
    };
    match client.get(format!("{}/health", base_url(s))).send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

async fn ensure_manager_running(s: &settings::Settings) -> Result<(), String> {
    let mut guard = child_slot().lock().await;
    if let Some(child) = guard.as_mut() {
        if child.try_wait().map_err(|e| e.to_string())?.is_none() {
            return Ok(());
        }
        *guard = None;
    }
    if manager_health_ok(s).await {
        return Ok(());
    }
    let child = spawn_sidecar(write_config(s)?).await?;
    *guard = Some(child);
    // The bundled manager unpacks itself on first start, which antivirus scans can slow down.
    for _ in 0..150 {
        if manager_health_ok(s).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    if let Some(mut child) = guard.take() {
        let _ = child.kill().await;
    }
    Err(format!(
        "Android Manager did not become ready at {}",
        base_url(s)
    ))
}

/// Source folder for running the manager with Python in development; None in installed builds.
fn service_workdir() -> Option<PathBuf> {
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent()?.join("android_manager");
    dev.join("android_manager").is_dir().then_some(dev)
}

/// The manager executable the installer puts next to the app (Tauri externalBin).
fn bundled_manager() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ANDROID_MANAGER_BIN") {
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let exe = dir.join(if cfg!(windows) { "android-manager.exe" } else { "android-manager" });
    exe.is_file().then_some(exe)
}

fn write_config(s: &settings::Settings) -> Result<PathBuf, String> {
    let path = store::android_manager_config_path().map_err(|e| e.to_string())?;
    let runtime = if s.android_manager_fake_runtime {
        "fake"
    } else {
        s.android_manager_runtime.as_str()
    };
    let body = serde_json::json!({
        "host": s.android_manager_host,
        "port": s.android_manager_port,
        "runtime": runtime,
        "data_dir": store::android_manager_dir().map_err(|e| e.to_string())?.display().to_string(),
        "fake_runtime": s.android_manager_fake_runtime,
    });
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(path)
}

async fn spawn_sidecar(config_path: PathBuf) -> Result<Child, String> {
    // (program, args before "serve", working dir, show a console window)
    let mut attempts: Vec<(String, Vec<String>, Option<PathBuf>, bool)> = Vec::new();
    if let Some(exe) = bundled_manager() {
        attempts.push((exe.display().to_string(), Vec::new(), None, false));
    }
    if let Some(workdir) = service_workdir() {
        let module = vec!["-m".to_string(), "android_manager".to_string()];
        if let Ok(python) = std::env::var("ANDROID_MANAGER_PYTHON") {
            if !python.trim().is_empty() {
                attempts.push((python, module.clone(), Some(workdir.clone()), true));
            }
        }
        for (prog, pre) in [("python", vec![]), ("py", vec!["-3.11"]), ("py", vec!["-3"]), ("python3", vec![])] {
            let mut args: Vec<String> = pre.into_iter().map(String::from).collect();
            args.extend(module.clone());
            attempts.push((prog.to_string(), args, Some(workdir.clone()), true));
        }
    }
    if attempts.is_empty() {
        return Err("The Android Manager is missing from this installation. Reinstall Veilo Browser from veilonow.io.".into());
    }

    let mut last_error = String::new();
    for (program, prefix_args, workdir, console) in attempts {
        let mut cmd = Command::new(&program);
        cmd.args(prefix_args)
            .arg("serve")
            .arg("--config")
            .arg(&config_path)
            .env("PYTHONUNBUFFERED", "1")
            .kill_on_drop(false);
        if let Some(dir) = &workdir {
            cmd.current_dir(dir);
        }
        #[cfg(target_os = "windows")]
        {
            // CREATE_NEW_CONSOLE for the dev Python run, CREATE_NO_WINDOW for the bundled one.
            cmd.creation_flags(if console { 0x00000010 } else { 0x08000000 });
        }
        #[cfg(not(target_os = "windows"))]
        let _ = console;

        match cmd.spawn() {
            Ok(mut child) => {
                tokio::time::sleep(Duration::from_millis(800)).await;
                match child.try_wait().map_err(|e| e.to_string())? {
                    Some(status) => last_error = format!("{program} exited early with {status}"),
                    None => return Ok(child),
                }
            }
            Err(err) => last_error = format!("{program}: {err}"),
        }
    }
    Err(format!("failed to start Android Manager ({last_error})"))
}

#[tauri::command]
pub async fn android_start() -> Result<AndroidManagerStatus, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    ensure_manager_running(&s).await?;
    let guard = child_slot().lock().await;
    let external = guard.is_none() && manager_health_ok(&s).await;
    status_with(&s, guard.as_ref(), external)
}

#[tauri::command]
pub async fn android_stop() -> Result<AndroidManagerStatus, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let mut guard = child_slot().lock().await;
    if let Some(mut child) = guard.take() {
        let _ = child.kill().await;
    }
    status_with(&s, None, false)
}

#[tauri::command]
pub async fn android_status() -> Result<AndroidManagerStatus, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let mut guard = child_slot().lock().await;
    if let Some(child) = guard.as_mut() {
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            *guard = None;
        }
    }
    let health = guard.is_none() && manager_health_ok(&s).await;
    status_with(&s, guard.as_ref(), health)
}

#[tauri::command]
pub async fn android_validate() -> Result<Value, String> {
    android_get("/validate".into()).await
}

#[tauri::command]
pub async fn android_get(path: String) -> Result<Value, String> {
    let (value, _) = android_request_json("GET", &path, None).await?;
    Ok(value)
}

#[tauri::command]
pub async fn android_post(path: String, body: Value) -> Result<Value, String> {
    let (value, _) = android_request_json("POST", &path, Some(body)).await?;
    Ok(value)
}

#[tauri::command]
pub async fn android_delete(path: String) -> Result<Value, String> {
    let (value, _) = android_request_json("DELETE", &path, None).await?;
    Ok(value)
}

#[tauri::command]
pub fn android_config_path() -> Result<String, String> {
    store::android_manager_config_path()
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn android_screenshot(path: String) -> Result<String, String> {
    let (bytes, _, content_type) = android_request_raw("GET", &path, None).await?;
    if !content_type.contains("image/png") {
        return Err(format!(
            "Android Manager returned non-PNG content-type: {content_type}"
        ));
    }
    let dir = store::android_manager_dir()
        .map_err(|e| e.to_string())?
        .join("screenshots");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != "instances" && *part != "screenshot")
        .last()
        .unwrap_or("android")
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    let out = dir.join(format!("{name}.png"));
    fs::write(&out, bytes).map_err(|e| e.to_string())?;
    Ok(out.display().to_string())
}

pub async fn android_request_json(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<(Value, reqwest::StatusCode), String> {
    let (bytes, status, content_type) = android_request_raw(method, path, body).await?;
    if !content_type.contains("application/json") {
        return Err(format!(
            "Android Manager returned non-JSON content-type: {content_type}"
        ));
    }
    let value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    Ok((value, status))
}

pub async fn android_request_raw(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<(Vec<u8>, reqwest::StatusCode, String), String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let clean = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let url = format!("{}{}", base_url(&s), clean);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let req = match method {
        "POST" => client.post(url),
        "DELETE" => client.delete(url),
        _ => client.get(url),
    };
    let req = if let Some(token) =
        (!s.android_manager_token.is_empty()).then_some(s.android_manager_token)
    {
        req.bearer_auth(token)
    } else {
        req
    };
    let req = if let Some(body) = body {
        req.json(&body)
    } else {
        req
    };
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
    if !status.is_success() {
        return Err(format!(
            "Android Manager API {status}: {}",
            String::from_utf8_lossy(&bytes)
        ));
    }
    Ok((bytes, status, content_type))
}

pub fn unwrap_post_body(value: Option<Value>) -> Option<Value> {
    value.map(
        |v| match serde_json::from_value::<AndroidPostBody>(v.clone()) {
            Ok(wrapper) => wrapper.body,
            Err(_) => v,
        },
    )
}

static PHONE_PROXIES: OnceLock<Mutex<std::collections::HashMap<String, crate::xray::XrayTunnel>>> = OnceLock::new();

/// Local HTTP fronts for phones using a saved proxy; dropping one stops its Xray.
fn phone_proxies() -> &'static Mutex<std::collections::HashMap<String, crate::xray::XrayTunnel>> {
    PHONE_PROXIES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Points a phone at one of the saved proxies (any kind, with or without login) through a
/// local Xray HTTP front, since Android's system proxy only takes a plain HTTP host:port.
#[tauri::command]
pub async fn android_use_saved_proxy(instance_id: String, proxy_id: String) -> Result<Value, String> {
    let p = crate::proxy::get(&proxy_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "That proxy no longer exists in your proxy list.".to_string())?;
    let front = crate::xray::start_http_front(&p).await.map_err(|e| format!("{e:#}"))?;
    let port = front.addr.port();
    // Prove the proxy works from the PC first; otherwise the phone just shows HTTP 503.
    let exit_ip = check_front(port).await.map_err(|e| {
        format!("\"{}\" isn't working right now ({e}). Try it with Test on the Proxies page, or pick another proxy.", p.name)
    })?;
    let body = serde_json::json!({ "host": "127.0.0.1", "port": port, "proxy_id": format!("saved:{proxy_id}") });
    let path = format!("/instances/{instance_id}/set-proxy");
    let (value, status) = android_request_json("POST", &path, Some(body)).await?;
    if !status.is_success() {
        return Err(value.get("detail").and_then(|d| d.as_str()).unwrap_or("The phone did not accept the proxy").to_string());
    }
    phone_proxies().lock().await.insert(instance_id, front);
    let mut value = value;
    value["exit_ip"] = Value::String(exit_ip);
    Ok(value)
}

/// Fetches the exit IP through a local HTTP front, the same way the phone's Chrome will.
async fn check_front(port: u16) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).map_err(|e| e.to_string())?)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get("https://api.ipify.org").send().await.map_err(|e| {
        let mut msg = e.to_string();
        let mut src = std::error::Error::source(&e);
        while let Some(inner) = src {
            msg = format!("{msg}: {inner}");
            src = inner.source();
        }
        msg
    })?;
    if !resp.status().is_success() {
        return Err(format!("the proxy answered {}", resp.status()));
    }
    resp.text().await.map(|t| t.trim().to_string()).map_err(|e| e.to_string())
}

/// Clears a phone's proxy and stops its local front, if it had one.
#[tauri::command]
pub async fn android_clear_proxy(instance_id: String) -> Result<Value, String> {
    phone_proxies().lock().await.remove(&instance_id);
    let (value, status) =
        android_request_json("POST", &format!("/instances/{instance_id}/clear-proxy"), Some(serde_json::json!({}))).await?;
    if !status.is_success() {
        return Err(value.get("detail").and_then(|d| d.as_str()).unwrap_or("Could not clear the proxy").to_string());
    }
    Ok(value)
}

// ---- Traffic (beta): inspect every app on a phone ----

static PHONE_INSPECTORS: OnceLock<Mutex<std::collections::HashMap<String, crate::mitm::Listeners>>> = OnceLock::new();

fn phone_inspectors() -> &'static Mutex<std::collections::HashMap<String, crate::mitm::Listeners>> {
    PHONE_INSPECTORS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Key the Traffic page uses for a phone.
pub fn inspect_key(instance_id: &str) -> String {
    format!("android:{instance_id}")
}

/// The proxy the phone uses now, as plain HTTP host:port the inspector can forward through.
async fn phone_upstream(instance_id: &str) -> Result<Option<String>, String> {
    if let Some(front) = phone_proxies().lock().await.get(instance_id) {
        return Ok(Some(front.addr.to_string()));
    }
    let (list, status) = android_request_json("GET", "/instances", None).await?;
    let inst = list
        .as_array()
        .and_then(|a| a.iter().find(|i| i.get("id").and_then(|v| v.as_str()) == Some(instance_id)))
        .filter(|_| status.is_success())
        .ok_or_else(|| "That phone no longer exists.".to_string())?;
    match inst.get("proxy_id").and_then(|v| v.as_str()) {
        None | Some("") => Ok(None),
        Some(p) if p.starts_with("saved:") => Err(
            "This phone's saved proxy isn't running in this app session. Pick its proxy again on the Android page, then start inspecting.".into(),
        ),
        Some(p) => Ok(Some(p.replace("localhost", "127.0.0.1"))),
    }
}

/// Starts the inspector, trusts its CA on the phone and sends the phone's web traffic to it.
#[tauri::command]
pub async fn android_inspect_start(instance_id: String) -> Result<Value, String> {
    let key = inspect_key(&instance_id);
    if crate::traffic::get(&key).is_some() {
        return Ok(serde_json::json!({ "ok": true, "already": true }));
    }
    let dir = crate::store::config_root().map_err(|e| e.to_string())?.join("inspector");
    let ca = std::sync::Arc::new(crate::mitm::Ca::load_or_create(&dir).map_err(|e| format!("{e:#}"))?);
    let cert_name = ca.android_file_name().map_err(|e| format!("{e:#}"))?;
    let upstream = phone_upstream(&instance_id).await?;
    let mitm = std::sync::Arc::new(crate::mitm::Mitm::new(ca.clone(), upstream).map_err(|e| format!("{e:#}"))?);
    let insp = crate::traffic::Inspector::new_mitm(mitm.clone());
    let ls = mitm.listen(insp.clone()).await.map_err(|e| format!("{e:#}"))?;
    let body = serde_json::json!({
        "cert_pem": ca.cert_pem, "cert_name": cert_name,
        "port_https": ls.https.port(), "port_http": ls.http.port(),
    });
    let (value, status) = android_request_json("POST", &format!("/instances/{instance_id}/inspect/start"), Some(body)).await?;
    if !status.is_success() {
        return Err(value.get("detail").and_then(|d| d.as_str()).unwrap_or("The phone didn't accept the inspector").to_string());
    }
    crate::traffic::register(&key, insp);
    phone_inspectors().lock().await.insert(key, ls);
    Ok(value)
}

/// Removes the redirect from the phone and restores its proxy. The CA stays trusted until the
/// phone restarts.
#[tauri::command]
pub async fn android_inspect_stop(instance_id: String) -> Result<(), String> {
    let key = inspect_key(&instance_id);
    crate::traffic::detach(&key).await;
    let res = android_request_json("POST", &format!("/instances/{instance_id}/inspect/stop"), Some(serde_json::json!({}))).await;
    phone_inspectors().lock().await.remove(&key);
    let (value, status) = res?;
    if !status.is_success() {
        return Err(value.get("detail").and_then(|d| d.as_str()).unwrap_or("Couldn't undo the redirect on the phone").to_string());
    }
    Ok(())
}

/// Which phones have a live saved-proxy front in this app session.
#[tauri::command]
pub async fn android_proxy_fronts() -> Vec<String> {
    phone_proxies().lock().await.keys().cloned().collect()
}
