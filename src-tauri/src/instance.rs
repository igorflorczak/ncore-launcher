use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::paths;

fn default_mem() -> u32 { 4096 }

#[derive(Serialize, Deserialize, Clone)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub mc_version: String,
    /// "vanilla" or "fabric" (forge/neoforge/quilt: TODO)
    pub loader: String,
    pub loader_version: Option<String>,
    #[serde(default = "default_mem")]
    pub memory_mb: u32,
}

pub fn dir(id: &str) -> PathBuf { paths::instances().join(id) }
pub fn game_dir(id: &str) -> PathBuf { dir(id).join("game") }
pub fn mods_dir(id: &str) -> PathBuf { game_dir(id).join("mods") }

fn slug(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "instance".into() } else { s }
}

pub async fn create(name: &str, mc_version: &str, loader: &str) -> Result<Instance> {
    if !matches!(loader, "vanilla" | "fabric") {
        return Err(anyhow!("unsupported loader: {loader}"));
    }
    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let inst = Instance {
        id: format!("{}-{}", slug(name), suffix),
        name: name.trim().to_string(),
        mc_version: mc_version.to_string(),
        loader: loader.to_string(),
        loader_version: None,
        memory_mb: default_mem(),
    };
    tokio::fs::create_dir_all(mods_dir(&inst.id)).await?;
    save(&inst).await?;
    Ok(inst)
}

pub async fn save(inst: &Instance) -> Result<()> {
    tokio::fs::create_dir_all(dir(&inst.id)).await?;
    tokio::fs::write(
        dir(&inst.id).join("instance.json"),
        serde_json::to_vec_pretty(inst)?,
    )
    .await?;
    Ok(())
}

pub async fn load(id: &str) -> Result<Instance> {
    // `id` comes from the UI; make sure it can't escape the instances folder.
    if id.contains(['/', '\\']) || id.contains("..") {
        return Err(anyhow!("invalid instance id"));
    }
    let bytes = tokio::fs::read(dir(id).join("instance.json")).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn list() -> Result<Vec<Instance>> {
    let mut out = vec![];
    let Ok(mut rd) = tokio::fs::read_dir(paths::instances()).await else {
        return Ok(out);
    };
    while let Some(entry) = rd.next_entry().await? {
        if let Ok(bytes) = tokio::fs::read(entry.path().join("instance.json")).await {
            if let Ok(inst) = serde_json::from_slice::<Instance>(&bytes) {
                out.push(inst);
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

pub async fn delete(id: &str) -> Result<()> {
    load(id).await?; // validates the id
    tokio::fs::remove_dir_all(dir(id)).await?;
    let _ = tokio::fs::remove_dir_all(paths::natives(id)).await;
    Ok(())
}
