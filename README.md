#Better YT music.

Unofficial client. Not affiliated with, endorsed by, or connected to Google or YouTube.

A lightweight, 100% native Windows desktop YouTube Music player written in Rust (`eframe`/`egui`), designed for gaming with minimal RAM and **0.0% idle/tray CPU** usage.

## Features
- **100% Native & Lightweight:** No Electron, no Tauri, no WebView2, no embedded browser, and no third-party proxy servers. All requests go directly from your machine to YouTube/Google via `yt-dlp` and headless `mpv`.
- **Gaming-Friendly & Anti-Cheat Safe:**
  - 0.0% CPU when hidden to system tray or idle.
  - Strictly anti-cheat safe (Vanguard, FACEIT AC, EAC, BattlEye): zero low-level keyboard hooks (`WH_KEYBOARD_LL`), zero overlays, zero process/memory inspection APIs, and zero priority/affinity overrides.
- **Hardware Media Keys & System Tray:**
  - Windows System Media Transport Controls (SMTC via `souvlaki`) + standard Win32 `RegisterHotKey` for global Play/Pause, Next, Previous, and `Ctrl+Alt+Right` / `Ctrl+Alt+Left`.
  - Minimize to Windows System Tray with quick controls while keeping audio playing.
- **Encrypted Local Cookie Vault (Windows DPAPI):**
  - Optional local authentication via Firefox/Chrome/Edge cookies or an encrypted `cookies.enc` vault protected by Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`) — no encryption key is stored on disk, and passwords are never requested or stored.
- **Personalized Home, Liked Music, Playlists, Favorites & Radio Autoplay:**
  - Personalized YouTube Music mixes, paginated & locally cached Liked Music, playlist URL import, local favorites (`favorites.json`), session resume (`session.json`), and automatic YouTube Music Radio (`RDAMVM`) when the queue ends.

## Prerequisites (Windows)
1. **Rust toolchain** (`rustup` — GNU or MSVC target)
2. **`yt-dlp`** and **`mpv`** (automatically detected from `PATH` or default WinGet/Program Files folders):
   ```powershell
   winget install yt-dlp.yt-dlp
   winget install shinchiro.mpv
   ```

## Build & Run
```powershell
cargo build --release
```
The standalone native executable will be created at:
```text
target\release\ytm-rust.exe
```

## Privacy & Local Data
All personal user data is stored **outside** the repository in `%LOCALAPPDATA%\ytm-rust\`:
- `cookies.enc` — Windows DPAPI-encrypted cookie vault (bound to your Windows user account)
- `settings.json`, `session.json`, `favorites.json`, `playlists.json`, `liked_cache.json`
- `app.log` — Lightweight diagnostic log (never logs cookies or auth tokens)
