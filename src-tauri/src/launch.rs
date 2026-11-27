use anyhow::Result;
use std::collections::HashMap;
use std::process::Stdio;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;

use crate::instance::{self, Instance};
use crate::mojang::{lib_files, Prepared};
use crate::paths;

pub struct Account {
    pub username: String,
    pub uuid: String,
    pub access_token: String,
    pub user_type: String,
}

/// Offline accounts use a name-based (v3) UUID, same as the vanilla server does.
pub fn offline_account(username: &str) -> Account {
    let mut d = md5::compute(format!("OfflinePlayer:{username}")).0;
    d[6] = (d[6] & 0x0f) | 0x30;
    d[8] = (d[8] & 0x3f) | 0x80;
    let h = hex::encode(d);
    Account {
        username: username.to_string(),
        uuid: format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]),
        access_token: "0".into(),
        user_type: "legacy".into(),
    }
}

fn substitute(s: &str, vars: &HashMap<&str, String>) -> String {
    let mut out = s.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("${{{k}}}"), v);
    }
    out
}

fn forward<R: AsyncRead + Unpin + Send + 'static>(app: AppHandle, r: R) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = app.emit("game-log", line);
        }
    });
}

pub async fn start(app: AppHandle, inst: &Instance, p: &Prepared, acct: &Account) -> Result<()> {
    let v = &p.version;
    let sep = if cfg!(windows) { ";" } else { ":" };

    // Classpath: every non-native library, then the client jar.
    let mut cp: Vec<String> = v
        .libraries
        .iter()
        .flat_map(lib_files)
        .filter(|f| !f.native)
        .map(|f| paths::libraries().join(&f.path).to_string_lossy().into_owned())
        .collect();
    cp.dedup();
    cp.push(p.client_jar.to_string_lossy().into_owned());

    let game_dir = instance::game_dir(&inst.id);
    tokio::fs::create_dir_all(&game_dir).await?;

    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", acct.username.clone());
    vars.insert("version_name", v.id.clone());
    vars.insert("game_directory", game_dir.to_string_lossy().into_owned());
    vars.insert("assets_root", paths::assets().to_string_lossy().into_owned());
    vars.insert(
        "assets_index_name",
        v.asset_index.as_ref().map(|a| a.id.clone()).unwrap_or_default(),
    );
    vars.insert("auth_uuid", acct.uuid.clone());
    vars.insert("auth_access_token", acct.access_token.clone());
    vars.insert("auth_session", acct.access_token.clone());
    vars.insert("user_type", acct.user_type.clone());
    vars.insert("user_properties", "{}".into());
    vars.insert("version_type", v.kind.clone().unwrap_or_else(|| "release".into()));
    vars.insert("natives_directory", p.natives_dir.to_string_lossy().into_owned());
    vars.insert("launcher_name", "NCore".into());
    vars.insert("launcher_version", env!("CARGO_PKG_VERSION").into());
    vars.insert("classpath", cp.join(sep));
    vars.insert("classpath_separator", sep.into());
    vars.insert("library_directory", paths::libraries().to_string_lossy().into_owned());

    let (jvm_raw, game_raw): (Vec<String>, Vec<String>) = if let Some(a) = &v.arguments {
        (
            a.jvm.iter().flat_map(|x| x.values()).collect(),
            a.game.iter().flat_map(|x| x.values()).collect(),
        )
    } else {
        // Pre-1.13 versions: a single space-separated string, no JVM args.
        (
            vec![
                "-Djava.library.path=${natives_directory}".into(),
                "-cp".into(),
                "${classpath}".into(),
            ],
            v.minecraft_arguments
                .as_deref()
                .unwrap_or_default()
                .split_whitespace()
                .map(String::from)
                .collect(),
        )
    };

    let mut args = vec![format!("-Xmx{}M", inst.memory_mb), "-Xms512M".to_string()];
    args.extend(jvm_raw.iter().map(|a| substitute(a, &vars)));
    args.push(v.main_class.clone());
    args.extend(game_raw.iter().map(|a| substitute(a, &vars)));

    let mut cmd = Command::new(&p.java);
    cmd.args(&args)
        .current_dir(&game_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child = cmd.spawn()?;
    if let Some(o) = child.stdout.take() {
        forward(app.clone(), o);
    }
    if let Some(e) = child.stderr.take() {
        forward(app.clone(), e);
    }
    let id = inst.id.clone();
    tokio::spawn(async move {
        let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
        let _ = app.emit("game-exit", serde_json::json!({ "id": id, "code": code }));
    });
    Ok(())
}
