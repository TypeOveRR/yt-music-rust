use crate::media::SmtcUpdate;
use crate::state::{
    log_line, save_session, CookieSource, LoopMode, PlaybackSession, SharedPlayerState, Track,
};
use crate::ytdlp::{self, ResolvedStream};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

pub const MPV_PIPE_NAME: &str = r"\\.\pipe\ytm_rust_mpv";

#[derive(Debug, Clone)]
pub enum PlayerCommand {
    RestoreSession {
        session: PlaybackSession,
        autoplay: bool,
    },
    PlayTrackNow(Track),
    PlayTracks {
        tracks: Vec<Track>,
        start_index: usize,
        shuffle: bool,
    },
    Enqueue(Track),
    PlayQueueIndex(usize),
    RemoveQueueIndex(usize),
    MoveQueueItem {
        from: usize,
        to: usize,
    },
    ClearQueue,
    Play,
    Pause,
    TogglePause,
    Stop,
    Next,
    Previous,
    SeekAbsolute(f64),
    SetVolume(f64),
    ToggleMute,
    ToggleShuffle,
    CycleLoopMode,
    UpdateConfig {
        cookie_source: CookieSource,
        audio_cache_mb: u32,
        autoplay_radio: bool,
        yt_dlp_path: Option<PathBuf>,
        mpv_path: Option<PathBuf>,
    },
    Shutdown,
}

#[derive(Debug)]
enum InternalEvent {
    MpvProperty {
        id: u64,
        data: Value,
    },
    MpvStartFile,
    MpvFileLoaded,
    MpvPlaybackRestart,
    MpvEndFile {
        reason: String,
        file_error: Option<String>,
    },
    MpvLogMessage {
        prefix: String,
        level: String,
        text: String,
    },
    MpvStderr(String),
    MpvCommandError {
        request_id: Option<u64>,
        error: String,
    },
    MpvDisconnected,
    TrackResolved {
        generation: u64,
        track: Track,
        attempt: u8,
        result: Result<ResolvedStream, String>,
    },
    RetryLoad {
        generation: u64,
        track: Track,
        stream: ResolvedStream,
        attempt: u8,
    },
    PreResolved {
        track_id: String,
        result: Result<ResolvedStream, String>,
    },
    RadioFetched {
        seed_id: String,
        play_immediately: bool,
        result: Result<Vec<Track>, String>,
    },
}

#[derive(Clone)]
pub struct PlayerHandle {
    pub cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
    pub state: Arc<RwLock<SharedPlayerState>>,
}

impl PlayerHandle {
    pub fn send(&self, cmd: PlayerCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn snapshot(&self) -> SharedPlayerState {
        self.state.read().map(|g| g.clone()).unwrap_or_default()
    }
}

struct MpvConnection {
    child: Child,
    ipc_tx: mpsc::UnboundedSender<String>,
    next_req_id: AtomicU64,
}

impl MpvConnection {
    async fn send_command(&self, mut cmd: Value, log_label: &str) -> bool {
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        if let Some(obj) = cmd.as_object_mut() {
            obj.insert("request_id".to_string(), json!(req_id));
        }
        log_line("mpv-ipc-tx", &format!("req={} {}", req_id, log_label));
        let mut line = cmd.to_string();
        line.push('\n');
        self.ipc_tx.send(line).is_ok()
    }

