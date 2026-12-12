//! Veilo account sign-in and subscription license.
//! veilonow.io signs a short-lived license (ECDSA P-256 / SHA-256) that is checked here
//! before every launch, so the app keeps working offline until the license's `exp`.

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use p256::ecdsa::{signature::Verifier, DerSignature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// veilonow.io license key (SubjectPublicKeyInfo DER), from browser-api.php?action=pubkey.
const LICENSE_KEY_SPKI: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE/hRQ3fJlvt/5+JARtwg3TYFee9SIqFK4w53pJQ6+ylFqcu547m6Q/TyQXTG94VpdB9VtG6iM7OHp65zqAhNrlQ==";
const DEFAULT_API: &str = "https://veilonow.io/browser-api.php";
/// Refresh well before the 7-day license runs out.
pub const REFRESH_EVERY_SECS: u64 = 6 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct License {
    pub sub: u64,
    pub email: String,
    pub plan: String,
    pub profiles: u32,
    pub until: u64,
    pub device: String,
    pub iat: u64,
    pub exp: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AccountFile {
    device_id: String,
    token: Option<String>,
    license: Option<String>,
    /// Invite-only features the shop turned on for this account, e.g. "iphone".
    #[serde(default)]
    features: Vec<String>,
    /// None for accounts from before email confirmation; treated as verified.
    #[serde(default)]
    email_verified: Option<bool>,
    /// A one-time message from the last sign-in, e.g. why the trial did not start.
    #[serde(default)]
    notice: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AccountStatus {
    pub signed_in: bool,
    pub valid: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
    pub profiles: u32,
    pub until: u64,
    pub buy_url: String,
    pub reason: Option<String>,
    pub features: Vec<String>,
    /// False only when the shop says this account's email is not confirmed yet.
    pub email_verified: bool,
    /// A message to show once, e.g. "this computer already used a free trial".
    pub notice: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn b64url(s: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .context("license is not base64url")
}

/// Signature and computer check only; time is checked by verify_with.
fn verify_signed(key_spki_b64: &str, license: &str, device: &str) -> Result<License> {
    let der = base64::engine::general_purpose::STANDARD.decode(key_spki_b64)?;
    let key = VerifyingKey::from_public_key_der(&der).context("bad license key")?;
    let (payload_b64, sig_b64) = license.split_once('.').context("malformed license")?;
    let payload = b64url(payload_b64)?;
    let sig =
        DerSignature::try_from(b64url(sig_b64)?.as_slice()).context("bad license signature")?;
    key.verify(&payload, &sig)
        .context("license signature does not match")?;
    let lic: License = serde_json::from_slice(&payload).context("unreadable license")?;
    if lic.device != device {
        bail!("license belongs to another computer");
    }
    Ok(lic)
}

fn verify_with(key_spki_b64: &str, license: &str, device: &str, at: u64) -> Result<License> {
    let lic = verify_signed(key_spki_b64, license, device)?;
    if at >= lic.exp {
        bail!(if at >= lic.until {
            "Your Veilo Browser subscription has ended"
        } else {
            "Connect to the internet so Veilo Browser can check your subscription"
        });
    }
    Ok(lic)
}

fn api_base() -> String {
    std::env::var("VEILO_ACCOUNT_API").unwrap_or_else(|_| DEFAULT_API.to_string())
}

fn account_path() -> Result<PathBuf> {
    Ok(crate::store::config_root()?.join("account.json"))
}

fn load() -> AccountFile {
    let mut f: AccountFile = account_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if f.device_id.is_empty() {
        f.device_id = uuid::Uuid::new_v4().simple().to_string();
        let _ = save(&f);
    }
    f
}

fn save(f: &AccountFile) -> Result<()> {
    std::fs::write(account_path()?, serde_json::to_vec_pretty(f)?)?;
    Ok(())
}

/// The valid license for this computer, or why there is none.
pub fn current() -> Result<License> {
    let f = load();
    let Some(lic) = f.license.as_deref() else {
        bail!("Sign in to your Veilo account to use Veilo Browser");
    };
    verify_with(LICENSE_KEY_SPKI, lic, &f.device_id, now())
}

/// Launch gate: a valid license and no more profiles than the plan allows.
pub fn ensure_can_launch() -> Result<()> {
    let lic = current()?;
    // Counts Trash too, so trash-and-restore can't dodge the plan limit.
    let count = crate::profile::count_for_limit()?;
    if count > lic.profiles as usize {
        bail!(
            "Your {} plan allows {} profiles and you have {count}, including the Trash. Permanently delete some (empty the Trash to free them) or upgrade at veilonow.io/browser.php",
            lic.plan,
            lic.profiles
        );
    }
    Ok(())
}

pub fn status() -> AccountStatus {
    let f = load();
    let parsed = current();
    let buy_url = "https://veilonow.io/browser.php#pricing".to_string();
    match parsed {
        Ok(l) => AccountStatus {
            signed_in: true,
            valid: true,
            email: Some(l.email),
            plan: Some(l.plan),
            profiles: l.profiles,
            until: l.until,
            buy_url,
            reason: None,
            features: f.features.clone(),
            email_verified: f.email_verified.unwrap_or(true),
            notice: f.notice.clone(),
        },
        Err(e) => {
            // An expired license still says who is signed in and what they had.
            let stale = f.license.as_deref().and_then(|s| {
                let p = s.split_once('.')?.0;
                serde_json::from_slice::<License>(&b64url(p).ok()?).ok()
            });
            AccountStatus {
                signed_in: f.token.is_some(),
                valid: false,
                email: stale.as_ref().map(|l| l.email.clone()),
                plan: stale.as_ref().map(|l| l.plan.clone()),
                profiles: stale.as_ref().map_or(0, |l| l.profiles),
                until: stale.as_ref().map_or(0, |l| l.until),
                buy_url,
                reason: Some(e.to_string()),
                features: Vec::new(),
                email_verified: f.email_verified.unwrap_or(true),
                notice: f.notice.clone(),
            }
        }
    }
}

#[derive(Deserialize)]
struct ApiReply {
    token: Option<String>,
    license: Option<String>,
    error: Option<String>,
    #[serde(default)]
    signed_out: bool,
    #[serde(default)]
    account: Option<serde_json::Value>,
    #[serde(default)]
    notice: Option<String>,
}

fn features_of(account: &Option<serde_json::Value>) -> Vec<String> {
    account
        .as_ref()
        .and_then(|a| a.get("features"))
        .and_then(|f| f.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// None when the shop reply omits the flag (older shop), so status defaults to verified.
fn verified_of(account: &Option<serde_json::Value>) -> Option<bool> {
    account.as_ref()?.get("email_verified")?.as_bool()
}

async fn post(action: &str, body: serde_json::Value, token: Option<&str>) -> Result<ApiReply> {
    let mut req = reqwest::Client::builder()
        .user_agent(concat!("veilo-browser/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(20))
        .build()?
        .post(format!("{}?action={action}", api_base()))
        .json(&body);
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let resp = req.send().await.context("Could not reach veilonow.io")?;
    let reply: ApiReply = resp
        .json()
        .await
        .context("Unexpected reply from veilonow.io")?;
    Ok(reply)
}

pub async fn login(email: &str, password: &str) -> Result<AccountStatus> {
    let mut f = load();
    let device_name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Computer".into());
    let mid = crate::machine_id::collect();
    let r = post(
        "login",
        serde_json::json!({ "email": email, "password": password,
            "device_id": f.device_id, "device_name": device_name,
            "machine_signals": mid.signals, "machine_id": mid.composite }),
        None,
    )
    .await?;
    if let Some(e) = r.error {
        bail!(e);
    }
    let (Some(token), Some(license)) = (r.token, r.license) else {
        bail!("Unexpected reply from veilonow.io");
    };
    // An account without a running plan still signs in; status() then offers the plans.
    let lic = verify_signed(LICENSE_KEY_SPKI, &license, &f.device_id)?;
    f.token = Some(token);
    f.license = Some(license);
    f.features = features_of(&r.account);
    f.email_verified = verified_of(&r.account);
    f.notice = r.notice;
    save(&f)?;
    // Point local storage at this account, fold in any pre-cloud profiles, and sync.
    let _ = crate::store::set_active_account(Some(&lic.sub.to_string()));
    let _ = crate::store::migrate_legacy_into_active();
    let _ = sync_profiles().await;
    Ok(status())
}

/// Parse the account id (license `sub`) from a license string without verifying it.
fn account_of(license: &str) -> Option<String> {
    let payload = license.split_once('.')?.0;
    let lic: License = serde_json::from_slice(&b64url(payload).ok()?).ok()?;
    Some(lic.sub.to_string())
}

/// Fetches a fresh license. Network errors keep the stored one; a revoked session clears it.
pub async fn refresh() -> Result<AccountStatus> {
    let mut f = load();
    let Some(token) = f.token.clone() else {
        return Ok(status());
    };
    let r = post(
        "status",
        serde_json::json!({ "token": token }),
        Some(&token),
    )
    .await?;
    if r.signed_out {
        f.token = None;
        f.license = None;
        f.features.clear();
        f.email_verified = None;
        f.notice = None;
        save(&f)?;
        let _ = crate::store::set_active_account(None);
    } else if let Some(l) = r.license {
        let account = account_of(&l);
        f.license = Some(l);
        f.features = features_of(&r.account);
        f.email_verified = verified_of(&r.account);
        // The login notice is one-time; refresh clears it once the status is fresh.
        f.notice = None;
        save(&f)?;
        if let Some(acct) = account {
            let _ = crate::store::set_active_account(Some(&acct));
            let _ = crate::store::migrate_legacy_into_active();
            let _ = sync_profiles().await;
        }
    } else if let Some(e) = r.error {
        bail!(e);
    }
    Ok(status())
}

#[derive(Debug, Serialize)]
pub struct VeiloSync {
    pub added: usize,
    pub updated: usize,
    pub total: usize,
    pub active: bool,
    pub buy_url: String,
    pub manage_url: String,
}

/// Pulls the account's Veilo connections into the proxy list.
pub async fn sync_veilo_proxies() -> Result<VeiloSync> {
    let token = load().token.context("Sign in first")?;
    let resp = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .build()?
        .post(format!("{}?action=proxies", api_base()))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "token": token }))
        .send()
        .await
        .context("Could not reach veilonow.io")?;
    let v: serde_json::Value = resp
        .json()
        .await
        .context("Unexpected reply from veilonow.io")?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        bail!(e.to_string());
    }
    let links: Vec<crate::proxy::VeiloLink> =
        serde_json::from_value(v["links"].clone()).context("Unexpected reply from veilonow.io")?;
    let (added, updated) = crate::proxy::sync_veilo(&links)?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    Ok(VeiloSync {
        added,
        updated,
        total: links.len(),
        active: v["active"].as_bool().unwrap_or(false),
        buy_url: s("buy_url"),
        manage_url: s("manage_url"),
    })
}

#[derive(Debug, Serialize)]
pub struct PremiumSync {
    pub added: usize,
    pub owned: usize,
    pub available: u64,
    pub wallet_cents: i64,
    pub shop_url: String,
}

/// Downloads the premium fingerprints this account bought into the local library.
pub async fn sync_premium() -> Result<PremiumSync> {
    let token = load().token.context("Sign in first")?;
    let resp = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .build()?
        .post(format!("{}?action=fingerprints", api_base()))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "token": token }))
        .send()
        .await
        .context("Could not reach veilonow.io")?;
    let v: serde_json::Value = resp
        .json()
        .await
        .context("Unexpected reply from veilonow.io")?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        bail!(e.to_string());
    }
    let owned: Vec<crate::fingerprints::LibraryEntry> =
        serde_json::from_value(v["owned"].clone()).context("Unexpected reply from veilonow.io")?;
    let mut added = 0;
    for e in &owned {
        if !e.id.starts_with("premium-") {
            continue;
        }
        if crate::fingerprints::save_entry(e)? {
            added += 1;
        }
    }
    Ok(PremiumSync {
        added,
        owned: owned.len(),
        available: v["available"].as_u64().unwrap_or(0),
        wallet_cents: v["wallet_cents"].as_i64().unwrap_or(0),
        shop_url: v["shop_url"]
            .as_str()
            .unwrap_or("https://veilonow.io/fingerprints.php")
            .to_string(),
    })
}

