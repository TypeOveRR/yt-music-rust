use directories::ProjectDirs;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: Option<f64>,
    pub thumbnail_url: Option<String>,
    pub webpage_url: String,
}

impl Track {
    pub fn watch_url(&self) -> String {
        if self.webpage_url.starts_with("http://") || self.webpage_url.starts_with("https://") {
            self.webpage_url.clone()
        } else {
            format!("https://music.youtube.com/watch?v={}", self.id)
        }
    }

    pub fn best_thumbnail_url(&self) -> Option<String> {
        if let Some(ref url) = self.thumbnail_url {
            if !url.is_empty() {
                return Some(url.clone());
            }
        }
        if !self.id.is_empty() {
            Some(format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", self.id))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserKind {
    Firefox,
    Chrome,
    Edge,
}

impl BrowserKind {
    pub fn as_ytdlp_arg(self) -> &'static str {
        match self {
            BrowserKind::Firefox => "firefox",
            BrowserKind::Chrome => "chrome",
            BrowserKind::Edge => "edge",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BrowserKind::Firefox => "Firefox",
            BrowserKind::Chrome => "Chrome",
            BrowserKind::Edge => "Edge",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CookieSource {
    #[default]
    None,
    Browser(BrowserKind),
    File(PathBuf),
    /// Windows DPAPI-encrypted cookie vault stored at `%LOCALAPPDATA%\ytm-rust\cookies.enc`
    EncryptedVault,
}

impl CookieSource {
    pub fn is_configured(&self) -> bool {
        match self {
            CookieSource::None => false,
            CookieSource::Browser(_) => true,
            CookieSource::File(p) => !p.as_os_str().is_empty(),
            CookieSource::EncryptedVault => has_encrypted_cookie_vault(),
        }
    }

    pub fn summary(&self) -> String {
        match self {
            CookieSource::None => "Not configured (Public)".to_string(),
            CookieSource::Browser(b) => format!("Browser ({})", b.label()),
            CookieSource::File(p) => {
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("cookies.txt");
                format!("Plaintext file ({})", name)
            }
            CookieSource::EncryptedVault => {
                if has_encrypted_cookie_vault() {
                    "Encrypted Vault (Windows DPAPI)".to_string()
                } else {
                    "Encrypted Vault (empty)".to_string()
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LoopMode {
    #[default]
    Off,
    All,
    One,
}

impl LoopMode {
    pub fn cycle(self) -> Self {
        match self {
            LoopMode::Off => LoopMode::All,
            LoopMode::All => LoopMode::One,
            LoopMode::One => LoopMode::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LoopMode::Off => "Loop: Off",
            LoopMode::All => "Loop: All",
            LoopMode::One => "Loop: One",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavTab {
    #[default]
    Home,
    Playlists,
    LikedMusic,
    Favorites,
    Queue,
    Settings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedPlaylist {
    pub name: String,
    pub url: String,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub cookie_source: CookieSource,
    pub load_thumbnails: bool,
    pub volume: f64,
    pub minimize_to_tray: bool,
    pub audio_cache_mb: u32,
    #[serde(default = "default_true")]
    pub resume_autoplay_on_startup: bool,
    #[serde(default = "default_true")]
    pub autoplay_radio: bool,
}

fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            cookie_source: CookieSource::None,
            load_thumbnails: true,
            volume: 80.0,
            minimize_to_tray: true,
            audio_cache_mb: 16,
            resume_autoplay_on_startup: true,
            autoplay_radio: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlaybackSession {
    pub queue_tracks: Vec<Track>,
    pub current_index: Option<usize>,
    pub position_secs: f64,
    pub shuffle: bool,
    pub loop_mode: LoopMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LikedCache {
    pub tracks: Vec<Track>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DependencyStatus {
    pub checked: bool,
    pub yt_dlp_path: Option<PathBuf>,
    pub yt_dlp_version: Option<String>,
    pub mpv_path: Option<PathBuf>,
    pub mpv_version: Option<String>,
}

impl DependencyStatus {
    pub fn missing_any(&self) -> bool {
        self.checked && (self.yt_dlp_path.is_none() || self.mpv_path.is_none())
    }
}

#[derive(Debug, Clone, Default)]
pub struct QueueState {
    pub tracks: Vec<Track>,
    pub current_index: Option<usize>,
    pub shuffle: bool,
    pub loop_mode: LoopMode,
    pub history: Vec<usize>,
    pub planned_next_index: Option<usize>,
}

impl QueueState {
    pub fn current_track(&self) -> Option<&Track> {
        self.current_index.and_then(|idx| self.tracks.get(idx))
    }

    pub fn set_queue(&mut self, tracks: Vec<Track>, start_index: usize, shuffle: bool) {
        self.tracks = tracks;
        self.history.clear();
        self.shuffle = shuffle;
        if self.tracks.is_empty() {
            self.current_index = None;
            self.planned_next_index = None;
        } else {
            self.current_index = Some(start_index.min(self.tracks.len() - 1));
            self.recompute_planned_next();
        }
    }

    pub fn recompute_planned_next(&mut self) {
        let len = self.tracks.len();
        if len == 0 {
            self.planned_next_index = None;
            return;
        }
        let Some(cur) = self.current_index else {
            self.planned_next_index = Some(0);
            return;
        };

        if self.loop_mode == LoopMode::One {
            self.planned_next_index = Some(cur);
            return;
        }

        if self.shuffle {
            if len == 1 {
                self.planned_next_index = if self.loop_mode == LoopMode::All {
                    Some(0)
                } else {
                    None
                };
            } else {
                let mut rng = rand::thread_rng();
                let mut candidate = rng.gen_range(0..len);
                if candidate == cur {
                    candidate = (candidate + 1) % len;
                }
                self.planned_next_index = Some(candidate);
            }
        } else if cur + 1 < len {
            self.planned_next_index = Some(cur + 1);
        } else if self.loop_mode == LoopMode::All {
            self.planned_next_index = Some(0);
        } else {
            self.planned_next_index = None;
        }
    }

    pub fn peek_next_track(&self) -> Option<&Track> {
        self.planned_next_index.and_then(|idx| self.tracks.get(idx))
    }

    pub fn advance_next(&mut self, manual: bool) -> Option<Track> {
        let len = self.tracks.len();
        if len == 0 {
            return None;
        }
        if let Some(cur) = self.current_index {
            self.history.push(cur);
            if self.history.len() > 100 {
                self.history.remove(0);
            }
        }

        let next_idx = if manual && self.loop_mode == LoopMode::One {
            // Manual "Next" moves past Loop::One
            if let Some(cur) = self.current_index {
                if self.shuffle && len > 1 {
                    let mut rng = rand::thread_rng();
                    let mut c = rng.gen_range(0..len);
                    if c == cur {
                        c = (c + 1) % len;
                    }
                    Some(c)
                } else if cur + 1 < len {
                    Some(cur + 1)
                } else {
                    Some(0)
                }
            } else {
                Some(0)
            }
        } else {
            self.planned_next_index
        };

        self.current_index = next_idx;
        self.recompute_planned_next();
        self.current_track().cloned()
    }

    pub fn advance_prev(&mut self) -> Option<Track> {
        if self.tracks.is_empty() {
            return None;
        }
        if let Some(prev) = self.history.pop() {
            if prev < self.tracks.len() {
                self.current_index = Some(prev);
                self.recompute_planned_next();
                return self.current_track().cloned();
            }
        }
        let len = self.tracks.len();
        let prev_idx = match self.current_index {
            Some(0) => {
                if self.loop_mode == LoopMode::All {
                    len - 1
                } else {
                    0
                }
            }
            Some(i) => i - 1,
            None => 0,
        };
        self.current_index = Some(prev_idx);
        self.recompute_planned_next();
        self.current_track().cloned()
    }
}

#[derive(Debug, Clone)]
pub struct SharedPlayerState {
    pub queue: QueueState,
    pub is_playing: bool,
    pub is_loading: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: f64,
    pub muted: bool,
    pub mpv_connected: bool,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    pub pre_resolved_track_id: Option<String>,
    pub pre_resolving_track_id: Option<String>,
    pub active_quality_hint: Option<String>,
    pub revision: u64,
}

impl Default for SharedPlayerState {
    fn default() -> Self {
        Self {
            queue: QueueState::default(),
            is_playing: false,
            is_loading: false,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: 80.0,
            muted: false,
            mpv_connected: false,
            status_message: None,
            error_message: None,
            pre_resolved_track_id: None,
            pre_resolving_track_id: None,
            active_quality_hint: None,
            revision: 0,
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("", "", "ytm-rust") {
        let dir = dirs.data_local_dir().to_path_buf();
        let _ = fs::create_dir_all(&dir);
        dir
    } else {
        PathBuf::from(".")
    }
}

/// Exact `%LOCALAPPDATA%\ytm-rust` root folder for app.log, session.json, and caches.
pub fn local_app_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| data_dir());
    let dir = base.join("ytm-rust");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Exact `%LOCALAPPDATA%\ytm-rust\app.log` path for lightweight diagnostics.
pub fn app_log_path() -> PathBuf {
    local_app_dir().join("app.log")
}

pub fn session_path() -> PathBuf {
    local_app_dir().join("session.json")
}

pub fn load_session() -> Option<PlaybackSession> {
    let path = session_path();
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<PlaybackSession>(&s).ok())
        .filter(|s| !s.queue_tracks.is_empty() && s.current_index.is_some())
}

pub fn save_session(session: &PlaybackSession) {
    let path = session_path();
    if let Ok(json) = serde_json::to_string_pretty(session) {
        let _ = fs::write(path, json);
    }
}

pub fn load_liked_cache() -> LikedCache {
    let path = local_app_dir().join("liked_cache.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_liked_cache(cache: &LikedCache) {
    let path = local_app_dir().join("liked_cache.json");
    if let Ok(json) = serde_json::to_string_pretty(cache) {
        let _ = fs::write(path, json);
    }
}

/// Initialize the log file on startup (truncates if > 512 KiB to keep disk footprint tiny)
/// and wipes any leftover ephemeral cookie temp files from an unexpected power loss.
pub fn init_app_log() {
    cleanup_ephemeral_cookie_files();
    let path = app_log_path();
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 512 * 1024 {
            let _ = fs::write(&path, "");
        }
    }
    log_line("app", "=== YT Music Rust session started ===");
}

// ============================================================================
// Windows DPAPI Encrypted Local Cookie Vault (%LOCALAPPDATA%\ytm-rust\cookies.enc)
// ============================================================================

const DPAPI_ENTROPY: &[u8] = b"ytm-rust-cookie-vault-v1";

pub fn encrypted_cookies_path() -> PathBuf {
    local_app_dir().join("cookies.enc")
}

pub fn has_encrypted_cookie_vault() -> bool {
    encrypted_cookies_path().is_file()
}

/// Overwrite a file's contents with zeroes before removing it from disk.
pub fn secure_delete_file(path: &std::path::Path) {
    use std::io::{Seek, SeekFrom, Write};
    if let Ok(meta) = fs::metadata(path) {
        let len = meta.len() as usize;
        if len > 0 {
            if let Ok(mut f) = fs::OpenOptions::new().write(true).open(path) {
                let _ = f.seek(SeekFrom::Start(0));
                let zeros = vec![0u8; len.min(64 * 1024)];
                let mut remaining = len;
                while remaining > 0 {
                    let chunk = remaining.min(zeros.len());
                    if f.write_all(&zeros[..chunk]).is_err() {
                        break;
                    }
                    remaining -= chunk;
                }
                let _ = f.flush();
            }
        }
    }
    let _ = fs::remove_file(path);
}

pub fn cleanup_ephemeral_cookie_files() {
    let dir = local_app_dir();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.starts_with(".tmp_") && name.ends_with(".ck") {
                    secure_delete_file(&p);
                }
            }
        }
    }
}

pub fn delete_encrypted_cookie_vault() {
    let path = encrypted_cookies_path();
    if path.exists() {
        secure_delete_file(&path);
    }
    log_line("vault", "Encrypted cookie vault deleted");
}

#[cfg(windows)]
pub fn encrypt_and_store_cookies(plaintext: &[u8]) -> Result<(), String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    if plaintext.is_empty() {
        return Err("Selected cookies file is empty.".to_string());
    }

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut entropy = DPAPI_ENTROPY.to_vec();
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };

    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            null(),
            &entropy_blob,
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };

    if ok == 0 || out_blob.pbData.is_null() {
        return Err("Windows DPAPI CryptProtectData failed to encrypt cookies.".to_string());
    }

    let encrypted = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pbData as _);
        vec
    };

    let dest = encrypted_cookies_path();
    fs::write(&dest, &encrypted)
        .map_err(|e| format!("Failed to write encrypted cookie vault: {}", e))?;
    log_line(
        "vault",
        &format!("Encrypted cookie vault saved ({} bytes)", encrypted.len()),
    );
    Ok(())
}

#[cfg(not(windows))]
pub fn encrypt_and_store_cookies(_plaintext: &[u8]) -> Result<(), String> {
    Err("Windows DPAPI encryption is only available on Windows.".to_string())
}

#[cfg(windows)]
pub fn decrypt_cookie_vault() -> Result<Vec<u8>, String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let path = encrypted_cookies_path();
    let encrypted = fs::read(&path)
        .map_err(|_| "Encrypted cookie vault not found. Import your cookies.txt in Settings.".to_string())?;
    if encrypted.is_empty() {
        return Err("Encrypted cookie vault is empty.".to_string());
    }

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len() as u32,
        pbData: encrypted.as_ptr() as *mut u8,
    };
    let mut entropy = DPAPI_ENTROPY.to_vec();
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            null_mut(),
            &entropy_blob,
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };

    if ok == 0 || out_blob.pbData.is_null() {
        return Err("Windows DPAPI CryptUnprotectData failed. Re-import your cookies.txt in Settings.".to_string());
    }

    let decrypted = unsafe {
        let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        // Zero out the OS-allocated plaintext buffer before freeing
        for b in slice.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
        LocalFree(out_blob.pbData as _);
        vec
    };

    Ok(decrypted)
}

#[cfg(not(windows))]
pub fn decrypt_cookie_vault() -> Result<Vec<u8>, String> {
    Err("Windows DPAPI decryption is only available on Windows.".to_string())
}

/// Import a plaintext `cookies.txt`, encrypt it into `%LOCALAPPDATA%\ytm-rust\cookies.enc`
/// via Windows DPAPI, and optionally securely wipe & delete the original plaintext file.
pub fn import_and_encrypt_cookie_file(
    source_path: &std::path::Path,
    delete_original: bool,
) -> Result<(), String> {
    let mut raw = fs::read(source_path)
        .map_err(|e| format!("Failed to read cookies file: {}", e))?;
    let res = encrypt_and_store_cookies(&raw);
    for b in &mut raw {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    res?;
    if delete_original {
        secure_delete_file(source_path);
        log_line("vault", "Original plaintext cookies.txt securely wiped and deleted");
    }
    Ok(())
}

/// Append a lightweight timestamped line to `%LOCALAPPDATA%\ytm-rust\app.log`.
/// Never call this with cookies, credentials, or sensitive headers.
pub fn log_line(component: &str, msg: &str) {
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    static START: OnceLock<Instant> = OnceLock::new();
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    let elapsed = START.get_or_init(Instant::now).elapsed().as_secs_f64();
    let _guard = LOCK.get_or_init(|| Mutex::new(())).lock();

    let path = app_log_path();
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[+{:8.3}s] [{}] {}", elapsed, component, msg);
    }
}

pub fn load_settings() -> AppSettings {
    let path = data_dir().join("settings.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &AppSettings) {
    let path = data_dir().join("settings.json");
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(path, json);
    }
}

pub fn load_favorites() -> Vec<Track> {
    let path = data_dir().join("favorites.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_favorites(favorites: &[Track]) {
    let path = data_dir().join("favorites.json");
    if let Ok(json) = serde_json::to_string_pretty(favorites) {
        let _ = fs::write(path, json);
    }
}

pub fn load_playlists() -> Vec<SavedPlaylist> {
    let path = data_dir().join("playlists.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_playlists(playlists: &[SavedPlaylist]) {
    let path = data_dir().join("playlists.json");
    if let Ok(json) = serde_json::to_string_pretty(playlists) {
        let _ = fs::write(path, json);
    }
}

pub fn format_duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "0:00".to_string();
    }
    let total = secs.floor() as u64;
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let s = total % 60;
    if hours > 0 {
        format!("{}:{:02}:{:02}", hours, mins, s)
    } else {
        format!("{}:{:02}", mins, s)
    }
}
