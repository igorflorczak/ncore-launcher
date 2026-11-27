//! Microsoft sign-in (device code flow) → Xbox Live → XSTS → Minecraft services.
//! No client secret and no redirect URI needed. You do need your own Azure
//! "client ID", and Mojang has to approve it (see README).

use anyhow::{anyhow, bail, Result};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::launch::Account;
use crate::paths;

const AUTHORITY: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";
const SCOPE: &str = "XboxLive.signin offline_access";
/// Optional: hard-code your approved Azure client ID here instead of using the in-app setup.
const CLIENT_ID: &str = "";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ───────────── client id ─────────────

pub fn client_id() -> Option<String> {
    if let Ok(v) = std::env::var("NCORE_CLIENT_ID") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return Some(v);
        }
    }
    if let Ok(v) = std::fs::read_to_string(paths::root().join("client_id.txt")) {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return Some(v);
        }
    }
    if !CLIENT_ID.is_empty() {
        return Some(CLIENT_ID.to_string());
    }
    None
}

pub async fn set_client_id(id: &str) -> Result<()> {
    let id = id.trim();
    let ok = id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if !ok {
        bail!("that doesn't look like an application (client) ID. it should look like 12345678-abcd-1234-abcd-1234567890ab");
    }
    tokio::fs::create_dir_all(paths::root()).await?;
    tokio::fs::write(paths::root().join("client_id.txt"), id).await?;
    Ok(())
}

// ───────────── saved account ─────────────

/// NOTE: stored as plain JSON in the app data folder. Fine for a hobby launcher;
/// switch to the OS keyring before shipping to other people.
#[derive(Serialize, Deserialize, Clone)]
pub struct Saved {
    pub refresh_token: String,
    pub mc_token: String,
    pub mc_expires_at: u64,
    pub uuid: String,
    pub name: String,
}

#[derive(Serialize, Clone)]
pub struct Profile {
    pub name: String,
    pub uuid: String,
}

fn account_path() -> PathBuf {
    paths::root().join("account.json")
}

pub async fn load() -> Option<Saved> {
    let bytes = tokio::fs::read(account_path()).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

async fn store(s: &Saved) -> Result<()> {
    tokio::fs::create_dir_all(paths::root()).await?;
    tokio::fs::write(account_path(), serde_json::to_vec_pretty(s)?).await?;
    Ok(())
}

pub async fn logout() {
    let _ = tokio::fs::remove_file(account_path()).await;
}

// ───────────── device code flow ─────────────

#[derive(Serialize, Deserialize, Clone)]
pub struct DeviceCode {
    pub user_code: String,
    pub verification_uri: String,
    pub device_code: String,
    pub interval: u64,
    pub expires_in: u64,
}

pub async fn start_device(client: &Client) -> Result<DeviceCode> {
    let cid = client_id().ok_or_else(|| anyhow!("no client id set up yet"))?;
    let v: Value = client
        .post(format!("{AUTHORITY}/devicecode"))
        .form(&[("client_id", cid.as_str()), ("scope", SCOPE)])
        .send()
        .await?
        .json()
        .await?;
    if let Some(e) = v["error_description"].as_str() {
        bail!("{}", e.lines().next().unwrap_or(e));
    }
    Ok(DeviceCode {
        user_code: v["user_code"].as_str().ok_or_else(|| anyhow!("bad response from microsoft"))?.into(),
        device_code: v["device_code"].as_str().ok_or_else(|| anyhow!("bad response from microsoft"))?.into(),
        verification_uri: v["verification_uri"].as_str().unwrap_or("https://www.microsoft.com/link").into(),
        interval: v["interval"].as_u64().unwrap_or(5),
        expires_in: v["expires_in"].as_u64().unwrap_or(900),
    })
}

/// Polls until the user finishes signing in. `still_current` lets the UI cancel.
pub async fn finish_device(
    client: &Client,
    dc: &DeviceCode,
    still_current: impl Fn() -> bool + Send,
) -> Result<Profile> {
    let cid = client_id().ok_or_else(|| anyhow!("no client id set up yet"))?;
    let deadline = now() + dc.expires_in;
    let mut interval = dc.interval.max(1);
    loop {
        if !still_current() {
            bail!("cancelled");
        }
        if now() > deadline {
            bail!("the code expired. try signing in again.");
        }
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if !still_current() {
            bail!("cancelled");
        }
        let v: Value = client
            .post(format!("{AUTHORITY}/token"))
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", cid.as_str()),
                ("device_code", dc.device_code.as_str()),
            ])
            .send()
            .await?
            .json()
            .await?;
        if let Some(access) = v["access_token"].as_str() {
            let refresh = v["refresh_token"].as_str().unwrap_or_default();
            let saved = minecraft_login(client, access, refresh).await?;
            return Ok(Profile { name: saved.name, uuid: saved.uuid });
        }
        match v["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval += 5,
            Some(_) => {
                let d = v["error_description"].as_str().unwrap_or("sign-in failed");
                bail!("{}", d.lines().next().unwrap_or(d));
            }
            None => bail!("unexpected response from microsoft"),
        }
    }
}

