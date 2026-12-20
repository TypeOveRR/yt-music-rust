#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod media;
mod player;
mod state;
mod ui;
mod ytdlp;

use crate::media::{
    generate_app_icon_rgba, spawn_global_media_hotkeys, SmtcManager, SmtcUpdate,
    SystemTrayManager, TrayAction,
};
use crate::player::{spawn_player_engine, PlayerCommand};
use crate::state::{
    init_app_log, load_favorites, load_liked_cache, load_playlists, load_session, load_settings,
};
use crate::ui::{apply_ytm_theme, YtmApp};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

fn extract_win32_hwnd(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    let handle = cc.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

fn main() -> eframe::Result<()> {
    init_app_log();

    // Compact 2-worker Tokio runtime to minimize RAM & thread overhead during gaming
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("Failed to initialize Tokio runtime");
    let rt_handle = runtime.handle().clone();

    let icon_rgba = generate_app_icon_rgba(64);
    let icon_data = egui::IconData {
        rgba: icon_rgba,
        width: 64,
        height: 64,
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("YT Music")
            .with_inner_size([1120.0, 740.0])
            .with_min_inner_size([840.0, 540.0])
            .with_icon(Arc::new(icon_data)),
        ..Default::default()
    };

    eframe::run_native(
        "YT Music",
        options,
        Box::new(move |cc| {
            apply_ytm_theme(&cc.egui_ctx);

            let settings = load_settings();
            let favorites = load_favorites();
            let playlists = load_playlists();
            let liked_cache = load_liked_cache();
            let last_session = load_session();

            let hwnd = extract_win32_hwnd(cc);
            let window_visible = Arc::new(AtomicBool::new(true));
            let smtc_active = Arc::new(AtomicBool::new(false));

            let (smtc_tx, mut smtc_rx) = mpsc::unbounded_channel::<SmtcUpdate>();
            let (tray_action_tx, tray_action_rx) = mpsc::unbounded_channel::<TrayAction>();

            // Spawn headless mpv + yt-dlp async playback engine
            let player = spawn_player_engine(
                &rt_handle,
                settings.volume,
                settings.cookie_source.clone(),
                settings.audio_cache_mb,
                settings.autoplay_radio,
                cc.egui_ctx.clone(),
                Arc::clone(&window_visible),
                smtc_tx,
            );

            // Construct Windows SMTC (souvlaki) on the main UI thread (which owns the HWND
            // and has COM/WinRT initialized by winit), then move it to a zero-CPU blocking
            // listener thread so metadata & media keys stay live even when hidden to tray.
            let mut smtc = SmtcManager::new(hwnd, player.cmd_tx.clone());
            smtc_active.store(smtc.is_active(), Ordering::Relaxed);
            std::thread::Builder::new()
                .name("smtc-worker".into())
                .spawn(move || {
                    while let Some(update) = smtc_rx.blocking_recv() {
                        smtc.apply_update(update);
                    }
                })
                .ok();

            // Register anti-cheat-safe Win32 global hotkeys (VK_MEDIA_NEXT_TRACK,
            // VK_MEDIA_PREV_TRACK, Ctrl+Alt+Right/Left) on a 0%-CPU blocking thread
            spawn_global_media_hotkeys(player.cmd_tx.clone());

            // Restore last played session (and optionally resume playback from saved timestamp)
            if let Some(session) = last_session.clone() {
                player.send(PlayerCommand::RestoreSession {
                    session,
                    autoplay: settings.resume_autoplay_on_startup,
                });
            }

            // Initialize Windows System Tray on the main UI thread (which pumps the Win32 message loop)
            let tray = SystemTrayManager::new(
                hwnd,
                Arc::clone(&window_visible),
                cc.egui_ctx.clone(),
                player.cmd_tx.clone(),
                tray_action_tx,
            );

            Ok(Box::new(YtmApp::new(
                rt_handle,
                player,
                hwnd,
                window_visible,
                smtc_active,
                tray,
                tray_action_rx,
                settings,
                favorites,
                playlists,
                liked_cache,
                last_session,
                cc.egui_ctx.clone(),
            )))
        }),
    )
}
