//! Everything needed to get a version of Minecraft onto disk:
//! version manifest, libraries, assets, Java runtime, and the Fabric profile.

use anyhow::{anyhow, Result};
use futures::{stream, StreamExt};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tauri::AppHandle;

use crate::instance::{self, Instance};
use crate::paths;
use crate::util::{download, emit_progress};

const MANIFEST_URL: &str = "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json";
const RUNTIME_INDEX_URL: &str = "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";
const CONCURRENCY: usize = 16;

// ───────────────────────── JSON types ─────────────────────────

#[derive(Deserialize)]
pub struct Manifest {
    pub versions: Vec<ManifestEntry>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct ManifestEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
}

#[derive(Deserialize, Clone, Default)]
pub struct VersionJson {
    pub id: String,
    #[serde(rename = "mainClass", default)]
    pub main_class: String,
    #[serde(rename = "assetIndex")]
    pub asset_index: Option<AssetIndexRef>,
    pub downloads: Option<Downloads>,
    #[serde(default)]
    pub libraries: Vec<Library>,
    pub arguments: Option<Arguments>,
    #[serde(rename = "minecraftArguments")]
    pub minecraft_arguments: Option<String>,
    #[serde(rename = "javaVersion")]
    pub java_version: Option<JavaVersion>,
    #[serde(rename = "inheritsFrom")]
    pub inherits_from: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct AssetIndexRef {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Deserialize, Clone)]
pub struct Downloads {
    pub client: Option<Artifact>,
}

#[derive(Deserialize, Clone)]
pub struct Artifact {
    pub path: Option<String>,
    pub sha1: Option<String>,
    pub size: Option<u64>,
    pub url: String,
}

#[derive(Deserialize, Clone)]
pub struct JavaVersion {
    pub component: String,
}

#[derive(Deserialize, Clone)]
pub struct Library {
    pub name: String,
    pub downloads: Option<LibDownloads>,
    pub rules: Option<Vec<Rule>>,
    pub natives: Option<HashMap<String, String>>,
    /// Maven repo base URL (used by Fabric's profile, which has no `downloads`).
    pub url: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct LibDownloads {
    pub artifact: Option<Artifact>,
    pub classifiers: Option<HashMap<String, Artifact>>,
}

#[derive(Deserialize, Clone)]
pub struct Rule {
    pub action: String,
    pub os: Option<OsRule>,
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Deserialize, Clone)]
pub struct OsRule {
    pub name: Option<String>,
    pub arch: Option<String>,
}

#[derive(Deserialize, Clone, Default)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Arg>,
    #[serde(default)]
    pub jvm: Vec<Arg>,
}

#[derive(Deserialize, Clone)]
#[serde(untagged)]
pub enum Arg {
    Plain(String),
    Ruled { rules: Vec<Rule>, value: ArgValue },
}

#[derive(Deserialize, Clone)]
#[serde(untagged)]
pub enum ArgValue {
    One(String),
    Many(Vec<String>),
}

impl Arg {
    pub fn values(&self) -> Vec<String> {
        match self {
            Arg::Plain(s) => vec![s.clone()],
            Arg::Ruled { rules, value } => {
                if !rules_allow(rules) {
                    return vec![];
                }
                match value {
                    ArgValue::One(s) => vec![s.clone()],
                    ArgValue::Many(v) => v.clone(),
                }
            }
        }
    }
}

// ───────────────────────── Rules & libraries ─────────────────────────

pub fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}

fn arch_matches(a: &str) -> bool {
    match a {
        "x86" => cfg!(target_arch = "x86"),
        "arm64" => cfg!(target_arch = "aarch64"),
        "x86_64" | "amd64" => cfg!(target_arch = "x86_64"),
        _ => true,
    }
}

/// Mojang rule semantics: the last matching rule wins; no rules means allowed.
/// Rules that depend on launcher "features" (demo mode, custom resolution, …)
/// never match because we don't enable any.
pub fn rules_allow(rules: &[Rule]) -> bool {
    if rules.is_empty() {
        return true;
    }
    let mut allowed = false;
    for r in rules {
        let os_ok = match &r.os {
            None => true,
            Some(o) => {
                o.name.as_deref().map_or(true, |n| n == os_name())
                    && o.arch.as_deref().map_or(true, arch_matches)
            }
        };
        let feat_ok = r.features.as_ref().map_or(true, |f| f.is_empty());
        if os_ok && feat_ok {
            allowed = r.action == "allow";
        }
    }
    allowed
}