    async fn shutdown(&mut self) {
        let _ = self
            .send_command(json!({ "command": ["quit"] }), "quit")
            .await;
        let _ = tokio::time::timeout(Duration::from_millis(450), self.child.wait()).await;
        let _ = self.child.kill().await;
        log_line("mpv", "mpv process stopped cleanly");
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_player_engine(
    rt: &tokio::runtime::Handle,
    initial_volume: f64,
    initial_cookie_source: CookieSource,
    initial_cache_mb: u32,
    initial_autoplay_radio: bool,
    egui_ctx: egui::Context,
    window_visible: Arc<AtomicBool>,
    smtc_tx: mpsc::UnboundedSender<SmtcUpdate>,
) -> PlayerHandle {
    let mut init_state = SharedPlayerState::default();
    init_state.volume = initial_volume.clamp(0.0, 100.0);

    let state = Arc::new(RwLock::new(init_state));
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

    let state_clone = Arc::clone(&state);
    rt.spawn(async move {
        let actor = PlayerActor {
            state: state_clone,
            egui_ctx,
            window_visible,
            smtc_tx,
            cookie_source: initial_cookie_source,
            audio_cache_mb: initial_cache_mb.clamp(4, 64),
            autoplay_radio: initial_autoplay_radio,
            yt_dlp_path: ytdlp::find_binary("yt-dlp"),
            mpv_path: ytdlp::find_binary("mpv"),
            mpv: None,
            stream_cache: HashMap::new(),
            load_generation: 0,
            expecting_eof_generation: None,
            active_load: None,
            has_loaded_into_mpv: false,
            resolving_track_id: None,
            last_mpv_error: None,
            active_pre_resolve_id: None,
            played_ids: HashSet::new(),
            radio_fetching_seed: None,
            pending_resume_seek: None,
            last_session_save: Instant::now(),
        };
        actor.run(cmd_rx).await;
    });

    PlayerHandle { cmd_tx, state }
}

struct ActiveLoad {
    generation: u64,
    track: Track,
    stream: ResolvedStream,
    attempt: u8,
}

struct PlayerActor {
    state: Arc<RwLock<SharedPlayerState>>,
    egui_ctx: egui::Context,
    window_visible: Arc<AtomicBool>,
    smtc_tx: mpsc::UnboundedSender<SmtcUpdate>,
    cookie_source: CookieSource,
    audio_cache_mb: u32,
    autoplay_radio: bool,
    yt_dlp_path: Option<PathBuf>,
    mpv_path: Option<PathBuf>,
    mpv: Option<MpvConnection>,
    stream_cache: HashMap<String, ResolvedStream>,
    load_generation: u64,
    expecting_eof_generation: Option<u64>,
    active_load: Option<ActiveLoad>,
    has_loaded_into_mpv: bool,
    resolving_track_id: Option<String>,
    last_mpv_error: Option<String>,
    active_pre_resolve_id: Option<String>,
    played_ids: HashSet<String>,
    radio_fetching_seed: Option<String>,
    pending_resume_seek: Option<(String, f64)>,
    last_session_save: Instant,
}

impl PlayerActor {
    fn notify_ui(&self) {
        if self.window_visible.load(Ordering::Relaxed) {
            self.egui_ctx.request_repaint();
        }
    }

    fn mutate_state<F: FnOnce(&mut SharedPlayerState)>(&self, f: F) {
        if let Ok(mut guard) = self.state.write() {
            f(&mut guard);
            guard.revision = guard.revision.wrapping_add(1);
        }
        self.notify_ui();
    }

    fn persist_session(&mut self) {
        let snapshot = self.state.read().ok().and_then(|g| {
            let cur = g.queue.current_index?;
            if g.queue.tracks.is_empty() || cur >= g.queue.tracks.len() {
                return None;
            }
            // Keep a compact window of up to 50 tracks centered around current_index
            let total = g.queue.tracks.len();
            let start = cur.saturating_sub(15);
            let end = (start + 50).min(total);
            let slice = g.queue.tracks[start..end].to_vec();
            Some(PlaybackSession {
                queue_tracks: slice,
                current_index: Some(cur - start),
                position_secs: g.position_secs,
                shuffle: g.queue.shuffle,
                loop_mode: g.queue.loop_mode,
            })
        });

        if let Some(session) = snapshot {
            self.last_session_save = Instant::now();
            tokio::task::spawn_blocking(move || {
                save_session(&session);
            });
        }
    }

    fn persist_session_sync(&self) {
        let snapshot = self.state.read().ok().and_then(|g| {
            let cur = g.queue.current_index?;
            if g.queue.tracks.is_empty() || cur >= g.queue.tracks.len() {
                return None;
            }
            let total = g.queue.tracks.len();
            let start = cur.saturating_sub(15);
            let end = (start + 50).min(total);
            let slice = g.queue.tracks[start..end].to_vec();
            Some(PlaybackSession {
                queue_tracks: slice,
                current_index: Some(cur - start),
                position_secs: g.position_secs,
                shuffle: g.queue.shuffle,
                loop_mode: g.queue.loop_mode,
            })
        });
        if let Some(session) = snapshot {
            save_session(&session);
        }
    }

    async fn run(mut self, mut cmd_rx: mpsc::UnboundedReceiver<PlayerCommand>) {
        let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<InternalEvent>();

        log_line(
            "player",
            &format!(
                "PlayerActor started | yt-dlp={:?} | mpv={:?}",
                self.yt_dlp_path, self.mpv_path
            ),
        );

        if self.mpv_path.is_some() {
            if let Err(err) = self.ensure_mpv(&internal_tx).await {
                log_line("player", &format!("Startup mpv init warning: {}", err));
            }
        }

        loop {
            tokio::select! {
                Some(cmd) = cmd_rx.recv() => {
                    if matches!(cmd, PlayerCommand::Shutdown) {
                        self.persist_session_sync();
                        if let Some(mut conn) = self.mpv.take() {
                            conn.shutdown().await;
                        }
                        let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
                        break;
                    }
                    self.handle_command(cmd, &internal_tx).await;
                }
                Some(ev) = internal_rx.recv() => {
                    self.handle_internal_event(ev, &internal_tx).await;
                }
                else => break,
            }
        }
    }

    async fn ensure_mpv(
        &mut self,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) -> Result<(), String> {
        if let Some(ref mut conn) = self.mpv {
            if let Ok(Some(exit)) = conn.child.try_wait() {
                log_line(
                    "mpv",
                    &format!("Existing mpv process exited unexpectedly ({}); respawning", exit),
                );
                self.mpv = None;
                self.has_loaded_into_mpv = false;
                self.mutate_state(|s| s.mpv_connected = false);
            } else {
                return Ok(());
            }
        }

        if self.mpv_path.is_none() {
            self.mpv_path = ytdlp::find_binary("mpv");
        }
        let Some(mpv_bin) = self.mpv_path.clone() else {
            let msg = "mpv.exe was not found. Install mpv (`winget install shinchiro.mpv`) and click Re-check.".to_string();
            log_line("mpv", &msg);
            return Err(msg);
        };

        if !mpv_bin.is_file() {
            let msg = format!("Resolved mpv path does not exist: {}", mpv_bin.display());
            log_line("mpv", &msg);
            self.mpv_path = None;
            return Err(msg);
        }

        let conn =
            spawn_and_connect_mpv(&mpv_bin, self.audio_cache_mb, internal_tx.clone()).await?;

        let (vol, muted) = self
            .state
            .read()
            .map(|s| (s.volume, s.muted))
            .unwrap_or((80.0, false));

        conn.send_command(
            json!({ "command": ["request_log_messages", "warn"] }),
            "request_log_messages warn",
        )
        .await;
        conn.send_command(
            json!({ "command": ["observe_property", 1, "time-pos"] }),
            "observe_property 1 time-pos",
        )
        .await;
        conn.send_command(
            json!({ "command": ["observe_property", 2, "duration"] }),
            "observe_property 2 duration",
        )
        .await;
        conn.send_command(
            json!({ "command": ["observe_property", 3, "pause"] }),
            "observe_property 3 pause",
        )
        .await;
        conn.send_command(
            json!({ "command": ["observe_property", 4, "idle-active"] }),
            "observe_property 4 idle-active",
        )
        .await;
        let effective_vol = if muted { 0.0 } else { vol };
        conn.send_command(
            json!({ "command": ["set_property", "volume", effective_vol] }),
            &format!("set_property volume {:.1}", effective_vol),
        )
        .await;

        self.mpv = Some(conn);
        self.mutate_state(|s| {
            s.mpv_connected = true;
        });
        Ok(())
    }

    async fn handle_command(
        &mut self,
        cmd: PlayerCommand,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        match cmd {
            PlayerCommand::RestoreSession { session, autoplay } => {
                let Some(idx) = session.current_index else {
                    return;
                };
                if session.queue_tracks.is_empty() || idx >= session.queue_tracks.len() {
                    return;
                }
                let track = session.queue_tracks[idx].clone();
                let resume_pos = session.position_secs.max(0.0);
                log_line(
                    "player",
                    &format!(
                        "Restoring session: id={} title=\"{}\" pos={:.1}s autoplay={}",
                        track.id, track.title, resume_pos, autoplay
                    ),
                );

                self.pending_resume_seek = if resume_pos > 2.0 {
                    Some((track.id.clone(), resume_pos))
                } else {
                    None
                };
                self.has_loaded_into_mpv = false;

                self.mutate_state(|s| {
                    s.queue.loop_mode = session.loop_mode;
                    s.queue.set_queue(session.queue_tracks, idx, session.shuffle);
                    s.position_secs = resume_pos;
                    s.duration_secs = track.duration_secs.unwrap_or(0.0);
                    s.is_playing = false;
                    s.is_loading = false;
                    s.error_message = None;
                });

                let _ = self.smtc_tx.send(SmtcUpdate::Metadata(track.clone()));
                let _ = self.smtc_tx.send(SmtcUpdate::Playback {
                    is_playing: false,
                    position_secs: resume_pos,
                });

                if autoplay {
                    self.start_playing_track(track, internal_tx).await;
                }
            }
            PlayerCommand::PlayTrackNow(track) => {
                self.pending_resume_seek = None;
                self.mutate_state(|s| {
                    s.queue.set_queue(vec![track.clone()], 0, s.queue.shuffle);
                    s.error_message = None;
                });
                self.start_playing_track(track, internal_tx).await;
            }
            PlayerCommand::PlayTracks {
                tracks,
                start_index,
                shuffle,
            } => {
                if tracks.is_empty() {
                    return;
                }
                self.pending_resume_seek = None;
                let chosen = {
                    let mut guard = self.state.write().unwrap();
                    guard.queue.set_queue(tracks, start_index, shuffle);
                    guard.error_message = None;
                    guard.revision = guard.revision.wrapping_add(1);
                    guard.queue.current_track().cloned()
                };
                self.notify_ui();
                if let Some(track) = chosen {
                    self.start_playing_track(track, internal_tx).await;
                }
            }
            PlayerCommand::Enqueue(track) => {
                let mut should_start = false;
                self.mutate_state(|s| {
                    let was_empty = s.queue.tracks.is_empty();
                    s.queue.tracks.push(track.clone());
                    if was_empty {
                        s.queue.current_index = Some(0);
                        should_start = true;
                    }
                    s.queue.recompute_planned_next();
                    s.status_message = Some(format!("Added \"{}\" to queue", track.title));
                });
                if should_start {
                    self.pending_resume_seek = None;
                    self.start_playing_track(track, internal_tx).await;
                } else {
                    self.maybe_pre_resolve_next(internal_tx);
                }
            }
            PlayerCommand::PlayQueueIndex(idx) => {
                self.pending_resume_seek = None;
                let track_opt = {
                    let mut guard = self.state.write().unwrap();
                    if idx < guard.queue.tracks.len() {
                        if let Some(cur) = guard.queue.current_index {
                            guard.queue.history.push(cur);
                        }
                        guard.queue.current_index = Some(idx);
                        guard.queue.recompute_planned_next();
                        guard.error_message = None;
                        guard.revision = guard.revision.wrapping_add(1);
                        guard.queue.current_track().cloned()
                    } else {
                        None
                    }
                };
                self.notify_ui();
                if let Some(track) = track_opt {
                    self.start_playing_track(track, internal_tx).await;
                }
            }
            PlayerCommand::RemoveQueueIndex(idx) => {
                self.mutate_state(|s| {
                    if idx >= s.queue.tracks.len() {
                        return;
                    }
                    s.queue.tracks.remove(idx);
                    if let Some(cur) = s.queue.current_index {
                        if idx < cur {
                            s.queue.current_index = Some(cur - 1);
                        } else if idx == cur {
                            if s.queue.tracks.is_empty() {
                                s.queue.current_index = None;
                            } else if cur >= s.queue.tracks.len() {
                                s.queue.current_index = Some(s.queue.tracks.len() - 1);
                            }
                        }
                    }
                    s.queue.recompute_planned_next();
                });
                self.maybe_pre_resolve_next(internal_tx);
            }
            PlayerCommand::MoveQueueItem { from, to } => {
                self.mutate_state(|s| {
                    let len = s.queue.tracks.len();
                    if from >= len || to >= len || from == to {
                        return;
                    }
                    let item = s.queue.tracks.remove(from);
                    s.queue.tracks.insert(to, item);
                    if let Some(cur) = s.queue.current_index {
                        if cur == from {
                            s.queue.current_index = Some(to);
                        } else if from < cur && to >= cur {
                            s.queue.current_index = Some(cur - 1);
                        } else if from > cur && to <= cur {
                            s.queue.current_index = Some(cur + 1);
                        }
                    }
                    s.queue.recompute_planned_next();
                });
                self.maybe_pre_resolve_next(internal_tx);
            }
            PlayerCommand::ClearQueue => {
                self.expecting_eof_generation = None;
                self.active_load = None;
                self.has_loaded_into_mpv = false;
                self.pending_resume_seek = None;
                if let Some(ref conn) = self.mpv {
                    conn.send_command(json!({ "command": ["stop"] }), "stop")
                        .await;
                }
                self.mutate_state(|s| {
                    s.queue.tracks.clear();
                    s.queue.current_index = None;
                    s.queue.planned_next_index = None;
                    s.queue.history.clear();
                    s.is_playing = false;
                    s.is_loading = false;
                    s.position_secs = 0.0;
                    s.duration_secs = 0.0;
                    s.active_quality_hint = None;
                    s.pre_resolved_track_id = None;
                    s.pre_resolving_track_id = None;
                    s.status_message = None;
                });
                let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
            }
            PlayerCommand::Play => {
                let has_track = self
                    .state
                    .read()
                    .ok()
                    .and_then(|s| s.queue.current_track().cloned());
                if self.mpv.is_none() || !self.has_loaded_into_mpv {
                    if let Some(track) = has_track {
                        self.start_playing_track(track, internal_tx).await;
                    }
                    return;
                }
                if let Some(ref conn) = self.mpv {
                    conn.send_command(
                        json!({ "command": ["set_property", "pause", false] }),
                        "set_property pause false",
                    )
                    .await;
                }
                self.mutate_state(|s| s.is_playing = true);
                self.sync_smtc_playback();
            }
            PlayerCommand::Pause => {
                if self.state.read().map(|s| s.is_loading).unwrap_or(false) {
                    // Cancel in-flight load cleanly
                    self.load_generation = self.load_generation.wrapping_add(1);
                    self.resolving_track_id = None;
                    self.expecting_eof_generation = None;
                    self.active_load = None;
                    if let Some(ref conn) = self.mpv {
                        conn.send_command(json!({ "command": ["stop"] }), "stop (pause during load)")
                            .await;
                    }
                    self.has_loaded_into_mpv = false;
                    self.mutate_state(|s| {
                        s.is_loading = false;
                        s.is_playing = false;
                        s.status_message = None;
                    });
                    self.sync_smtc_playback();
                    return;
                }
                if let Some(ref conn) = self.mpv {
                    conn.send_command(
                        json!({ "command": ["set_property", "pause", true] }),
                        "set_property pause true",
                    )
                    .await;
                }
                self.mutate_state(|s| s.is_playing = false);
                self.sync_smtc_playback();
                self.persist_session();
            }
            PlayerCommand::TogglePause => {
                let (currently_playing, current_track, is_loading, has_error) = {
                    let g = self.state.read().unwrap();
                    (
                        g.is_playing,
                        g.queue.current_track().cloned(),
                        g.is_loading,
                        g.error_message.is_some(),
                    )
                };
                if is_loading {
                    // Cancel in-flight load cleanly when user clicks Pause/Stop while loading
                    self.load_generation = self.load_generation.wrapping_add(1);
                    self.resolving_track_id = None;
                    self.expecting_eof_generation = None;
                    self.active_load = None;
                    if let Some(ref conn) = self.mpv {
                        conn.send_command(json!({ "command": ["stop"] }), "stop (cancel load)")
                            .await;
                    }
                    self.has_loaded_into_mpv = false;
                    self.mutate_state(|s| {
                        s.is_loading = false;
                        s.is_playing = false;
                        s.status_message = None;
                    });
                    self.sync_smtc_playback();
                    return;
                }
                if self.mpv.is_none()
                    || !self.has_loaded_into_mpv
                    || (!currently_playing && has_error)
                {
                    if let Some(track) = current_track {
                        self.start_playing_track(track, internal_tx).await;
                    }
                    return;
                }
                let next_paused = currently_playing;
                if let Some(ref conn) = self.mpv {
                    conn.send_command(
                        json!({ "command": ["set_property", "pause", next_paused] }),
                        &format!("set_property pause {}", next_paused),
                    )
                    .await;
                }
                self.mutate_state(|s| s.is_playing = !next_paused);
                self.sync_smtc_playback();
                if next_paused {
                    self.persist_session();
                }
            }
            PlayerCommand::Stop => {
                self.stop_playback().await;
            }
            PlayerCommand::Next => {
                self.pending_resume_seek = None;
                let (cur_track, q_len, cur_idx, next_track) = {
                    let mut guard = self.state.write().unwrap();
                    let cur = guard.queue.current_track().cloned();
                    let len = guard.queue.tracks.len();
                    let ci = guard.queue.current_index;
                    let next = guard.queue.advance_next(true);
                    guard.revision = guard.revision.wrapping_add(1);
                    (cur, len, ci, next)
                };
                log_line(
                    "player",
                    &format!(
                        "Command Next | cur_idx={:?}/{} -> next={:?}",
                        cur_idx,
                        q_len,
                        next_track.as_ref().map(|t| t.title.as_str())
                    ),
                );
                self.notify_ui();

                if let Some(track) = next_track {
                    self.start_playing_track(track, internal_tx).await;
                } else if self.autoplay_radio {
                    // End of queue: fetch similar Radio tracks and play immediately!
                    if let Some(seed) = cur_track {
                        // Keep current_index on seed while Radio fetches
                        self.mutate_state(|s| {
                            if s.queue.current_index.is_none() && !s.queue.tracks.is_empty() {
                                s.queue.current_index = Some(s.queue.tracks.len() - 1);
                            }
                            s.is_loading = true;
                            s.status_message =
                                Some("Loading similar tracks (Radio)...".to_string());
                        });
                        self.trigger_radio_fetch(seed, true, internal_tx);
                    } else {
                        self.stop_playback().await;
                    }
                } else {
                    self.stop_playback().await;
                }
            }
            PlayerCommand::Previous => {
                self.pending_resume_seek = None;
                let (pos, cur_idx, q_len) = self
                    .state
                    .read()
                    .map(|s| (s.position_secs, s.queue.current_index, s.queue.tracks.len()))
                    .unwrap_or((0.0, None, 0));
                log_line(
                    "player",
                    &format!(
                        "Command Previous | cur_idx={:?}/{} pos={:.2}s",
                        cur_idx, q_len, pos
                    ),
                );

                if pos > 3.0 && self.has_loaded_into_mpv {
                    if let Some(ref conn) = self.mpv {
                        conn.send_command(
                            json!({ "command": ["seek", 0.0, "absolute"] }),
                            "seek 0.0 absolute (previous restart)",
                        )
                        .await;
                    }
                    self.mutate_state(|s| s.position_secs = 0.0);
                    self.sync_smtc_playback();
                    return;
                }
                let prev_track = {
                    let mut guard = self.state.write().unwrap();
                    let t = guard.queue.advance_prev();
                    guard.revision = guard.revision.wrapping_add(1);
                    t
                };
                self.notify_ui();
                if let Some(track) = prev_track {
                    self.start_playing_track(track, internal_tx).await;
                }
            }
            PlayerCommand::SeekAbsolute(secs) => {
                let clamped = secs.max(0.0);
                if let Some(ref conn) = self.mpv {
                    if self.has_loaded_into_mpv {
                        conn.send_command(
                            json!({ "command": ["seek", clamped, "absolute"] }),
                            &format!("seek {:.2} absolute", clamped),
                        )
                        .await;
                    }
                }
                self.mutate_state(|s| s.position_secs = clamped);
                self.sync_smtc_playback();
            }
            PlayerCommand::SetVolume(vol) => {
                let clamped = vol.clamp(0.0, 100.0);
                self.mutate_state(|s| {
                    s.volume = clamped;
                    if clamped > 0.0 {
                        s.muted = false;
                    }
                });
                if let Some(ref conn) = self.mpv {
                    conn.send_command(
                        json!({ "command": ["set_property", "volume", clamped] }),
                        &format!("set_property volume {:.1}", clamped),
                    )
                    .await;
                }
            }
            PlayerCommand::ToggleMute => {
                let (new_muted, vol) = {
                    let mut g = self.state.write().unwrap();
                    g.muted = !g.muted;
                    g.revision = g.revision.wrapping_add(1);
                    (g.muted, g.volume)
                };
                self.notify_ui();
                if let Some(ref conn) = self.mpv {
                    let effective = if new_muted { 0.0 } else { vol };
                    conn.send_command(
                        json!({ "command": ["set_property", "volume", effective] }),
                        &format!("set_property volume {:.1}", effective),
                    )
                    .await;
                }
            }
            PlayerCommand::ToggleShuffle => {
                self.mutate_state(|s| {
                    s.queue.shuffle = !s.queue.shuffle;
                    s.queue.recompute_planned_next();
                });
                self.maybe_pre_resolve_next(internal_tx);
            }
            PlayerCommand::CycleLoopMode => {
                self.mutate_state(|s| {
                    s.queue.loop_mode = s.queue.loop_mode.cycle();
                    s.queue.recompute_planned_next();
                });
                self.maybe_pre_resolve_next(internal_tx);
            }
            PlayerCommand::UpdateConfig {
                cookie_source,
                audio_cache_mb,
                autoplay_radio,
                yt_dlp_path,
                mpv_path,
            } => {
                let cookie_changed = self.cookie_source != cookie_source;
                self.cookie_source = cookie_source;
                self.audio_cache_mb = audio_cache_mb.clamp(4, 64);
                self.autoplay_radio = autoplay_radio;
                if yt_dlp_path.is_some() {
                    self.yt_dlp_path = yt_dlp_path;
                }
                if mpv_path.is_some() {
                    self.mpv_path = mpv_path;
                }
                if cookie_changed {
                    self.stream_cache.clear();
                    self.mutate_state(|s| s.pre_resolved_track_id = None);
                }
                if self.mpv.is_none() && self.mpv_path.is_some() {
                    let _ = self.ensure_mpv(internal_tx).await;
                }
            }
            PlayerCommand::Shutdown => {}
        }
    }

    async fn stop_playback(&mut self) {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.resolving_track_id = None;
        self.expecting_eof_generation = None;
        self.active_load = None;
        self.has_loaded_into_mpv = false;
        if let Some(ref conn) = self.mpv {
            conn.send_command(json!({ "command": ["stop"] }), "stop")
                .await;
        }
        self.mutate_state(|s| {
            s.is_playing = false;
            s.is_loading = false;
            s.position_secs = 0.0;
            s.status_message = None;
        });
        let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
    }

    async fn start_playing_track(
        &mut self,
        track: Track,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        // Deduplicate: if this exact track is already resolving in-flight, don't cancel & restart it!
        if self.resolving_track_id.as_deref() == Some(track.id.as_str()) {
            log_line(
                "player",
                &format!(
                    "Ignoring duplicate play request while id={} is already resolving",
                    track.id
                ),
            );
            return;
        }

        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        self.expecting_eof_generation = None;
        self.active_load = None;
        self.has_loaded_into_mpv = false;
        self.last_mpv_error = None;

        // Immediately stop the previous track in mpv so it stops playing and cannot emit stale time-pos events
        if let Some(ref conn) = self.mpv {
            conn.send_command(
                json!({ "command": ["stop"] }),
                "stop (switching track)",
            )
            .await;
        }

        if self.played_ids.len() > 200 {
            self.played_ids.clear();
        }
        self.played_ids.insert(track.id.clone());

        log_line(
            "player",
            &format!(
                "Play requested gen={} id={} title=\"{}\"",
                generation, track.id, track.title
            ),
        );

        let initial_pos = self
            .pending_resume_seek
            .as_ref()
            .filter(|(id, _)| id == &track.id)
            .map(|(_, p)| *p)
            .unwrap_or(0.0);

        self.mutate_state(|s| {
            s.is_loading = true;
            s.is_playing = false;
            s.position_secs = initial_pos;
            s.duration_secs = track.duration_secs.unwrap_or(0.0);
            s.error_message = None;
            s.status_message = Some(format!("Resolving \"{}\"...", track.title));
        });
        let _ = self.smtc_tx.send(SmtcUpdate::Metadata(track.clone()));
        self.persist_session();

        if let Err(err) = self.ensure_mpv(internal_tx).await {
            self.resolving_track_id = None;
            self.mutate_state(|s| {
                s.is_loading = false;
                s.error_message = Some(err);
                s.status_message = None;
            });
            return;
        }

        if let Some(cached) = self.stream_cache.get(&track.id).cloned() {
            if cached.is_fresh() {
                self.resolving_track_id = None;
                log_line(
                    "player",
                    &format!("Using pre-resolved stream cache for id={}", track.id),
                );
                self.load_stream_into_mpv(generation, track, cached, 0, internal_tx)
                    .await;
                return;
            } else {
                self.stream_cache.remove(&track.id);
            }
        }

        if self.yt_dlp_path.is_none() {
            self.yt_dlp_path = ytdlp::find_binary("yt-dlp");
        }
        let Some(yt_dlp_bin) = self.yt_dlp_path.clone() else {
            self.resolving_track_id = None;
            self.mutate_state(|s| {
                s.is_loading = false;
                s.error_message = Some(
                    "yt-dlp was not found. Install yt-dlp (`winget install yt-dlp.yt-dlp`) and click Re-check."
                        .to_string(),
                );
                s.status_message = None;
            });
            return;
        };

        self.resolving_track_id = Some(track.id.clone());
        let cookie_source = self.cookie_source.clone();
        let tx = internal_tx.clone();
        tokio::spawn(async move {
            let result = ytdlp::resolve_audio_url(&yt_dlp_bin, &track, &cookie_source).await;
            let _ = tx.send(InternalEvent::TrackResolved {
                generation,
                track,
                attempt: 0,
                result,
            });
        });
    }

    async fn load_stream_into_mpv(
        &mut self,
        generation: u64,
        track: Track,
        stream: ResolvedStream,
        attempt: u8,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        if generation != self.load_generation {
            return;
        }

        if let Err(err) = self.ensure_mpv(internal_tx).await {
            self.mutate_state(|s| {
                s.is_loading = false;
                s.is_playing = false;
                s.status_message = None;
                s.error_message = Some(err);
            });
            return;
        }

        if self.stream_cache.len() > 10 {
            self.stream_cache.retain(|_, v| v.is_fresh());
        }
        self.stream_cache.insert(track.id.clone(), stream.clone());
        self.last_mpv_error = None;

        let summary = ytdlp::summarize_stream_url(&stream.url);
        let loaded = if let Some(ref conn) = self.mpv {
            let ok1 = conn
                .send_command(
                    json!({ "command": ["loadfile", stream.url, "replace"] }),
                    &format!("loadfile replace ({})", summary),
                )
                .await;
            let ok2 = conn
                .send_command(
                    json!({ "command": ["set_property", "pause", false] }),
                    "set_property pause false",
                )
                .await;
            ok1 && ok2
        } else {
            false
        };

        if !loaded {
            let err = format!("Lost connection to mpv IPC pipe ({}).", MPV_PIPE_NAME);
            log_line("player", &err);
            self.mpv = None;
            self.has_loaded_into_mpv = false;
            self.mutate_state(|s| {
                s.is_loading = false;
                s.is_playing = false;
                s.mpv_connected = false;
                s.status_message = None;
                s.error_message = Some(err);
            });
            return;
        }

        self.expecting_eof_generation = Some(generation);
        self.active_load = Some(ActiveLoad {
            generation,
            track: track.clone(),
            stream: stream.clone(),
            attempt,
        });

        self.mutate_state(|s| {
            s.is_loading = true;
            s.active_quality_hint = Some(stream.quality_hint);
            s.status_message = Some(format!("Buffering \"{}\"...", track.title));
            s.error_message = None;
        });
        let _ = self.smtc_tx.send(SmtcUpdate::Metadata(track));
    }

    fn maybe_prefetch_radio(&mut self, internal_tx: &mpsc::UnboundedSender<InternalEvent>) {
        if !self.autoplay_radio {
            return;
        }
        let seed_opt = self.state.read().ok().and_then(|s| {
            if s.queue.loop_mode != LoopMode::Off || s.queue.peek_next_track().is_some() {
                return None;
            }
            s.queue.current_track().cloned()
        });

        if let Some(seed) = seed_opt {
            self.trigger_radio_fetch(seed, false, internal_tx);
        }
    }

    fn trigger_radio_fetch(
        &mut self,
        seed: Track,
        play_immediately: bool,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        if !play_immediately && self.radio_fetching_seed.as_deref() == Some(seed.id.as_str()) {
            return;
        }
        let Some(yt_dlp_bin) = self.yt_dlp_path.clone().or_else(|| ytdlp::find_binary("yt-dlp"))
        else {
            return;
        };

        self.radio_fetching_seed = Some(seed.id.clone());
        let mut exclude = self.played_ids.clone();
        if let Ok(g) = self.state.read() {
            for t in &g.queue.tracks {
                exclude.insert(t.id.clone());
            }
        }
        let cookie_source = self.cookie_source.clone();
        let tx = internal_tx.clone();
        let seed_id = seed.id.clone();

        tokio::spawn(async move {
            let result =
                ytdlp::fetch_radio_tracks(&yt_dlp_bin, &seed, &cookie_source, &exclude, 15).await;
            let _ = tx.send(InternalEvent::RadioFetched {
                seed_id,
                play_immediately,
                result,
            });
        });
    }

    fn maybe_pre_resolve_next(&mut self, internal_tx: &mpsc::UnboundedSender<InternalEvent>) {
        let next_track = self
            .state
            .read()
            .ok()
            .and_then(|s| s.queue.peek_next_track().cloned());

        let Some(next_track) = next_track else {
            self.mutate_state(|s| {
                s.pre_resolved_track_id = None;
                s.pre_resolving_track_id = None;
            });
            self.maybe_prefetch_radio(internal_tx);
            return;
        };

        if let Some(cached) = self.stream_cache.get(&next_track.id) {
            if cached.is_fresh() {
                self.mutate_state(|s| {
                    s.pre_resolved_track_id = Some(next_track.id.clone());
                    s.pre_resolving_track_id = None;
                });
                return;
            }
        }

        if self.active_pre_resolve_id.as_deref() == Some(next_track.id.as_str()) {
            return;
        }

        let Some(yt_dlp_bin) = self.yt_dlp_path.clone().or_else(|| ytdlp::find_binary("yt-dlp"))
        else {
            return;
        };

        self.active_pre_resolve_id = Some(next_track.id.clone());
        self.mutate_state(|s| {
            s.pre_resolving_track_id = Some(next_track.id.clone());
        });

        let cookie_source = self.cookie_source.clone();
        let tx = internal_tx.clone();
        let track_id = next_track.id.clone();

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let result = ytdlp::resolve_audio_url(&yt_dlp_bin, &next_track, &cookie_source).await;
            let _ = tx.send(InternalEvent::PreResolved { track_id, result });
        });
    }

