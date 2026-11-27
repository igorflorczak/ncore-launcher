# NCore Launcher

A Minecraft launcher built with Tauri (Rust backend, plain HTML/JS frontend), the same stack as the Modrinth App.

## Run it

Prerequisites: [Rust](https://rustup.rs), [Node.js](https://nodejs.org), and the
[Tauri system dependencies](https://tauri.app/start/prerequisites/) for your OS.

```bash
npm install
npm run tauri icon app-icon.png   # generates src-tauri/icons/* (one time)
npm run tauri dev
```

Before publishing, edit the `user_agent` in `src-tauri/src/lib.rs`. Modrinth asks for one that identifies your app.

## What works

- Browse and download any release or snapshot from Mojang
- Libraries, assets, and Mojang's bundled Java runtime (no Java install needed)
- Instances: one folder per profile, in `<data dir>/NCore/instances`
- Fabric loader (latest stable, auto-resolved)
- Modrinth search, filtered to the instance's version and loader
- Mod install with required dependencies and SHA-1 verification
- Launch with a live game log
- Microsoft sign-in (device code flow) with automatic token refresh
- Offline accounts as a fallback
- Catppuccin Mocha theme, cat ears on the play button

## Not built yet

| Feature | Notes |
|---|---|
| Forge / NeoForge | Run the installer jar and its processors. |
| Quilt | Same shape as Fabric (`meta.quiltmc.org`). |
| Modpacks | `.mrpack` (`modrinth.index.json`) and CurseForge `manifest.json`. |
| CurseForge mods | Needs an API key. Some mods block third-party downloads. |
| Legacy versions | Pre-1.7 "virtual" assets aren't handled. |

## Layout

```
ui/                  frontend (no build step)
src-tauri/src/
  mojang.rs          manifest, libraries, assets, Java, Fabric
  launch.rs          builds the java command line and spawns the game
  modrinth.rs        search / install / list / remove mods
  instance.rs        instance storage
  lib.rs             Tauri commands exposed to the UI
```

## Microsoft sign-in setup (one time)

1. [Azure Portal](https://portal.azure.com) → App registrations → New registration. Avoid "Minecraft" and "Mojang" in the name. Pick an account type that includes personal Microsoft accounts. Leave the redirect URI empty.
2. Authentication → turn **Allow public client flows** on.
3. Copy the **Application (client) ID**. Click *sign in* in the app and paste it (or put it in `<data dir>/NCore/client_id.txt`).
4. Submit the ID for approval at https://aka.ms/mce-reviewappid. Until Mojang approves it, sign-in stops at the last step with a 403. Offline mode still works.

The refresh token is saved as plain JSON in `<data dir>/NCore/account.json`. Move it to the OS keyring before sharing the launcher with other people.
