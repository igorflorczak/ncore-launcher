mod auth;
mod instance;
mod launch;
mod modrinth;
mod mojang;
mod paths;
mod util;

use instance::Instance;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, State};
use util::err;

struct Http(reqwest::Client);
/// Bumped whenever a sign-in starts or is cancelled, so stale polls stop.
struct AuthGen(AtomicU64);

type Res<T> = Result<T, String>;

// ───────────── versions & instances ─────────────

#[tauri::command]
async fn list_versions(http: State<'_, Http>, snapshots: bool) -> Res<Vec<mojang::ManifestEntry>> {
    let m = mojang::fetch_manifest(&http.0).await.map_err(err)?;
    Ok(m.versions
        .into_iter()
        .filter(|v| snapshots || v.kind == "release")
        .collect())
}

#[tauri::command]
async fn list_instances() -> Res<Vec<Instance>> {
    instance::list().await.map_err(err)
}

#[tauri::command]
async fn create_instance(name: String, mc_version: String, loader: String) -> Res<Instance> {
    if name.trim().is_empty() {
        return Err("give the instance a name.".into());
    }
    instance::create(&name, &mc_version, &loader).await.map_err(err)
}

#[tauri::command]
async fn delete_instance(id: String) -> Res<()> {
    instance::delete(&id).await.map_err(err)
}

// ───────────── launching ─────────────

#[tauri::command]
async fn launch_instance(
    app: AppHandle,
    http: State<'_, Http>,
    id: String,
    username: Option<String>,
) -> Res<()> {
    let mut inst = instance::load(&id).await.map_err(err)?;
    let prepared = mojang::prepare(&app, &http.0, &mut inst).await.map_err(err)?;

    // Signed in with Microsoft? Use that. Otherwise fall back to an offline name.
    let acct = match auth::ensure_account(&http.0).await.map_err(err)? {
        Some(a) => a,
        None => {
            let name = username.unwrap_or_default();
            let name = name.trim();
            if name.is_empty() || name.len() > 16 {
                return Err("username must be 1–16 characters.".into());
            }
            launch::offline_account(name)
        }
    };
    launch::start(app, &inst, &prepared, &acct).await.map_err(err)
}

// ───────────── mods ─────────────

#[tauri::command]
async fn modrinth_search(
    http: State<'_, Http>,
    instance_id: String,
    query: String,
) -> Res<Vec<modrinth::Hit>> {
    let inst = instance::load(&instance_id).await.map_err(err)?;
    modrinth::search(&http.0, &query, &inst.mc_version, &inst.loader)
        .await
        .map_err(err)
}

#[tauri::command]
async fn modrinth_install(
    http: State<'_, Http>,
    instance_id: String,
    project_id: String,
) -> Res<Vec<String>> {
    let inst = instance::load(&instance_id).await.map_err(err)?;
    modrinth::install(&http.0, &inst, &project_id).await.map_err(err)
}

#[tauri::command]
async fn list_mods(instance_id: String) -> Res<Vec<String>> {
    modrinth::list_mods(&instance_id).await.map_err(err)
}

#[tauri::command]
async fn remove_mod(instance_id: String, file: String) -> Res<()> {
    modrinth::remove_mod(&instance_id, &file).await.map_err(err)
}

// ───────────── microsoft account ─────────────

#[tauri::command]
async fn ms_configured() -> bool {
    auth::client_id().is_some()
}

#[tauri::command]
async fn set_client_id(id: String) -> Res<()> {
    auth::set_client_id(&id).await.map_err(err)
}

#[tauri::command]
async fn account_status() -> Option<auth::Profile> {
    auth::load().await.map(|s| auth::Profile { name: s.name, uuid: s.uuid })
}

#[tauri::command]
async fn ms_start_login(http: State<'_, Http>, gen: State<'_, AuthGen>) -> Res<auth::DeviceCode> {
    gen.0.fetch_add(1, Ordering::SeqCst);
    auth::start_device(&http.0).await.map_err(err)
}

#[tauri::command]
async fn ms_finish_login(
    http: State<'_, Http>,
    gen: State<'_, AuthGen>,
    code: auth::DeviceCode,
) -> Res<auth::Profile> {
    let mine = gen.0.load(Ordering::SeqCst);
    auth::finish_device(&http.0, &code, || gen.0.load(Ordering::SeqCst) == mine)
        .await
        .map_err(err)
}

#[tauri::command]
fn ms_cancel_login(gen: State<'_, AuthGen>) {
    gen.0.fetch_add(1, Ordering::SeqCst);
}

#[tauri::command]
async fn ms_logout() {
    auth::logout().await;
}

/// Opens a link in the default browser. Only a few trusted hosts are allowed.
#[tauri::command]
fn open_url(url: String) -> Res<()> {
    const ALLOWED: [&str; 6] = [
        "https://www.microsoft.com/",
        "https://microsoft.com/",
        "https://login.microsoftonline.com/",
        "https://login.live.com/",
        "https://portal.azure.com/",
        "https://aka.ms/",
    ];
    if !ALLOWED.iter().any(|p| url.starts_with(p)) {
        return Err("that link isn't allowed".into());
    }
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", &url])
        .spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&url).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Modrinth asks for a descriptive User-Agent. Put your own name/contact here.
    let client = reqwest::Client::builder()
        .user_agent("your-name/NCore-Launcher/0.1.0 (you@example.com)")
        .build()
        .expect("failed to build HTTP client");

    tauri::Builder::default()
        .manage(Http(client))
        .manage(AuthGen(AtomicU64::new(0)))
        .invoke_handler(tauri::generate_handler![
            list_versions,
            list_instances,
            create_instance,
            delete_instance,
            launch_instance,
            modrinth_search,
            modrinth_install,
            list_mods,
            remove_mod,
            ms_configured,
            set_client_id,
            account_status,
            ms_start_login,
            ms_finish_login,
            ms_cancel_login,
            ms_logout,
            open_url,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NCore Launcher");
}
