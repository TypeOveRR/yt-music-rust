use crate::player::PlayerCommand;
use crate::state::{log_line, Track};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone)]
pub enum SmtcUpdate {
    Metadata(Track),
    Playback {
        is_playing: bool,
        position_secs: f64,
    },
    Stopped,
}

#[derive(Debug, Clone, Copy)]
pub enum TrayAction {
    ToggleVisibility,
    Quit,
}

/// Generate a crisp 32x32 RGBA YouTube Music-inspired app & tray icon programmatically
/// so the single compiled binary requires zero external image assets at runtime.
pub fn generate_app_icon_rgba(size: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) / 2.0;
    let outer_r = size as f32 * 0.47;
    let inner_ring_r = size as f32 * 0.36;
    let inner_fill_r = size as f32 * 0.31;

    // Play triangle vertices in normalized [-1, 1] space
    let ax = -0.14_f32;
    let ay = -0.22_f32;
    let bx = -0.14_f32;
    let by = 0.22_f32;
    let cx = 0.26_f32;
    let cy = 0.0_f32;

    let point_in_triangle = |px: f32, py: f32| -> bool {
        let d1 = (px - bx) * (ay - by) - (ax - bx) * (py - by);
        let d2 = (px - cx) * (by - cy) - (bx - cx) * (py - cy);
        let d3 = (px - ax) * (cy - ay) - (cx - ax) * (py - ay);
        let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
        let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
        !(has_neg && has_pos)
    };

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let nx = dx / outer_r;
            let ny = dy / outer_r;

            let idx = ((y * size + x) * 4) as usize;
            if dist > outer_r + 0.7 {
                continue;
            }

            // Anti-aliased outer alpha
            let alpha = ((outer_r + 0.7 - dist).clamp(0.0, 1.0) * 255.0) as u8;

            if point_in_triangle(nx, ny) {
                // Crisp white play symbol
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = alpha;
            } else if dist <= inner_ring_r && dist >= inner_fill_r {
                // Subtle white ring inside red badge
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = ((alpha as f32) * 0.85) as u8;
            } else {
                // Signature YouTube Music crimson #FF0033
                rgba[idx] = 0xFF;
                rgba[idx + 1] = 0x00;
                rgba[idx + 2] = 0x33;
                rgba[idx + 3] = alpha;
            }
        }
    }
    rgba
}

/// Windows SMTC (System Media Transport Controls) integration via `souvlaki`.
/// Receives global hardware laptop media keys even inside fullscreen games.
pub struct SmtcManager {
    controls: Option<MediaControls>,
    last_duration_secs: Option<f64>,
}