/// The daily fingerprint pipeline lives in fp.php next to browser-api.php.
fn fp_base() -> String {
    api_base().replace("browser-api.php", "fp.php")
}

#[derive(Debug, Serialize)]
pub struct FpCatalogSync {
    pub free_added: usize,
    pub free_total: usize,
    pub premium_dates: std::collections::HashMap<String, String>,
}

/// Pulls the day's generated free presets into the library and returns premium sale
/// dates (keyed by `premium-<code>`) so the UI can show "on sale since".
pub async fn sync_fp_catalog() -> Result<FpCatalogSync> {
    let token = load().token.context("Sign in first")?;
    let v: serde_json::Value = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .build()?
        .post(format!("{}?action=fp_catalog", fp_base()))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "token": token }))
        .send()
        .await
        .context("Could not reach veilonow.io")?
        .json()
        .await
        .context("Unexpected reply from veilonow.io")?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        bail!(e.to_string());
    }
    let free: Vec<crate::fingerprints::LibraryEntry> =
        serde_json::from_value(v["free"].clone()).unwrap_or_default();
    let mut free_added = 0;
    for e in &free {
        if e.id.starts_with("premium-") {
            continue;
        }
        if crate::fingerprints::save_entry(e)? {
            free_added += 1;
        }
    }
    let premium_dates =
        serde_json::from_value(v.get("premium_dates").cloned().unwrap_or_default())
            .unwrap_or_default();
    Ok(FpCatalogSync { free_added, free_total: free.len(), premium_dates })
}