pub struct LibFile {
    pub path: String,
    pub url: String,
    pub sha1: Option<String>,
    pub size: Option<u64>,
    pub native: bool,
}

fn maven_path(name: &str) -> Option<String> {
    let mut p = name.split(':');
    let (g, a, v) = (p.next()?, p.next()?, p.next()?);
    let file = match p.next() {
        Some(c) => format!("{a}-{v}-{c}.jar"),
        None => format!("{a}-{v}.jar"),
    };
    Some(format!("{}/{a}/{v}/{file}", g.replace('.', "/")))
}

pub fn lib_files(lib: &Library) -> Vec<LibFile> {
    if !lib.rules.as_deref().map_or(true, rules_allow) {
        return vec![];
    }
    let mut out = vec![];
    if let Some(d) = &lib.downloads {
        if let Some(a) = &d.artifact {
            if let Some(path) = a.path.clone().or_else(|| maven_path(&lib.name)) {
                out.push(LibFile {
                    path,
                    url: a.url.clone(),
                    sha1: a.sha1.clone(),
                    size: a.size,
                    native: false,
                });
            }
        }
        // Old-style natives (pre-1.19): separate "classifier" jars to extract.
        if let (Some(natives), Some(classifiers)) = (&lib.natives, &d.classifiers) {
            if let Some(key) = natives.get(os_name()) {
                let arch = if cfg!(target_pointer_width = "64") { "64" } else { "32" };
                if let Some(a) = classifiers.get(&key.replace("${arch}", arch)) {
                    if let Some(path) = a.path.clone() {
                        out.push(LibFile {
                            path,
                            url: a.url.clone(),
                            sha1: a.sha1.clone(),
                            size: a.size,
                            native: true,
                        });
                    }
                }
            }
        }
    } else if let Some(path) = maven_path(&lib.name) {
        let base = lib
            .url
            .clone()
            .unwrap_or_else(|| "https://libraries.minecraft.net/".into());
        let base = if base.ends_with('/') { base } else { format!("{base}/") };
        out.push(LibFile {
            url: format!("{base}{path}"),
            path,
            sha1: None,
            size: None,
            native: false,
        });
    }
    out
}

// ───────────────────────── Version loading ─────────────────────────