impl SmtcManager {
    pub fn new(
        hwnd: Option<isize>,
        cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
    ) -> Self {
        let hwnd_ptr = hwnd.map(|h| h as *mut c_void);
        log_line("smtc", &format!("Initializing souvlaki SMTC with hwnd={:?}", hwnd));
        let config = PlatformConfig {
            dbus_name: "ytm_rust",
            display_name: "YT Music Rust",
            hwnd: hwnd_ptr,
        };

        let controls = match MediaControls::new(config) {
            Ok(mut ctrl) => {
                let tx = cmd_tx.clone();
                match ctrl.attach(move |event: MediaControlEvent| {
                    log_line("smtc", &format!("Received SMTC event: {:?}", event));
                    match event {
                        MediaControlEvent::Play => {
                            let _ = tx.send(PlayerCommand::Play);
                        }
                        MediaControlEvent::Pause => {
                            let _ = tx.send(PlayerCommand::Pause);
                        }
                        MediaControlEvent::Toggle => {
                            let _ = tx.send(PlayerCommand::TogglePause);
                        }
                        MediaControlEvent::Next => {
                            let _ = tx.send(PlayerCommand::Next);
                        }
                        MediaControlEvent::Previous => {
                            let _ = tx.send(PlayerCommand::Previous);
                        }
                        MediaControlEvent::Seek(SeekDirection::Forward) => {
                            // Some keyboards map media skip to FastForward
                            let _ = tx.send(PlayerCommand::Next);
                        }
                        MediaControlEvent::Seek(SeekDirection::Backward) => {
                            let _ = tx.send(PlayerCommand::Previous);
                        }
                        MediaControlEvent::Stop => {
                            let _ = tx.send(PlayerCommand::Stop);
                        }
                        MediaControlEvent::SetPosition(pos) => {
                            let _ = tx.send(PlayerCommand::SeekAbsolute(pos.0.as_secs_f64()));
                        }
                        MediaControlEvent::SetVolume(vol) => {
                            let _ = tx.send(PlayerCommand::SetVolume(vol * 100.0));
                        }
                        _ => {}
                    }
                }) {
                    Ok(()) => {
                        log_line("smtc", "SMTC attach succeeded (Play/Pause/Next/Previous enabled)");
                        let _ = ctrl.set_playback(MediaPlayback::Paused { progress: None });
                        Some(ctrl)
                    }
                    Err(e) => {
                        log_line("smtc", &format!("SMTC attach failed: {:?}", e));
                        None
                    }
                }
            }
            Err(e) => {
                log_line("smtc", &format!("MediaControls::new failed: {:?}", e));
                None
            }
        };

        Self {
            controls,
            last_duration_secs: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.controls.is_some()
    }

    pub fn apply_update(&mut self, update: SmtcUpdate) {
        let Some(ref mut ctrl) = self.controls else {
            return;
        };
        match update {
            SmtcUpdate::Metadata(track) => {
                let cover = track.best_thumbnail_url();
                self.last_duration_secs = track.duration_secs.filter(|d| *d > 0.0);
                let duration = self.last_duration_secs.map(Duration::from_secs_f64);
                let res = ctrl.set_metadata(MediaMetadata {
                    title: Some(&track.title),
                    artist: Some(&track.artist),
                    album: Some("YouTube Music"),
                    cover_url: cover.as_deref(),
                    duration,
                });
                if let Err(e) = res {
                    log_line(
                        "smtc",
                        &format!("set_metadata with cover failed ({:?}); retrying without cover", e),
                    );
                    if let Err(e2) = ctrl.set_metadata(MediaMetadata {
                        title: Some(&track.title),
                        artist: Some(&track.artist),
                        album: Some("YouTube Music"),
                        cover_url: None,
                        duration,
                    }) {
                        log_line("smtc", &format!("set_metadata fallback failed: {:?}", e2));
                    }
                }
            }
            SmtcUpdate::Playback {
                is_playing,
                position_secs,
            } => {
                // Only send timeline position when duration is known and pos <= duration,
                // otherwise Windows SMTC UpdateTimelineProperties returns E_INVALIDARG.
                let progress = self.last_duration_secs.map(|dur| {
                    let clamped = position_secs.clamp(0.0, dur);
                    MediaPosition(Duration::from_secs_f64(clamped))
                });
                let playback = if is_playing {
                    MediaPlayback::Playing { progress }
                } else {
                    MediaPlayback::Paused { progress }
                };
                if let Err(e) = ctrl.set_playback(playback) {
                    log_line("smtc", &format!("set_playback failed: {:?}", e));
                }
            }
            SmtcUpdate::Stopped => {
                let _ = ctrl.set_playback(MediaPlayback::Stopped);
            }
        }
    }
}

/// System Tray icon & menu handler. Must be created on the main UI thread (which owns the Win32 message loop).
pub struct SystemTrayManager {
    _tray_icon: Option<TrayIcon>,
}

impl SystemTrayManager {
    pub fn new(
        hwnd: Option<isize>,
        window_visible: Arc<AtomicBool>,
        egui_ctx: egui::Context,
        cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
        tray_action_tx: mpsc::UnboundedSender<TrayAction>,
    ) -> Self {
        let show_hide_item = MenuItem::new("Show / Hide", true, None);
        let play_pause_item = MenuItem::new("Play / Pause", true, None);
        let next_item = MenuItem::new("Next Track", true, None);
        let prev_item = MenuItem::new("Previous Track", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let show_hide_id: MenuId = show_hide_item.id().clone();
        let play_pause_id: MenuId = play_pause_item.id().clone();
        let next_id: MenuId = next_item.id().clone();
        let prev_id: MenuId = prev_item.id().clone();
        let quit_id: MenuId = quit_item.id().clone();

        let menu = Menu::new();
        let _ = menu.append(&show_hide_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&play_pause_item);
        let _ = menu.append(&next_item);
        let _ = menu.append(&prev_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit_item);

        let rgba = generate_app_icon_rgba(32);
        let tray_icon = Icon::from_rgba(rgba, 32, 32).ok().and_then(|icon| {
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("YT Music Rust — Native Gaming Player")
                .with_icon(icon)
                .build()
                .ok()
        });

        // Handle tray context menu clicks immediately on the Win32 message loop
        let vis_menu = Arc::clone(&window_visible);
        let ctx_menu = egui_ctx.clone();
        let cmd_menu = cmd_tx.clone();
        let act_menu = tray_action_tx.clone();

        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == show_hide_id {
                toggle_window_visibility(hwnd, &vis_menu, &ctx_menu);
                let _ = act_menu.send(TrayAction::ToggleVisibility);
            } else if event.id == play_pause_id {
                let _ = cmd_menu.send(PlayerCommand::TogglePause);
            } else if event.id == next_id {
                let _ = cmd_menu.send(PlayerCommand::Next);
            } else if event.id == prev_id {
                let _ = cmd_menu.send(PlayerCommand::Previous);
            } else if event.id == quit_id {
                // Make sure window wakes up so eframe processes the close cleanly
                show_window(hwnd, &vis_menu, &ctx_menu);
                let _ = act_menu.send(TrayAction::Quit);
            }
        }));