/// Reports this app's version so the admin can see which build each computer runs.
pub async fn report_version() -> Result<()> {
    let token = load().token.context("Sign in first")?;
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?
        .post(format!("{}?action=report_version", fp_base()))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "token": token, "app_version": env!("CARGO_PKG_VERSION") }))
        .send()
        .await
        .context("Could not reach veilonow.io")?;
    Ok(())
}

/// POSTs a signed-in action and returns its JSON, turning the shop's `error` into an Err.
async fn authed(action: &str, body: serde_json::Value) -> Result<serde_json::Value> {
    let token = load().token.context("Sign in first")?;
    let mut body = body;
    body["token"] = serde_json::Value::String(token.clone());
    let v: serde_json::Value = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .build()?
        .post(format!("{}?action={action}", api_base()))
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await
        .context("Could not reach veilonow.io")?
        .json()
        .await
        .context("Unexpected reply from veilonow.io")?;
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        bail!(e.to_string());
    }
    Ok(v)
}

/// Browser plan, wallet, proxy data and the premium catalog, as the shop sends them.
pub async fn overview() -> Result<serde_json::Value> {
    authed("overview", serde_json::json!({})).await
}

/// Asks the shop to email the account's confirmation link again.
pub async fn resend_verification() -> Result<()> {
    authed("resend_verification", serde_json::json!({})).await?;
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct FpGate {
    pub allowed: bool,
    pub trial: bool,
    pub used: u32,
    pub limit: u32,
}

/// Whether a trial account may run another free fingerprint today. Fails open:
/// a signed-out account or any network error returns allowed, so launches never
/// break on a blip; only a definite trial-over-limit reply blocks.
pub async fn fp_gate(fingerprint_id: &str) -> FpGate {
    let open = FpGate { allowed: true, trial: false, used: 0, limit: 0 };
    if load().token.is_none() {
        return open;
    }
    match authed("fp_use", serde_json::json!({ "fingerprint_id": fingerprint_id })).await {
        Ok(v) => FpGate {
            allowed: v.get("allowed").and_then(|b| b.as_bool()).unwrap_or(true),
            trial: v.get("trial").and_then(|b| b.as_bool()).unwrap_or(false),
            used: v.get("used").and_then(|n| n.as_u64()).unwrap_or(0) as u32,
            limit: v.get("limit").and_then(|n| n.as_u64()).unwrap_or(0) as u32,
        },
        Err(_) => open,
    }
}

#[derive(Debug, Serialize)]
pub struct PremiumPurchase {
    pub bought: usize,
    pub charged_cents: i64,
    pub wallet_cents: i64,
    pub added: usize,
}

/// Buys premium fingerprints from the wallet, then downloads them into the library.
pub async fn buy_premium(codes: Vec<String>) -> Result<PremiumPurchase> {
    let v = authed("buy_fingerprints", serde_json::json!({ "codes": codes })).await?;
    let sync = sync_premium().await?;
    Ok(PremiumPurchase {
        bought: v["bought"].as_array().map_or(0, |a| a.len()),
        charged_cents: v["charged_cents"].as_i64().unwrap_or(0),
        wallet_cents: v["wallet_cents"].as_i64().unwrap_or(sync.wallet_cents),
        added: sync.added,
    })
}

pub async fn logout() -> Result<AccountStatus> {
    let mut f = load();
    if let Some(token) = f.token.take() {
        let _ = post(
            "logout",
            serde_json::json!({ "token": token }),
            Some(&token),
        )
        .await;
    }
    f.license = None;
    save(&f)?;
    // Signed out: stop showing this account's profiles (they stay under its folder).
    let _ = crate::store::set_active_account(None);
    Ok(status())
}

/// Push every local profile (temporary ones excluded) and any queued deletions to the
/// cloud, then clear the tombstones the cloud accepted. No-op when signed out.
pub async fn push_local_profiles() -> Result<()> {
    if crate::store::active_account().is_none() {
        return Ok(());
    }
    let profiles = crate::profile::all_for_push()?;
    let tombs = crate::store::tombstones()?;
    if profiles.is_empty() && tombs.is_empty() {
        return Ok(());
    }
    let payload: Vec<serde_json::Value> = profiles
        .iter()
        .map(|(id, data)| serde_json::json!({ "profile_id": id, "data": data }))
        .collect();
    authed(
        "profiles_push",
        serde_json::json!({ "profiles": payload, "deleted": tombs }),
    )
    .await?;
    crate::store::clear_tombstones(&tombs)?;
    Ok(())
}

/// Pull the account's profiles (server authoritative), apply cloud deletions, then push
/// up any local-only profiles and queued deletions so the two sides converge.
pub async fn sync_profiles() -> Result<()> {
    if crate::store::active_account().is_none() {
        return Ok(());
    }
    let v = authed("profiles_pull", serde_json::json!({})).await?;
    if let Some(arr) = v.get("profiles").and_then(|p| p.as_array()) {
        for e in arr {
            let id = e.get("profile_id").and_then(|i| i.as_str()).unwrap_or("");
            if id.is_empty() {
                continue;
            }
            if e.get("deleted").and_then(|d| d.as_bool()).unwrap_or(false) {
                let _ = crate::profile::delete_local(id);
            } else if let Some(data) = e.get("data") {
                if !data.is_null() {
                    let _ = crate::profile::write_from_cloud(id, data);
                }
            }
        }
    }
    push_local_profiles().await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Signed by a local copy of veilonow.io's browser-api.php with this throwaway key.
    const TEST_KEY: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEPUxboR/b5AAsvo0V8BZB04DW8X133viFlYSNp0zW4rLEVPUc6PLTUdp6YVASOkWcXcgASoRV494plhOegAOARg==";
    const TEST_LICENSE: &str = "eyJ2IjoxLCJzdWIiOjEsImVtYWlsIjoidEB4LmlvIiwicGxhbiI6IlBybyIsInByb2ZpbGVzIjo1MCwidW50aWwiOjE3OTk1NjA1MjYsImRldmljZSI6ImRldjEiLCJpYXQiOjE3OTY3MDk1MDQsImV4cCI6MTc5NzMxNDMwNH0.MEUCIFsggfSRWimiR4UQL6iLCiscQGME9KzCh9-QKpTXpTIpAiEA8RPAVF3A21HLS0EKvGArI6JOiL2Y2D28shU2d3M8VgE";
    const IAT: u64 = 1_796_709_504;
    const EXP: u64 = 1_797_314_304;

    #[test]
    fn server_signed_license_verifies_and_parses() {
        let l = verify_with(TEST_KEY, TEST_LICENSE, "dev1", IAT + 60).unwrap();
        assert_eq!(
            (l.email.as_str(), l.plan.as_str(), l.profiles, l.exp),
            ("t@x.io", "Pro", 50, EXP)
        );
    }

    #[test]
    fn tampered_payload_is_rejected() {
        let (p, s) = TEST_LICENSE.split_once('.').unwrap();
        let mut json = String::from_utf8(b64url(p).unwrap()).unwrap();
        json = json.replace("\"profiles\":50", "\"profiles\":999");
        let forged = format!(
            "{}.{s}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        );
        let err = verify_with(TEST_KEY, &forged, "dev1", IAT + 60).unwrap_err();
        assert_eq!(err.to_string(), "license signature does not match");
    }

    #[test]
    fn other_device_and_expiry_are_rejected() {
        let err = verify_with(TEST_KEY, TEST_LICENSE, "dev2", IAT + 60).unwrap_err();
        assert_eq!(err.to_string(), "license belongs to another computer");
        let err = verify_with(TEST_KEY, TEST_LICENSE, "dev1", EXP).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Connect to the internet so Veilo Browser can check your subscription"
        );
    }

    #[test]
    fn production_key_parses() {
        let der = base64::engine::general_purpose::STANDARD
            .decode(LICENSE_KEY_SPKI)
            .unwrap();
        VerifyingKey::from_public_key_der(&der).unwrap();
    }
}
