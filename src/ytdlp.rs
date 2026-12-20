use crate::state::{
    decrypt_cookie_vault, local_app_dir, log_line, secure_delete_file, CookieSource,
    DependencyStatus, Track,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::process::Command;

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const LIKED_MUSIC_URL: &str = "https://music.youtube.com/playlist?list=LM";

#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub url: String,
    pub quality_hint: String,
    pub resolved_at: Instant,
}

impl ResolvedStream {
    pub fn is_fresh(&self) -> bool {
        self.resolved_at.elapsed() < Duration::from_secs(25 * 60)
    }
}

/// Locate an executable on PATH or common Windows package manager install paths.
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if name.ends_with(".exe") {
        name.to_string()
    } else {
        format!("{}.exe", name)
    };

    // 1. Check PATH
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // 2. Check common Windows install locations (WinGet, Scoop, Chocolatey, Program Files)
    let mut extra_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(&local_app_data);
        extra_dirs.push(base.join("Microsoft").join("WinGet").join("Links"));
        extra_dirs.push(base.join("Programs").join("mpv"));
        extra_dirs.push(base.join("mpv"));
    }
    if let Ok(user_profile) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(&user_profile);
        extra_dirs.push(base.join("scoop").join("shims"));
    }
    extra_dirs.push(PathBuf::from(r"C:\Program Files\MPV Player"));
    extra_dirs.push(PathBuf::from(r"C:\Program Files (x86)\MPV Player"));
    extra_dirs.push(PathBuf::from(r"C:\Program Files\mpv"));
    extra_dirs.push(PathBuf::from(r"C:\Program Files (x86)\mpv"));
    extra_dirs.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin"));
    extra_dirs.push(PathBuf::from(r"C:\mpv"));

    for dir in extra_dirs {
        let candidate = dir.join(&exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    // 3. Scan WinGet Packages folder one level deep (e.g. shinchiro.mpv or yt-dlp)
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let pkg_root = PathBuf::from(local_app_data)
            .join("Microsoft")
            .join("WinGet")
            .join("Packages");
        if let Ok(entries) = std::fs::read_dir(&pkg_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let direct = path.join(&exe_name);
                    if direct.is_file() {
                        return Some(direct);
                    }
                    if let Ok(sub_entries) = std::fs::read_dir(&path) {
                        for sub in sub_entries.flatten() {
                            let nested = sub.path().join(&exe_name);
                            if nested.is_file() {
                                return Some(nested);
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

fn new_silent_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// RAII guard for an ephemeral decrypted cookie file passed to `yt-dlp`.
/// Automatically overwrites with zeroes and deletes the file as soon as the subprocess finishes.
struct EphemeralCookieGuard {
    temp_path: Option<PathBuf>,
}

impl Drop for EphemeralCookieGuard {
    fn drop(&mut self) {
        if let Some(ref p) = self.temp_path {
            secure_delete_file(p);
        }
    }
}

/// Apply local-only cookie flags. Cookies are never logged, persisted in plaintext, or uploaded.
/// For `CookieSource::EncryptedVault`, decrypts via Windows DPAPI into an ephemeral hidden
/// temp file that is zero-wiped and deleted immediately when the returned guard drops.
fn apply_cookie_args(
    cmd: &mut Command,
    cookie_source: &CookieSource,
) -> Result<EphemeralCookieGuard, String> {
    match cookie_source {
        CookieSource::None => Ok(EphemeralCookieGuard { temp_path: None }),
        CookieSource::Browser(kind) => {
            cmd.arg("--cookies-from-browser").arg(kind.as_ytdlp_arg());
            Ok(EphemeralCookieGuard { temp_path: None })
        }
        CookieSource::File(path) => {
            if !path.as_os_str().is_empty() {
                cmd.arg("--cookies").arg(path);
            }
            Ok(EphemeralCookieGuard { temp_path: None })
        }
        CookieSource::EncryptedVault => {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let mut plaintext = decrypt_cookie_vault()?;
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let temp_path = local_app_dir().join(format!(".tmp_{}_{}.ck", std::process::id(), seq));

            let write_res = {
                #[cfg(windows)]
                {
                    use std::io::Write;
                    use std::os::windows::fs::OpenOptionsExt;
                    // Use FILE_ATTRIBUTE_TEMPORARY (0x100) only — do NOT set FILE_ATTRIBUTE_HIDDEN (0x2),
                    // because yt-dlp calls save_cookies() on exit and Windows denies CreateFile(CREATE_ALWAYS)
                    // on HIDDEN files with PermissionError.
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .attributes(0x0000_0100)
                        .open(&temp_path)
                        .and_then(|mut f| f.write_all(&plaintext))
                }
                #[cfg(not(windows))]
                {
                    std::fs::write(&temp_path, &plaintext)
                }
            };

            // Zero out decrypted bytes in RAM immediately after writing
            for b in &mut plaintext {
                unsafe { std::ptr::write_volatile(b, 0) };
            }

            if let Err(e) = write_res {
                secure_delete_file(&temp_path);
                return Err(format!("Failed to prepare ephemeral cookie file: {}", e));
            }

            cmd.arg("--cookies").arg(&temp_path);
            Ok(EphemeralCookieGuard {
                temp_path: Some(temp_path),
            })
        }
    }
}

pub async fn check_dependencies() -> DependencyStatus {
    let yt_dlp_path = find_binary("yt-dlp");
    let mpv_path = find_binary("mpv");

    let yt_dlp_version = if let Some(ref p) = yt_dlp_path {
        new_silent_command(p)
            .arg("--version")
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        None
    };

    let mpv_version = if let Some(ref p) = mpv_path {
        new_silent_command(p)
            .arg("--version")
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .next()
                    .map(|l| l.trim().to_string())
            })
    } else {
        None
    };

    DependencyStatus {
        checked: true,
        yt_dlp_path,
        yt_dlp_version,
        mpv_path,
        mpv_version,
    }
}

fn classify_ytdlp_error(stderr: &str, cookie_source: &CookieSource) -> String {
    let lower = stderr.to_lowercase();
    if lower.contains("could not copy chrome cookie database")
        || lower.contains("failed to decrypt with dpapi")
        || lower.contains("app-bound")
        || lower.contains("cookie database")
    {
        return "Browser cookie access was blocked (Windows Chrome/Edge App-Bound Encryption or locked browser profile). Switch to Firefox cookies or export a local cookies.txt file in Settings.".to_string();
    }
    if lower.contains("sign in to confirm")
        || lower.contains("login required")
        || lower.contains("private playlist")
        || lower.contains("this playlist does not exist")
    {
        if !cookie_source.is_configured() {
            return "Authentication required. Configure local browser cookies or a cookies.txt file in Settings.".to_string();
        }
        return "YouTube rejected the cookie session or the playlist is unavailable. Try refreshing your cookies.txt or switching to Firefox cookies in Settings.".to_string();
    }
    if lower.contains("no such file or directory") && matches!(cookie_source, CookieSource::File(_)) {
        return "Selected cookies.txt file was not found. Please pick a valid file in Settings."
            .to_string();
    }

    // Return a concise, sanitized error line without exposing paths or cookie details
    let last_err = stderr
        .lines()
        .rev()
        .find(|l| l.contains("ERROR:"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("yt-dlp command failed");

    let trimmed = last_err.trim();
    if trimmed.len() > 220 {
        format!("{}...", &trimmed[..220])
    } else {
        trimmed.to_string()
    }
}

fn pick_compact_thumbnail(val: &Value, id: &str) -> Option<String> {
    if let Some(arr) = val.get("thumbnails").and_then(|t| t.as_array()) {
        // Prefer a compact thumbnail (~120-360px wide) to minimize bandwidth and RAM
        let mut best_url: Option<String> = None;
        let mut best_score: i64 = i64::MAX;

        for item in arr {
            let Some(url) = item.get("url").and_then(|u| u.as_str()) else {
                continue;
            };
            if url.is_empty() {
                continue;
            }
            let width = item.get("width").and_then(|w| w.as_i64()).unwrap_or(240);
            let score = (width - 200).abs();
            if score < best_score {
                best_score = score;
                best_url = Some(url.to_string());
            }
        }
        if best_url.is_some() {
            return best_url;
        }
    }

    if let Some(t) = val.get("thumbnail").and_then(|t| t.as_str()) {
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }

    if !id.is_empty() {
        Some(format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", id))
    } else {
        None
    }
}

fn parse_track_json(val: &Value) -> Option<Track> {
    let id = val
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let title = val
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled Track")
        .to_string();

    // Filter out unavailable/deleted placeholder entries in playlists
    if title == "[Deleted video]" || title == "[Private video]" {
        return None;
    }

    let artist = val
        .get("artist")
        .or_else(|| val.get("channel"))
        .or_else(|| val.get("uploader"))
        .or_else(|| val.get("creator"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown Artist")
        .to_string();

    let duration_secs = val.get("duration").and_then(|v| v.as_f64());
    let thumbnail_url = pick_compact_thumbnail(val, &id);

    let webpage_url = val
        .get("webpage_url")
        .or_else(|| val.get("url"))
        .and_then(|v| v.as_str())
        .map(|s| {
            if s.starts_with("http://") || s.starts_with("https://") {
                s.to_string()
            } else {
                format!("https://music.youtube.com/watch?v={}", id)
            }
        })
        .unwrap_or_else(|| format!("https://music.youtube.com/watch?v={}", id));

    Some(Track {
        id,
        title,
        artist,
        duration_secs,
        thumbnail_url,
        webpage_url,
    })
}

pub async fn search_tracks(
    yt_dlp: &Path,
    query: &str,
    cookie_source: &CookieSource,
) -> Result<Vec<Track>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let search_arg = format!("ytsearch20:{}", trimmed);
    let mut cmd = new_silent_command(yt_dlp);
    cmd.args([
        "-j",
        "--flat-playlist",
        "--no-warnings",
        "--ignore-errors",
    ]);
    let _cookie_guard = apply_cookie_args(&mut cmd, cookie_source)?;
    cmd.arg(&search_arg);

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to launch yt-dlp: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut tracks = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            if let Some(track) = parse_track_json(&val) {
                tracks.push(track);
            }
        }
    }

    if tracks.is_empty() && !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(classify_ytdlp_error(&stderr, cookie_source));
    }

    Ok(tracks)
}

pub async fn fetch_playlist(
    yt_dlp: &Path,
    url: &str,
    cookie_source: &CookieSource,
) -> Result<(String, Vec<Track>), String> {
    fetch_playlist_range(yt_dlp, url, cookie_source, None, None).await
}

/// Fetch a paginated slice (1-indexed inclusive `start..=end`) of a playlist via yt-dlp.
pub async fn fetch_playlist_range(
    yt_dlp: &Path,
    url: &str,
    cookie_source: &CookieSource,
    start: Option<usize>,
    end: Option<usize>,
) -> Result<(String, Vec<Track>), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("Please enter a playlist URL.".to_string());
    }

    let mut cmd = new_silent_command(yt_dlp);
    cmd.args([
        "-j",
        "--flat-playlist",
        "--no-warnings",
        "--ignore-errors",
    ]);
    if let Some(s) = start {
        cmd.arg("--playlist-start").arg(s.to_string());
    }
    if let Some(e) = end {
        cmd.arg("--playlist-end").arg(e.to_string());
    }
    let _cookie_guard = apply_cookie_args(&mut cmd, cookie_source)?;
    cmd.arg(trimmed);

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to launch yt-dlp: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut playlist_title: Option<String> = None;
    let mut tracks = Vec::new();

    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            if playlist_title.is_none() {
                if let Some(pt) = val
                    .get("playlist_title")
                    .or_else(|| val.get("playlist"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    playlist_title = Some(pt.to_string());
                }
            }
            if let Some(track) = parse_track_json(&val) {
                tracks.push(track);
            }
        }
    }

    if tracks.is_empty() && !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(classify_ytdlp_error(&stderr, cookie_source));
    }

    let title = playlist_title.unwrap_or_else(|| {
        if trimmed == LIKED_MUSIC_URL {
            "Liked Music".to_string()
        } else {
            "Imported Playlist".to_string()
        }
    });

    Ok((title, tracks))
}

/// Fetch similar / algorithm-recommended Radio tracks for a seed track via YouTube Music's
/// `RDAMVM{id}` mix (falling back to `RD{id}`), filtering out already-played/queued track IDs.
pub async fn fetch_radio_tracks(
    yt_dlp: &Path,
    seed_track: &Track,
    cookie_source: &CookieSource,
    exclude_ids: &std::collections::HashSet<String>,
    max_items: usize,
) -> Result<Vec<Track>, String> {
    let radio_urls = [
        format!(
            "https://music.youtube.com/watch?v={}&list=RDAMVM{}",
            seed_track.id, seed_track.id
        ),
        format!(
            "https://www.youtube.com/watch?v={}&list=RD{}",
            seed_track.id, seed_track.id
        ),
    ];

    let mut last_err = String::new();
    for url in radio_urls {
        log_line(
            "ytdlp",
            &format!("Fetching Radio mix for seed id={} (cookies={})", seed_track.id, cookie_source.summary()),
        );
        match fetch_playlist_range(yt_dlp, &url, cookie_source, Some(1), Some(max_items)).await {
            Ok((_, raw_tracks)) => {
                let mut seen = exclude_ids.clone();
                seen.insert(seed_track.id.clone());
                let filtered: Vec<Track> = raw_tracks
                    .into_iter()
                    .filter(|t| seen.insert(t.id.clone()))
                    .collect();
                if !filtered.is_empty() {
                    log_line(
                        "ytdlp",
                        &format!(
                            "Radio mix fetched {} similar tracks for seed id={}",
                            filtered.len(),
                            seed_track.id
                        ),
                    );
                    return Ok(filtered);
                }
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    if last_err.is_empty() {
        Err("No new similar tracks found for radio autoplay.".to_string())
    } else {
        Err(last_err)
    }
}

/// Build a personalized YouTube Music Home feed using the user's cookies & listening seeds
/// (last played track, cached Liked Music, or top Liked Music tracks fetched on demand).
pub async fn fetch_home_recommendations(
    yt_dlp: &Path,
    cookie_source: &CookieSource,
    seed_candidates: Vec<Track>,
) -> Result<(String, Vec<Track>), String> {
    let mut seeds = seed_candidates;

    // If no local seed exists yet and cookies are configured, fetch top 5 Liked Music tracks
    if seeds.is_empty() && cookie_source.is_configured() {
        if let Ok((_, liked_sample)) =
            fetch_playlist_range(yt_dlp, LIKED_MUSIC_URL, cookie_source, Some(1), Some(5)).await
        {
            seeds = liked_sample;
        }
    }

    if seeds.is_empty() {
        return Err(
            "Like a few songs on YouTube Music or play a track to personalize your Home mix."
                .to_string(),
        );
    }

    // Pick a seed (rotated randomly among available seeds so Refresh Mix yields fresh recommendations)
    let pick_idx = rand::random::<usize>() % seeds.len().min(10);
    let seed = seeds[pick_idx].clone();

    let exclude = std::collections::HashSet::new();
    let tracks = fetch_radio_tracks(yt_dlp, &seed, cookie_source, &exclude, 25).await?;
    Ok((format!("{} — {}", seed.title, seed.artist), tracks))
}

/// Summarize a resolved stream URL safely for logging (host + itag/client/protocol, no raw signature).
pub fn summarize_stream_url(url: &str) -> String {
    let host = url
        .split("://")
        .nth(1)
        .and_then(|s| s.split('/').next())
        .unwrap_or("unknown-host");
    let is_hls = url.contains("manifest.googlevideo.com") || url.contains(".m3u8");
    let itag = extract_query_param(url, "itag").unwrap_or_else(|| "?".to_string());
    let client = extract_query_param(url, "c").unwrap_or_else(|| "?".to_string());
    format!(
        "host={} hls={} itag={} c={} len={}",
        host,
        is_hls,
        itag,
        client,
        url.len()
    )
}

fn extract_query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split('?').nth(1)?;
    let prefix = format!("{}=", key);
    for pair in query.split('&') {
        if let Some(val) = pair.strip_prefix(&prefix) {
            return Some(val.to_string());
        }
    }
    None
}

/// Resolve a direct Google/YouTube audio stream URL via yt-dlp.
/// Prefers Premium 256kbps (`abr>=200`) when authenticated, then HLS `m3u8` audio
/// (which avoids YouTube's unauthenticated TVHTML5 5-second ad-gate HTTP 403),
/// falling back gracefully to `bestaudio`.
pub async fn resolve_audio_url(
    yt_dlp: &Path,
    track: &Track,
    cookie_source: &CookieSource,
) -> Result<ResolvedStream, String> {
    resolve_audio_url_with_format(
        yt_dlp,
        track,
        cookie_source,
        "bestaudio[abr>=200]/bestaudio[protocol^=m3u8]/bestaudio",
    )
    .await
}

/// Fallback resolver using plain `bestaudio` if primary resolution fails to play in mpv.
pub async fn resolve_audio_url_fallback(
    yt_dlp: &Path,
    track: &Track,
    cookie_source: &CookieSource,
) -> Result<ResolvedStream, String> {
    resolve_audio_url_with_format(yt_dlp, track, cookie_source, "bestaudio").await
}

async fn resolve_audio_url_with_format(
    yt_dlp: &Path,
    track: &Track,
    cookie_source: &CookieSource,
    format_expr: &str,
) -> Result<ResolvedStream, String> {
    let started = Instant::now();
    let watch_url = track.watch_url();
    log_line(
        "ytdlp",
        &format!(
            "Resolving audio for id={} format=\"{}\" cookies={} bin={}",
            track.id,
            format_expr,
            cookie_source.summary(),
            yt_dlp.display()
        ),
    );

    let mut cmd = new_silent_command(yt_dlp);
    cmd.args([
        "--get-url",
        "--no-playlist",
        "--no-warnings",
        "-f",
        format_expr,
    ]);
    let _cookie_guard = apply_cookie_args(&mut cmd, cookie_source)?;
    cmd.arg(&watch_url);

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to launch yt-dlp: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let err = classify_ytdlp_error(&stderr, cookie_source);
        log_line(
            "ytdlp",
            &format!(
                "Resolve FAILED for id={} in {}ms: {}",
                track.id,
                started.elapsed().as_millis(),
                err
            ),
        );
        return Err(err);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let url = stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("http://") || line.starts_with("https://"))
        .ok_or_else(|| {
            log_line("ytdlp", &format!("Resolve returned no URL for id={}", track.id));
            "yt-dlp did not return a playable audio stream URL.".to_string()
        })?
        .to_string();

    // Infer stream quality purely from YouTube's URL / itag
    let quality_hint = if url.contains("itag=141") {
        "256 kbps AAC (Premium)".to_string()
    } else if url.contains("itag=774") {
        "256 kbps Opus (Premium)".to_string()
    } else if url.contains("manifest.googlevideo.com") || url.contains(".m3u8") {
        "HLS High Audio (AAC)".to_string()
    } else if url.contains("itag=251") {
        "~160 kbps Opus".to_string()
    } else if url.contains("itag=140") {
        "128 kbps AAC".to_string()
    } else {
        "Best Audio".to_string()
    };

    log_line(
        "ytdlp",
        &format!(
            "Resolved id={} in {}ms ({}) -> {}",
            track.id,
            started.elapsed().as_millis(),
            quality_hint,
            summarize_stream_url(&url)
        ),
    );

    Ok(ResolvedStream {
        url,
        quality_hint,
        resolved_at: Instant::now(),
    })
}
