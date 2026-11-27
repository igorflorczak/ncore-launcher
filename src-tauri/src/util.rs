use anyhow::{bail, Result};
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::path::Path;
use tauri::{AppHandle, Emitter};

#[derive(Clone, Serialize)]
pub struct Progress {
    pub stage: String,
    pub done: u64,
    pub total: u64,
}

pub fn emit_progress(app: &AppHandle, stage: &str, done: u64, total: u64) {
    let _ = app.emit(
        "progress",
        Progress { stage: stage.to_string(), done, total },
    );
}

pub fn sha1_hex(bytes: &[u8]) -> String {
    hex::encode(Sha1::digest(bytes))
}

/// Download `url` to `dest`. Skips the download if the file already exists
/// (and matches `size`, when given). Verifies SHA-1 after downloading.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    sha1: Option<&str>,
    size: Option<u64>,
) -> Result<()> {
    if let Ok(meta) = tokio::fs::metadata(dest).await {
        if meta.is_file() && size.map_or(true, |s| s == meta.len()) {
            return Ok(());
        }
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let bytes = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    if let Some(expected) = sha1 {
        if !sha1_hex(&bytes).eq_ignore_ascii_case(expected) {
            bail!("SHA-1 mismatch for {url}");
        }
    }
    // Write to a temp file first so a crash never leaves a half-written file.
    let tmp = dest.with_file_name(format!(
        "{}.part",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    tokio::fs::write(&tmp, &bytes).await?;
    tokio::fs::rename(&tmp, dest).await?;
    Ok(())
}

pub fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}