    async fn handle_internal_event(
        &mut self,
        ev: InternalEvent,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        match ev {
            InternalEvent::TrackResolved {
                generation,
                track,
                attempt,
                result,
            } => {
                if self.resolving_track_id.as_deref() == Some(track.id.as_str()) {
                    self.resolving_track_id = None;
                }
                // Always cache valid resolved URLs even if superseded, so switching back is instant
                if let Ok(ref stream) = result {
                    if self.stream_cache.len() > 16 {
                        self.stream_cache.retain(|_, v| v.is_fresh());
                    }
                    self.stream_cache.insert(track.id.clone(), stream.clone());
                }
                if generation != self.load_generation {
                    return;
                }
                match result {
                    Ok(stream) => {
                        self.load_stream_into_mpv(generation, track, stream, attempt, internal_tx)
                            .await;
                    }
                    Err(err) => {
                        self.mutate_state(|s| {
                            s.is_loading = false;
                            s.is_playing = false;
                            s.status_message = None;
                            s.error_message = Some(err);
                        });
                        let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
                    }
                }
            }
            InternalEvent::RetryLoad {
                generation,
                track,
                stream,
                attempt,
            } => {
                if generation != self.load_generation {
                    return;
                }
                log_line(
                    "player",
                    &format!(
                        "Retrying loadfile gen={} id={} attempt={}",
                        generation, track.id, attempt
                    ),
                );
                self.load_stream_into_mpv(generation, track, stream, attempt, internal_tx)
                    .await;
            }
            InternalEvent::PreResolved { track_id, result } => {
                if self.active_pre_resolve_id.as_deref() == Some(track_id.as_str()) {
                    self.active_pre_resolve_id = None;
                }
                match result {
                    Ok(stream) => {
                        self.stream_cache.insert(track_id.clone(), stream.clone());
                        // If the user already skipped to this exact track while pre-resolve was in-flight, load it right now!
                        if self.resolving_track_id.as_deref() == Some(track_id.as_str()) {
                            self.resolving_track_id = None;
                            let gen = self.load_generation;
                            let cur_track = self
                                .state
                                .read()
                                .ok()
                                .and_then(|s| s.queue.current_track().cloned());
                            if let Some(track) = cur_track {
                                if track.id == track_id {
                                    log_line(
                                        "player",
                                        &format!(
                                            "Pre-resolve completed first for active track id={}; loading immediately",
                                            track_id
                                        ),
                                    );
                                    self.load_stream_into_mpv(gen, track, stream, 0, internal_tx)
                                        .await;
                                    return;
                                }
                            }
                        }
                        self.mutate_state(|s| {
                            if s.queue.peek_next_track().map(|t| t.id.as_str())
                                == Some(track_id.as_str())
                            {
                                s.pre_resolved_track_id = Some(track_id);
                            }
                            s.pre_resolving_track_id = None;
                        });
                    }
                    Err(_) => {
                        self.mutate_state(|s| {
                            s.pre_resolving_track_id = None;
                        });
                    }
                }
            }
            InternalEvent::RadioFetched {
                seed_id,
                play_immediately,
                result,
            } => {
                if self.radio_fetching_seed.as_deref() == Some(seed_id.as_str()) {
                    self.radio_fetching_seed = None;
                }
                match result {
                    Ok(tracks) if !tracks.is_empty() => {
                        let next_to_play = {
                            let mut g = self.state.write().unwrap();
                            let existing: HashSet<String> =
                                g.queue.tracks.iter().map(|t| t.id.clone()).collect();
                            let mut added = 0;
                            for t in tracks {
                                if !existing.contains(&t.id) {
                                    g.queue.tracks.push(t);
                                    added += 1;
                                }
                            }
                            g.queue.recompute_planned_next();
                            g.revision = g.revision.wrapping_add(1);
                            log_line(
                                "player",
                                &format!(
                                    "Radio appended {} similar tracks (play_immediately={})",
                                    added, play_immediately
                                ),
                            );
                            if play_immediately {
                                g.queue.advance_next(false)
                            } else {
                                None
                            }
                        };
                        self.notify_ui();

                        if let Some(track) = next_to_play {
                            self.start_playing_track(track, internal_tx).await;
                        } else {
                            self.maybe_pre_resolve_next(internal_tx);
                        }
                    }
                    Ok(_) | Err(_) => {
                        if play_immediately {
                            self.mutate_state(|s| {
                                s.is_loading = false;
                                s.is_playing = false;
                                s.status_message = None;
                            });
                            let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
                        }
                    }
                }
            }
            InternalEvent::MpvStartFile => {
                log_line("mpv-event", "start-file");
            }
            InternalEvent::MpvFileLoaded => {
                if self.active_load.as_ref().map(|a| a.generation) != Some(self.load_generation) {
                    log_line("mpv-event", "Ignoring stale file-loaded for previous generation");
                    return;
                }
                log_line("mpv-event", "file-loaded (audio stream opened successfully)");
                self.has_loaded_into_mpv = true;

                // Apply pending startup resume seek if this is the resumed track
                let cur_id = self
                    .state
                    .read()
                    .ok()
                    .and_then(|s| s.queue.current_track().map(|t| t.id.clone()));
                if let Some((ref seek_id, seek_pos)) = self.pending_resume_seek {
                    if cur_id.as_deref() == Some(seek_id.as_str()) && seek_pos > 2.0 {
                        if let Some(ref conn) = self.mpv {
                            conn.send_command(
                                json!({ "command": ["seek", seek_pos, "absolute"] }),
                                &format!("seek {:.1} absolute (session resume)", seek_pos),
                            )
                            .await;
                        }
                        self.pending_resume_seek = None;
                    }
                }

                self.mutate_state(|s| {
                    s.is_loading = false;
                    s.is_playing = true;
                    s.status_message = None;
                    s.error_message = None;
                });
                self.sync_smtc_playback();
                self.persist_session();
                self.maybe_pre_resolve_next(internal_tx);
            }
            InternalEvent::MpvPlaybackRestart => {
                if self.active_load.as_ref().map(|a| a.generation) != Some(self.load_generation) {
                    return;
                }
                log_line("mpv-event", "playback-restart");
                self.has_loaded_into_mpv = true;
                self.mutate_state(|s| {
                    s.is_loading = false;
                    s.is_playing = true;
                    s.status_message = None;
                });
                self.sync_smtc_playback();
            }
            InternalEvent::MpvLogMessage {
                prefix,
                level,
                text,
            } => {
                let clean = text.trim();
                if !clean.is_empty() {
                    log_line("mpv-log", &format!("[{}:{}] {}", level, prefix, clean));
                    if level == "error" || level == "fatal" {
                        self.last_mpv_error = Some(format!("[{}] {}", prefix, clean));
                    }
                }
            }
            InternalEvent::MpvStderr(line) => {
                let clean = line.trim();
                if !clean.is_empty() {
                    log_line("mpv-stderr", clean);
                    if clean.to_lowercase().contains("error")
                        || clean.to_lowercase().contains("failed")
                    {
                        self.last_mpv_error = Some(clean.to_string());
                    }
                }
            }
            InternalEvent::MpvCommandError { request_id, error } => {
                log_line(
                    "mpv-ipc-rx",
                    &format!("Command error req={:?}: {}", request_id, error),
                );
            }
            InternalEvent::MpvProperty { id, data } => match id {
                1 => {
                    // Only accept time-pos updates once the active track is actually loaded in mpv
                    if !self.has_loaded_into_mpv {
                        return;
                    }
                    if let Some(pos) = data.as_f64() {
                        let mut should_save = false;
                        if let Ok(mut g) = self.state.write() {
                            g.position_secs = pos.max(0.0);
                            if g.is_playing
                                && self.last_session_save.elapsed() >= Duration::from_secs(12)
                            {
                                should_save = true;
                            }
                        }
                        if should_save {
                            self.persist_session();
                        }
                    }
                }
                2 => {
                    if let Some(dur) = data.as_f64() {
                        if dur > 0.0 && self.has_loaded_into_mpv {
                            let mut updated_track = None;
                            self.mutate_state(|s| {
                                s.duration_secs = dur;
                                if let Some(idx) = s.queue.current_index {
                                    if let Some(t) = s.queue.tracks.get_mut(idx) {
                                        if t.duration_secs.is_none()
                                            || (t.duration_secs.unwrap_or(0.0) - dur).abs() > 1.0
                                        {
                                            t.duration_secs = Some(dur);
                                            updated_track = Some(t.clone());
                                        }
                                    }
                                }
                            });
                            // Refresh SMTC metadata with real duration so timeline EndTime is valid
                            if let Some(track) = updated_track {
                                let _ = self.smtc_tx.send(SmtcUpdate::Metadata(track));
                                self.sync_smtc_playback();
                            }
                        }
                    }
                }
                3 => {
                    if let Some(paused) = data.as_bool() {
                        let changed = self
                            .state
                            .read()
                            .map(|s| !s.is_loading && s.is_playing == paused)
                            .unwrap_or(false);
                        if changed {
                            self.mutate_state(|s| s.is_playing = !paused);
                            self.sync_smtc_playback();
                        }
                    }
                }
                4 => {
                    if data.as_bool() == Some(true) {
                        self.mutate_state(|s| {
                            if !s.is_loading {
                                s.is_playing = false;
                            }
                        });
                    }
                }
                _ => {}
            },
            InternalEvent::MpvEndFile { reason, file_error } => {
                log_line(
                    "mpv-event",
                    &format!("end-file reason={} file_error={:?}", reason, file_error),
                );

                if reason == "eof" && self.expecting_eof_generation == Some(self.load_generation) {
                    self.expecting_eof_generation = None;
                    self.active_load = None;
                    self.has_loaded_into_mpv = false;

                    let (loop_mode, cur_track, next_track) = {
                        let mut g = self.state.write().unwrap();
                        let lm = g.queue.loop_mode;
                        let cur = g.queue.current_track().cloned();
                        let next = if lm == LoopMode::One {
                            cur.clone()
                        } else {
                            g.queue.advance_next(false)
                        };
                        g.revision = g.revision.wrapping_add(1);
                        (lm, cur, next)
                    };
                    self.notify_ui();

                    if let Some(track) = next_track {
                        self.start_playing_track(track, internal_tx).await;
                    } else if loop_mode == LoopMode::Off && self.autoplay_radio {
                        // Queue finished & pre-fetch hadn't completed yet -> fetch Radio & continue!
                        if let Some(seed) = cur_track {
                            self.mutate_state(|s| {
                                if s.queue.current_index.is_none() && !s.queue.tracks.is_empty() {
                                    s.queue.current_index = Some(s.queue.tracks.len() - 1);
                                }
                                s.is_loading = true;
                                s.is_playing = false;
                                s.status_message =
                                    Some("Autoplay: finding similar songs...".to_string());
                            });
                            self.trigger_radio_fetch(seed, true, internal_tx);
                        } else {
                            self.mutate_state(|s| {
                                s.is_playing = false;
                                s.position_secs = 0.0;
                            });
                            let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
                        }
                    } else if loop_mode == LoopMode::Off {
                        self.mutate_state(|s| {
                            s.is_playing = false;
                            s.position_secs = 0.0;
                        });
                        let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
                    }
                } else if reason == "error"
                    && self.expecting_eof_generation == Some(self.load_generation)
                {
                    let detail = self
                        .last_mpv_error
                        .clone()
                        .or(file_error)
                        .unwrap_or_else(|| "mpv failed to open audio stream".to_string());

                    if let Some(active) = self.active_load.take() {
                        if active.generation == self.load_generation && active.attempt == 0 {
                            self.stream_cache.remove(&active.track.id);

                            let is_tvhtml5_gate = active.stream.url.contains("c=TVHTML5")
                                && active.stream.resolved_at.elapsed() < Duration::from_secs(6);

                            if is_tvhtml5_gate {
                                let wait = Duration::from_millis(5600)
                                    .saturating_sub(active.stream.resolved_at.elapsed());
                                log_line(
                                    "player",
                                    &format!(
                                        "Detected TVHTML5 403 gate ({}); waiting {}ms before retrying loadfile",
                                        detail,
                                        wait.as_millis()
                                    ),
                                );
                                self.mutate_state(|s| {
                                    s.is_loading = true;
                                    s.is_playing = false;
                                    s.status_message =
                                        Some("Waiting for YouTube stream gate (5s)...".to_string());
                                });
                                let tx = internal_tx.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(wait).await;
                                    let _ = tx.send(InternalEvent::RetryLoad {
                                        generation: active.generation,
                                        track: active.track,
                                        stream: active.stream,
                                        attempt: 1,
                                    });
                                });
                                return;
                            } else if let Some(yt_dlp_bin) = self
                                .yt_dlp_path
                                .clone()
                                .or_else(|| ytdlp::find_binary("yt-dlp"))
                            {
                                log_line(
                                    "player",
                                    &format!(
                                        "Stream failed ({}); retrying with fallback format for id={}",
                                        detail, active.track.id
                                    ),
                                );
                                self.mutate_state(|s| {
                                    s.is_loading = true;
                                    s.is_playing = false;
                                    s.status_message =
                                        Some("Retrying with fallback audio stream...".to_string());
                                });
                                let cookie_source = self.cookie_source.clone();
                                let tx = internal_tx.clone();
                                tokio::spawn(async move {
                                    let res = ytdlp::resolve_audio_url_fallback(
                                        &yt_dlp_bin,
                                        &active.track,
                                        &cookie_source,
                                    )
                                    .await;
                                    let _ = tx.send(InternalEvent::TrackResolved {
                                        generation: active.generation,
                                        track: active.track,
                                        attempt: 1,
                                        result: res,
                                    });
                                });
                                return;
                            }
                        }
                    }

                    self.expecting_eof_generation = None;
                    let msg = format!(
                        "Playback failed: {} (see %LOCALAPPDATA%\\ytm-rust\\app.log)",
                        detail
                    );
                    log_line("player", &msg);
                    self.mutate_state(|s| {
                        s.is_loading = false;
                        s.is_playing = false;
                        s.status_message = None;
                        s.error_message = Some(msg);
                    });
                    let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
                }
            }
            InternalEvent::MpvDisconnected => {
                log_line("mpv", "IPC pipe disconnected");
                self.mpv = None;
                self.has_loaded_into_mpv = false;
                self.expecting_eof_generation = None;
                self.active_load = None;
                self.mutate_state(|s| {
                    s.mpv_connected = false;
                    s.is_playing = false;
                    s.is_loading = false;
                });
            }
        }
    }

    fn sync_smtc_playback(&self) {
        if let Ok(g) = self.state.read() {
            if g.queue.current_track().is_none() {
                let _ = self.smtc_tx.send(SmtcUpdate::Stopped);
            } else {
                let _ = self.smtc_tx.send(SmtcUpdate::Playback {
                    is_playing: g.is_playing,
                    position_secs: g.position_secs,
                });
            }
        }
    }
}

