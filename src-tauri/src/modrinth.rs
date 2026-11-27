//! Modrinth API v2: search and install mods (with required dependencies).
//! Docs: https://docs.modrinth.com/api/

use anyhow::{anyhow, bail, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

use crate::instance::{self, Instance};
use crate::util::download;

const API: &str = "https://api.modrinth.com/v2";

#[derive(Deserialize, Serialize)]
pub struct Hit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub icon_url: Option<String>,
    pub downloads: u64,
    pub author: String,
}

#[derive(Deserialize)]
struct SearchResponse {
    hits: Vec<Hit>,
}

pub async fn search(
    client: &Client,
    query: &str,
    mc_version: &str,
    loader: &str,
) -> Result<Vec<Hit>> {
    let mut facets = vec![
        json!(["project_type:mod"]),
        json!([format!("versions:{mc_version}")]),
    ];
    if loader != "vanilla" {
        facets.push(json!([format!("categories:{loader}")]));
    }
    let resp: SearchResponse = client
        .get(format!("{API}/search"))
        .query(&[
            ("query", query.to_string()),
            ("facets", Value::Array(facets).to_string()),
            ("limit", "20".to_string()),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(resp.hits)
}

/// Installs the newest compatible version of a project plus all of its
/// required dependencies. Returns the file names that were installed.
pub async fn install(client: &Client, inst: &Instance, project_id: &str) -> Result<Vec<String>> {
    if inst.loader == "vanilla" {
        bail!("Vanilla instances can't use mods. Create a Fabric instance instead.");
    }
    let mods_dir = instance::mods_dir(&inst.id);
    tokio::fs::create_dir_all(&mods_dir).await?;

    let mut queue = vec![project_id.to_string()];
    let mut visited = HashSet::new();
    let mut installed = vec![];

    while let Some(pid) = queue.pop() {
        if !visited.insert(pid.clone()) {
            continue;
        }
        let versions: Vec<Value> = client
            .get(format!("{API}/project/{pid}/version"))
            .query(&[
                ("loaders", json!([inst.loader]).to_string()),
                ("game_versions", json!([inst.mc_version]).to_string()),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        // Newest first; prefer a stable release over alpha/beta.
        let Some(ver) = versions
            .iter()
            .find(|v| v["version_type"] == "release")
            .or(versions.first())
        else {
            if pid == project_id {
                bail!("No version of this mod supports {} on {}", inst.mc_version, inst.loader);
            }
            continue; // optional-ish dependency with no matching build
        };

        let files = ver["files"].as_array().ok_or_else(|| anyhow!("bad version data"))?;
        let file = files
            .iter()
            .find(|f| f["primary"].as_bool() == Some(true))
            .or(files.first())
            .ok_or_else(|| anyhow!("version has no files"))?;
        let url = file["url"].as_str().ok_or_else(|| anyhow!("file has no url"))?;
        let name = Path::new(file["filename"].as_str().unwrap_or("mod.jar"))
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("mod.jar")
            .to_string();

        download(client, url, &mods_dir.join(&name), file["hashes"]["sha1"].as_str(), None).await?;
        installed.push(name);

        for dep in ver["dependencies"].as_array().into_iter().flatten() {
            if dep["dependency_type"] == "required" {
                if let Some(p) = dep["project_id"].as_str() {
                    queue.push(p.to_string());
                }
            }
        }
    }
    Ok(installed)
}

pub async fn list_mods(inst_id: &str) -> Result<Vec<String>> {
    let mut out = vec![];
    if let Ok(mut rd) = tokio::fs::read_dir(instance::mods_dir(inst_id)).await {
        while let Some(e) = rd.next_entry().await? {
            if let Some(n) = e.file_name().to_str() {
                if n.ends_with(".jar") || n.ends_with(".jar.disabled") {
                    out.push(n.to_string());
                }
            }
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    Ok(out)
}

pub async fn remove_mod(inst_id: &str, file: &str) -> Result<()> {
    if file.contains(['/', '\\']) || file.contains("..") {
        bail!("invalid file name");
    }
    tokio::fs::remove_file(instance::mods_dir(inst_id).join(file)).await?;
    Ok(())
}