// ───────────── Xbox → XSTS → Minecraft ─────────────

async fn minecraft_login(client: &Client, ms_access: &str, refresh: &str) -> Result<Saved> {
    // 1. Xbox Live
    let xbl: Value = client
        .post("https://user.auth.xboxlive.com/user/authenticate")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={ms_access}")
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let xbl_token = xbl["Token"].as_str().ok_or_else(|| anyhow!("xbox live gave no token"))?;
    let uhs = xbl["DisplayClaims"]["xui"][0]["uhs"]
        .as_str()
        .ok_or_else(|| anyhow!("xbox live gave no user hash"))?;

    // 2. XSTS
    let resp = client
        .post("https://xsts.auth.xboxlive.com/xsts/authorize")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbl_token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        }))
        .send()
        .await?;
    if resp.status() == StatusCode::UNAUTHORIZED {
        let v: Value = resp.json().await.unwrap_or_default();
        let msg = match v["XErr"].as_u64() {
            Some(2148916233) => "this microsoft account has no xbox profile yet. sign in once at minecraft.net to create it.",
            Some(2148916235) => "xbox live isn't available in your country.",
            Some(2148916238) => "this is a child account. an adult has to add it to a microsoft family first.",
            _ => "xbox refused the sign-in.",
        };
        bail!("{msg}");
    }
    let xsts: Value = resp.error_for_status()?.json().await?;
    let xsts_token = xsts["Token"].as_str().ok_or_else(|| anyhow!("xsts gave no token"))?;

    // 3. Minecraft services
    let resp = client
        .post("https://api.minecraftservices.com/authentication/login_with_xbox")
        .json(&json!({ "identityToken": format!("XBL3.0 x={uhs};{xsts_token}") }))
        .send()
        .await?;
    if resp.status() == StatusCode::FORBIDDEN {
        bail!("minecraft rejected this app's client id (403). mojang has to approve it first: https://aka.ms/mce-reviewappid");
    }
    let mc: Value = resp.error_for_status()?.json().await?;
    let mc_token = mc["access_token"].as_str().ok_or_else(|| anyhow!("minecraft gave no token"))?;
    let expires = mc["expires_in"].as_u64().unwrap_or(86400);

    // 4. Profile (also proves the account owns the game)
    let resp = client
        .get("https://api.minecraftservices.com/minecraft/profile")
        .bearer_auth(mc_token)
        .send()
        .await?;
    if resp.status() == StatusCode::NOT_FOUND {
        bail!("this account doesn't own minecraft java edition.");
    }
    let p: Value = resp.error_for_status()?.json().await?;

    let saved = Saved {
        refresh_token: refresh.to_string(),
        mc_token: mc_token.to_string(),
        mc_expires_at: now() + expires,
        uuid: p["id"].as_str().ok_or_else(|| anyhow!("profile has no id"))?.to_string(),
        name: p["name"].as_str().ok_or_else(|| anyhow!("profile has no name"))?.to_string(),
    };
    store(&saved).await?;
    Ok(saved)
}

/// Returns a launch-ready account if the user is signed in (refreshing the
/// token if needed), or None if they aren't.
pub async fn ensure_account(client: &Client) -> Result<Option<Account>> {
    let Some(s) = load().await else { return Ok(None) };
    let s = if s.mc_expires_at > now() + 300 {
        s
    } else {
        let cid = client_id().ok_or_else(|| anyhow!("no client id set up yet"))?;
        let v: Value = client
            .post(format!("{AUTHORITY}/token"))
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", cid.as_str()),
                ("refresh_token", s.refresh_token.as_str()),
                ("scope", SCOPE),
            ])
            .send()
            .await?
            .json()
            .await?;
        let access = v["access_token"]
            .as_str()
            .ok_or_else(|| anyhow!("your sign-in expired. please sign in again."))?;
        let new_refresh = v["refresh_token"].as_str().unwrap_or(s.refresh_token.as_str());
        minecraft_login(client, access, new_refresh).await?
    };
    Ok(Some(Account {
        username: s.name,
        uuid: s.uuid,
        access_token: s.mc_token,
        user_type: "msa".into(),
    }))
}