pub async fn fetch_manifest(client: &Client) -> Result<Manifest> {
    Ok(client
        .get(MANIFEST_URL)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

fn version_json_path(id: &str) -> PathBuf {
    paths::versions().join(id).join(format!("{id}.json"))
}

/// Load a version JSON and merge it with its `inheritsFrom` parent (Fabric etc.).
pub async fn load_resolved(id: &str) -> Result<VersionJson> {
    let bytes = tokio::fs::read(version_json_path(id)).await?;
    let child: VersionJson = serde_json::from_slice(&bytes)?;
    match child.inherits_from.clone() {
        None => Ok(child),
        Some(parent_id) => {
            let parent = Box::pin(load_resolved(&parent_id)).await?;
            Ok(merge(parent, child))
        }
    }
}

fn merge(parent: VersionJson, child: VersionJson) -> VersionJson {
    let mut m = parent;
    m.id = child.id;
    m.inherits_from = None;
    if !child.main_class.is_empty() {
        m.main_class = child.main_class;
    }
    let mut libs = child.libraries;
    libs.extend(m.libraries);
    m.libraries = libs;
    if let Some(ca) = child.arguments {
        match &mut m.arguments {
            Some(pa) => {
                pa.game.extend(ca.game);
                pa.jvm.extend(ca.jvm);
            }
            None => m.arguments = Some(ca),
        }
    }
    if child.minecraft_arguments.is_some() {
        m.minecraft_arguments = child.minecraft_arguments;
    }
    if child.asset_index.is_some() {
        m.asset_index = child.asset_index;
    }
    if child.java_version.is_some() {
        m.java_version = child.java_version;
    }
    m
}

async fn ensure_vanilla_json(client: &Client, id: &str) -> Result<()> {
    let path = version_json_path(id);
    if path.exists() {
        return Ok(());
    }
    let manifest = fetch_manifest(client).await?;
    let entry = manifest
        .versions
        .iter()
        .find(|v| v.id == id)
        .ok_or_else(|| anyhow!("Minecraft version {id} not found"))?;
    download(client, &entry.url, &path, None, None).await
}

/// Returns (profile id, loader version).
async fn ensure_fabric(
    client: &Client,
    mc: &str,
    loader: Option<&str>,
) -> Result<(String, String)> {
    let loader_ver = match loader {
        Some(l) => l.to_string(),
        None => {
            let list: Vec<Value> = client
                .get(format!("https://meta.fabricmc.net/v2/versions/loader/{mc}"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            list.iter()
                .find(|e| e["loader"]["stable"].as_bool().unwrap_or(false))
                .or(list.first())
                .and_then(|e| e["loader"]["version"].as_str())
                .ok_or_else(|| anyhow!("Fabric doesn't support Minecraft {mc}"))?
                .to_string()
        }
    };
    let id = format!("fabric-loader-{loader_ver}-{mc}");
    let path = version_json_path(&id);
    if !path.exists() {
        let bytes = client
            .get(format!(
                "https://meta.fabricmc.net/v2/versions/loader/{mc}/{loader_ver}/profile/json"
            ))
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        tokio::fs::write(&path, &bytes).await?;
    }
    Ok((id, loader_ver))
}

// ───────────────────────── Downloads ─────────────────────────

#[derive(Deserialize)]
struct AssetIndex {
    objects: HashMap<String, AssetObject>,
}
#[derive(Deserialize)]
struct AssetObject {
    hash: String,
    size: u64,
}

/// Run many downloads concurrently, reporting progress.
async fn download_all(
    app: &AppHandle,
    client: &Client,
    stage: &str,
    jobs: Vec<(String, PathBuf, Option<String>, Option<u64>)>,
) -> Result<()> {
    let total = jobs.len() as u64;
    let mut done = 0u64;
    emit_progress(app, stage, 0, total);
    let mut s = stream::iter(jobs)
        .map(|(url, dest, sha1, size)| {
            let c = client.clone();
            async move { download(&c, &url, &dest, sha1.as_deref(), size).await }
        })
        .buffer_unordered(CONCURRENCY);
    while let Some(r) = s.next().await {
        r?;
        done += 1;
        if done % 20 == 0 || done == total {
            emit_progress(app, stage, done, total);
        }
    }
    Ok(())
}

fn extract_natives(jar: &Path, dest: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(jar)?)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        if entry.is_dir() || entry.name().starts_with("META-INF") {
            continue;
        }
        let Some(name) = entry
            .enclosed_name()
            .and_then(|p| p.file_name().map(|n| n.to_owned()))
        else {
            continue;
        };
        let mut out = std::fs::File::create(dest.join(name))?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

fn runtime_platform() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86")) {
        "windows-x86"
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "windows-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "mac-os-arm64"
    } else if cfg!(target_os = "macos") {
        "mac-os"
    } else if cfg!(target_arch = "x86") {
        "linux-i386"
    } else {
        "linux"
    }
}

fn java_bin(dir: &Path) -> PathBuf {
    if cfg!(target_os = "windows") {
        dir.join("bin").join("java.exe")
    } else if cfg!(target_os = "macos") {
        dir.join("jre.bundle/Contents/Home/bin/java")
    } else {
        dir.join("bin").join("java")
    }
}

/// Download Mojang's bundled Java runtime for this Minecraft version.
/// Falls back to `java` on PATH where Mojang doesn't ship one (e.g. Linux ARM).
async fn ensure_java(app: &AppHandle, client: &Client, component: &str) -> Result<PathBuf> {
    let dir = paths::runtimes().join(component);
    let marker = dir.join(".complete");
    if marker.exists() {
        return Ok(java_bin(&dir));
    }

    let index: Value = client
        .get(RUNTIME_INDEX_URL)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let Some(manifest_url) = index[runtime_platform()][component][0]["manifest"]["url"].as_str()
    else {
        return Ok(PathBuf::from("java"));
    };
    let manifest: Value = client
        .get(manifest_url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let files = manifest["files"]
        .as_object()
        .ok_or_else(|| anyhow!("bad Java runtime manifest"))?;

    let mut jobs = vec![];
    let mut executables = vec![];
    for (rel, info) in files {
        let target = dir.join(rel);
        match info["type"].as_str() {
            Some("directory") => tokio::fs::create_dir_all(&target).await?,
            Some("file") => {
                let raw = &info["downloads"]["raw"];
                let Some(url) = raw["url"].as_str() else { continue };
                jobs.push((
                    url.to_string(),
                    target.clone(),
                    raw["sha1"].as_str().map(String::from),
                    raw["size"].as_u64(),
                ));
                if info["executable"].as_bool().unwrap_or(false) {
                    executables.push(target);
                }
            }
            _ => {}
        }
    }
    download_all(app, client, "Downloading Java", jobs).await?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for exe in &executables {
            let _ = std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755));
        }
        for (rel, info) in files {
            if info["type"].as_str() == Some("link") {
                if let Some(t) = info["target"].as_str() {
                    let link = dir.join(rel);
                    if let Some(p) = link.parent() {
                        let _ = std::fs::create_dir_all(p);
                    }
                    let _ = std::os::unix::fs::symlink(t, link);
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = executables;

    tokio::fs::write(&marker, b"ok").await?;
    Ok(java_bin(&dir))
}

// ───────────────────────── Public entry point ─────────────────────────

pub struct Prepared {
    pub version: VersionJson,
    pub java: PathBuf,
    pub client_jar: PathBuf,
    pub natives_dir: PathBuf,
}

/// Make sure everything needed to launch `inst` is on disk. Idempotent; fast
/// when nothing is missing.
pub async fn prepare(app: &AppHandle, client: &Client, inst: &mut Instance) -> Result<Prepared> {
    emit_progress(app, "Checking game files", 0, 0);
    ensure_vanilla_json(client, &inst.mc_version).await?;

    let profile_id = if inst.loader == "fabric" {
        let (id, loader_ver) =
            ensure_fabric(client, &inst.mc_version, inst.loader_version.as_deref()).await?;
        if inst.loader_version.as_deref() != Some(loader_ver.as_str()) {
            inst.loader_version = Some(loader_ver);
            instance::save(inst).await?;
        }
        id
    } else {
        inst.mc_version.clone()
    };

    let version = load_resolved(&profile_id).await?;

    // Client jar
    let client_dl = version
        .downloads
        .as_ref()
        .and_then(|d| d.client.clone())
        .ok_or_else(|| anyhow!("version has no client download"))?;
    let client_jar = paths::versions()
        .join(&inst.mc_version)
        .join(format!("{}.jar", inst.mc_version));
    download_all(
        app,
        client,
        "Downloading Minecraft",
        vec![(client_dl.url, client_jar.clone(), client_dl.sha1, client_dl.size)],
    )
    .await?;

    // Libraries
    let mut seen = HashSet::new();
    let files: Vec<LibFile> = version
        .libraries
        .iter()
        .flat_map(lib_files)
        .filter(|f| seen.insert(f.path.clone()))
        .collect();
    let jobs = files
        .iter()
        .map(|f| (f.url.clone(), paths::libraries().join(&f.path), f.sha1.clone(), f.size))
        .collect();
    download_all(app, client, "Downloading libraries", jobs).await?;

    // Natives (old-style) — re-extracted every launch, it's cheap.
    let natives_dir = paths::natives(&inst.id);
    let _ = tokio::fs::remove_dir_all(&natives_dir).await;
    tokio::fs::create_dir_all(&natives_dir).await?;
    for f in files.iter().filter(|f| f.native) {
        let jar = paths::libraries().join(&f.path);
        let dest = natives_dir.clone();
        tokio::task::spawn_blocking(move || extract_natives(&jar, &dest)).await??;
    }

    // Assets
    let idx = version
        .asset_index
        .clone()
        .ok_or_else(|| anyhow!("version has no asset index"))?;
    let idx_path = paths::assets().join("indexes").join(format!("{}.json", idx.id));
    download(client, &idx.url, &idx_path, Some(&idx.sha1), Some(idx.size)).await?;
    let index: AssetIndex = serde_json::from_slice(&tokio::fs::read(&idx_path).await?)?;
    let mut hashes = HashSet::new();
    let jobs = index
        .objects
        .values()
        .filter(|o| hashes.insert(o.hash.clone()))
        .map(|o| {
            let h2 = &o.hash[..2];
            (
                format!("https://resources.download.minecraft.net/{h2}/{}", o.hash),
                paths::assets().join("objects").join(h2).join(&o.hash),
                Some(o.hash.clone()),
                Some(o.size),
            )
        })
        .collect();
    download_all(app, client, "Downloading assets", jobs).await?;

    // Java
    let component = version
        .java_version
        .as_ref()
        .map(|j| j.component.as_str())
        .unwrap_or("jre-legacy");
    let java = ensure_java(app, client, component).await?;

    emit_progress(app, "Ready", 1, 1);
    Ok(Prepared { version, java, client_jar, natives_dir })
}