async fn spawn_and_connect_mpv(
    mpv_bin: &Path,
    audio_cache_mb: u32,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
) -> Result<MpvConnection, String> {
    let args = vec![
        "--no-ytdl".to_string(),
        "--no-video".to_string(),
        "--audio-display=no".to_string(),
        "--idle=yes".to_string(),
        "--force-window=no".to_string(),
        "--no-terminal".to_string(),
        "--msg-level=all=warn".to_string(),
        "--cache=yes".to_string(),
        format!("--demuxer-max-bytes={}MiB", audio_cache_mb),
        "--demuxer-max-back-bytes=4MiB".to_string(),
        format!("--input-ipc-server={}", MPV_PIPE_NAME),
    ];

    log_line(
        "mpv",
        &format!(
            "Spawning mpv: path=\"{}\" args={:?}",
            mpv_bin.display(),
            args
        ),
    );

    let mut cmd = Command::new(mpv_bin);
    #[cfg(windows)]
    {
        cmd.creation_flags(ytdlp::CREATE_NO_WINDOW);
    }
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        let msg = format!("Failed to spawn mpv ({}): {}", mpv_bin.display(), e);
        log_line("mpv", &msg);
        msg
    })?;

    let pid = child.id();
    log_line("mpv", &format!("Spawned mpv PID={:?}", pid));

    if let Some(stderr) = child.stderr.take() {
        let err_tx = internal_tx.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let _ = err_tx.send(InternalEvent::MpvStderr(line.clone()));
                    }
                }
            }
        });
    }

    #[cfg(windows)]
    let pipe_client = {
        use tokio::net::windows::named_pipe::ClientOptions;

        let mut connected = None;
        let mut last_err = String::new();
        for attempt in 1..=60 {
            match ClientOptions::new().open(MPV_PIPE_NAME) {
                Ok(client) => {
                    log_line(
                        "mpv-ipc",
                        &format!("Connected to {} on attempt {}", MPV_PIPE_NAME, attempt),
                    );
                    connected = Some(client);
                    break;
                }
                Err(e) => {
                    last_err = e.to_string();
                    if attempt == 1 || attempt % 10 == 0 {
                        log_line(
                            "mpv-ipc",
                            &format!(
                                "Waiting for {} (attempt {}/60): {}",
                                MPV_PIPE_NAME, attempt, last_err
                            ),
                        );
                    }
                    if let Ok(Some(status)) = child.try_wait() {
                        let msg = format!(
                            "mpv exited prematurely with {} before opening IPC pipe {}.",
                            status, MPV_PIPE_NAME
                        );
                        log_line("mpv-ipc", &msg);
                        return Err(msg);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
        connected.ok_or_else(|| {
            let _ = child.start_kill();
            let msg = format!(
                "Timed out connecting to mpv IPC pipe {} after 6s (last error: {}).",
                MPV_PIPE_NAME, last_err
            );
            log_line("mpv-ipc", &msg);
            msg
        })?
    };

    #[cfg(not(windows))]
    {
        let _ = child.start_kill();
        return Err("Windows Named Pipe IPC is only supported on Windows.".to_string());
    }

    #[cfg(windows)]
    {
        let (read_half, mut write_half) = tokio::io::split(pipe_client);
        let (ipc_tx, mut ipc_rx) = mpsc::unbounded_channel::<String>();

        tokio::spawn(async move {
            while let Some(line) = ipc_rx.recv().await {
                if let Err(e) = write_half.write_all(line.as_bytes()).await {
                    log_line("mpv-ipc-tx", &format!("Write failed: {}", e));
                    break;
                }
                if let Err(e) = write_half.flush().await {
                    log_line("mpv-ipc-tx", &format!("Flush failed: {}", e));
                    break;
                }
            }
        });

        tokio::spawn(async move {
            let mut reader = BufReader::new(read_half);
            let mut buf = String::new();
            loop {
                buf.clear();
                match reader.read_line(&mut buf).await {
                    Ok(0) | Err(_) => {
                        let _ = internal_tx.send(InternalEvent::MpvDisconnected);
                        break;
                    }
                    Ok(_) => {
                        let trimmed = buf.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                            if let Some(err_str) = val.get("error").and_then(|e| e.as_str()) {
                                let req_id = val.get("request_id").and_then(|r| r.as_u64());
                                if err_str != "success" {
                                    let _ = internal_tx.send(InternalEvent::MpvCommandError {
                                        request_id: req_id,
                                        error: err_str.to_string(),
                                    });
                                } else {
                                    log_line("mpv-ipc-rx", &format!("req={:?} ok", req_id));
                                }
                                continue;
                            }

                            if let Some(ev) = val.get("event").and_then(|e| e.as_str()) {
                                match ev {
                                    "property-change" => {
                                        if let Some(id) = val.get("id").and_then(|i| i.as_u64()) {
                                            let data =
                                                val.get("data").cloned().unwrap_or(Value::Null);
                                            let _ = internal_tx
                                                .send(InternalEvent::MpvProperty { id, data });
                                        }
                                    }
                                    "start-file" => {
                                        let _ = internal_tx.send(InternalEvent::MpvStartFile);
                                    }
                                    "file-loaded" => {
                                        let _ = internal_tx.send(InternalEvent::MpvFileLoaded);
                                    }
                                    "playback-restart" => {
                                        let _ = internal_tx.send(InternalEvent::MpvPlaybackRestart);
                                    }
                                    "end-file" => {
                                        let reason = val
                                            .get("reason")
                                            .and_then(|r| r.as_str())
                                            .unwrap_or("")
                                            .to_string();
                                        let file_error = val
                                            .get("file_error")
                                            .and_then(|e| e.as_str())
                                            .map(|s| s.to_string());
                                        let _ = internal_tx.send(InternalEvent::MpvEndFile {
                                            reason,
                                            file_error,
                                        });
                                    }
                                    "log-message" => {
                                        let prefix = val
                                            .get("prefix")
                                            .and_then(|p| p.as_str())
                                            .unwrap_or("mpv")
                                            .to_string();
                                        let level = val
                                            .get("level")
                                            .and_then(|l| l.as_str())
                                            .unwrap_or("info")
                                            .to_string();
                                        let text = val
                                            .get("text")
                                            .and_then(|t| t.as_str())
                                            .unwrap_or("")
                                            .to_string();
                                        let _ = internal_tx.send(InternalEvent::MpvLogMessage {
                                            prefix,
                                            level,
                                            text,
                                        });
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(MpvConnection {
            child,
            ipc_tx,
            next_req_id: AtomicU64::new(1),
        })
    }
}