        // Left-clicking the tray icon toggles window Show/Hide
        let vis_click = Arc::clone(&window_visible);
        let ctx_click = egui_ctx;
        let act_click = tray_action_tx;
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_window_visibility(hwnd, &vis_click, &ctx_click);
                let _ = act_click.send(TrayAction::ToggleVisibility);
            }
        }));

        Self {
            _tray_icon: tray_icon,
        }
    }
}

#[cfg(windows)]
pub fn hide_window(hwnd: Option<isize>, window_visible: &AtomicBool, egui_ctx: &egui::Context) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    window_visible.store(false, Ordering::Relaxed);
    egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    if let Some(raw) = hwnd {
        unsafe {
            ShowWindow(raw as _, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
pub fn hide_window(_hwnd: Option<isize>, window_visible: &AtomicBool, egui_ctx: &egui::Context) {
    window_visible.store(false, Ordering::Relaxed);
    egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
}

#[cfg(windows)]
pub fn show_window(hwnd: Option<isize>, window_visible: &AtomicBool, egui_ctx: &egui::Context) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    window_visible.store(true, Ordering::Relaxed);
    egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    if let Some(raw) = hwnd {
        unsafe {
            ShowWindow(raw as _, SW_SHOW);
            ShowWindow(raw as _, SW_RESTORE);
            SetForegroundWindow(raw as _);
        }
    }
    egui_ctx.request_repaint();
}

#[cfg(not(windows))]
pub fn show_window(_hwnd: Option<isize>, window_visible: &AtomicBool, egui_ctx: &egui::Context) {
    window_visible.store(true, Ordering::Relaxed);
    egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    egui_ctx.request_repaint();
}

#[cfg(windows)]
pub fn toggle_window_visibility(
    hwnd: Option<isize>,
    window_visible: &AtomicBool,
    egui_ctx: &egui::Context,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    let currently_visible = if let Some(raw) = hwnd {
        unsafe { IsWindowVisible(raw as _) != 0 }
    } else {
        window_visible.load(Ordering::Relaxed)
    };

    if currently_visible {
        hide_window(hwnd, window_visible, egui_ctx);
    } else {
        show_window(hwnd, window_visible, egui_ctx);
    }
}

#[cfg(not(windows))]
pub fn toggle_window_visibility(
    hwnd: Option<isize>,
    window_visible: &AtomicBool,
    egui_ctx: &egui::Context,
) {
    if window_visible.load(Ordering::Relaxed) {
        hide_window(hwnd, window_visible, egui_ctx);
    } else {
        show_window(hwnd, window_visible, egui_ctx);
    }
}

/// Anti-cheat-safe global media hotkeys using the standard Win32 `RegisterHotKey` API
/// (NOT `SetWindowsHookEx` / `WH_KEYBOARD_LL`).
/// Runs on a dedicated blocking `GetMessageW` thread (0.00% idle CPU) so hardware
/// Next/Previous keys and `Ctrl+Alt+Right/Left` work globally while gaming or multitasking,
/// even when Windows SMTC doesn't route Next/Previous keys.
#[cfg(windows)]
pub fn spawn_global_media_hotkeys(cmd_tx: mpsc::UnboundedSender<PlayerCommand>) {
    use std::ptr::null_mut;
    use std::time::Instant;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VK_LEFT,
        VK_MEDIA_NEXT_TRACK, VK_MEDIA_PREV_TRACK, VK_RIGHT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    const ID_MEDIA_NEXT: i32 = 1;
    const ID_MEDIA_PREV: i32 = 2;
    const ID_CTRL_ALT_RIGHT: i32 = 3;
    const ID_CTRL_ALT_LEFT: i32 = 4;

    std::thread::Builder::new()
        .name("hotkey-worker".into())
        .spawn(move || unsafe {
            let ok_next = RegisterHotKey(
                null_mut(),
                ID_MEDIA_NEXT,
                MOD_NOREPEAT,
                VK_MEDIA_NEXT_TRACK as u32,
            ) != 0;
            let ok_prev = RegisterHotKey(
                null_mut(),
                ID_MEDIA_PREV,
                MOD_NOREPEAT,
                VK_MEDIA_PREV_TRACK as u32,
            ) != 0;
            let ok_ca_right = RegisterHotKey(
                null_mut(),
                ID_CTRL_ALT_RIGHT,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_RIGHT as u32,
            ) != 0;
            let ok_ca_left = RegisterHotKey(
                null_mut(),
                ID_CTRL_ALT_LEFT,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_LEFT as u32,
            ) != 0;

            log_line(
                "hotkey",
                &format!(
                    "RegisterHotKey: MediaNext={} MediaPrev={} Ctrl+Alt+Right={} Ctrl+Alt+Left={}",
                    ok_next, ok_prev, ok_ca_right, ok_ca_left
                ),
            );

            if !ok_next && !ok_prev && !ok_ca_right && !ok_ca_left {
                return;
            }

            let mut last_fire = Instant::now() - Duration::from_secs(1);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    // Brief 120ms debounce to avoid accidental double-skips
                    if last_fire.elapsed() < Duration::from_millis(120) {
                        continue;
                    }
                    last_fire = Instant::now();
                    match msg.wParam as i32 {
                        ID_MEDIA_NEXT | ID_CTRL_ALT_RIGHT => {
                            log_line("hotkey", &format!("WM_HOTKEY Next (id={})", msg.wParam));
                            let _ = cmd_tx.send(PlayerCommand::Next);
                        }
                        ID_MEDIA_PREV | ID_CTRL_ALT_LEFT => {
                            log_line("hotkey", &format!("WM_HOTKEY Previous (id={})", msg.wParam));
                            let _ = cmd_tx.send(PlayerCommand::Previous);
                        }
                        _ => {}
                    }
                }
            }

            let _ = UnregisterHotKey(null_mut(), ID_MEDIA_NEXT);
            let _ = UnregisterHotKey(null_mut(), ID_MEDIA_PREV);
            let _ = UnregisterHotKey(null_mut(), ID_CTRL_ALT_RIGHT);
            let _ = UnregisterHotKey(null_mut(), ID_CTRL_ALT_LEFT);
        })
        .ok();
}

#[cfg(not(windows))]
pub fn spawn_global_media_hotkeys(_cmd_tx: mpsc::UnboundedSender<PlayerCommand>) {}
