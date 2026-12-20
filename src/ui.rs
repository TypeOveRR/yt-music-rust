use crate::media::{hide_window, TrayAction};
use crate::player::{PlayerCommand, PlayerHandle, MPV_PIPE_NAME};
use crate::state::{
    app_log_path, delete_encrypted_cookie_vault, encrypted_cookies_path, format_duration,
    has_encrypted_cookie_vault, import_and_encrypt_cookie_file, save_favorites, save_liked_cache,
    save_playlists, save_settings, session_path, AppSettings, BrowserKind, CookieSource,
    DependencyStatus, LikedCache, LoopMode, NavTab, PlaybackSession, SavedPlaylist,
    SharedPlayerState, Track,
};
use crate::ytdlp::{self, LIKED_MUSIC_URL};
use egui::{
    pos2, Align, Color32, ColorImage, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText,
    Sense, Shape, Stroke, TextureHandle, TextureOptions, Vec2,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

// YouTube Music-inspired dark palette
pub const BG_MAIN: Color32 = Color32::from_rgb(0x0F, 0x0F, 0x0F);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
pub const BG_BAR: Color32 = Color32::from_rgb(0x18, 0x18, 0x18);
pub const BG_CARD: Color32 = Color32::from_rgb(0x1C, 0x1C, 0x1C);
pub const BG_HOVER: Color32 = Color32::from_rgb(0x26, 0x26, 0x26);
pub const BORDER: Color32 = Color32::from_rgb(0x2B, 0x2B, 0x2B);
pub const ACCENT: Color32 = Color32::from_rgb(0xFF, 0x00, 0x33);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x3B, 0x12, 0x1B);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xAA, 0xAA, 0xAA);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x70, 0x70, 0x70);
pub const SUCCESS: Color32 = Color32::from_rgb(0x22, 0xC5, 0x5E);
pub const WARNING: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);

const MAX_CACHED_THUMBNAILS: usize = 128;
const LIKED_PAGE_SIZE: usize = 50;
const TRACK_ROW_HEIGHT: f32 = 64.0;
const QUEUE_ROW_HEIGHT: f32 = 58.0;

pub fn apply_ytm_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_MAIN;
    visuals.panel_fill = BG_MAIN;
    visuals.faint_bg_color = BG_CARD;
    visuals.extreme_bg_color = Color32::from_rgb(0x12, 0x12, 0x12);
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.weak_bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.weak_bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x40, 0x40, 0x40));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.active.bg_fill = Color32::from_rgb(0x30, 0x30, 0x30);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0x30, 0x30, 0x30);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.window_corner_radius = CornerRadius::same(10);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    style.spacing.slider_width = 110.0;
    style.spacing.scroll.bar_width = 7.0;
    ctx.set_global_style(style);
}

// ============================================================================
// Crisp Custom Vector Icons (Zero Unicode Font Dependency / Zero Tofu Boxes)
// ============================================================================

#[derive(Clone, Copy)]
enum VectorIcon {
    Play,
    Pause,
    LoadingDots,
    Previous,
    Next,
    Shuffle,
    Loop,
    LoopOne,
    VolumeHigh,
    VolumeLow,
    VolumeMuted,
    Queue,
    HeartFilled,
    HeartOutline,
    Close,
    ArrowUp,
    ArrowDown,
    MusicNote,
    Bolt,
}

fn paint_vector_icon(painter: &egui::Painter, rect: Rect, icon: VectorIcon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.5;
    let sw = (s * 0.22).clamp(1.4_f32, 2.2_f32);
    let stroke = Stroke::new(sw, color);

    match icon {
        VectorIcon::Play => {
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(c.x - s * 0.48, c.y - s * 0.68),
                    pos2(c.x - s * 0.48, c.y + s * 0.68),
                    pos2(c.x + s * 0.68, c.y),
                ],
                color,
                Stroke::NONE,
            ));
        }
        VectorIcon::Pause => {
            let bw = (s * 0.34).max(2.5);
            let bh = s * 1.24;
            let gap = s * 0.22;
            painter.rect_filled(
                Rect::from_center_size(pos2(c.x - gap - bw * 0.5, c.y), Vec2::new(bw, bh)),
                CornerRadius::same(1),
                color,
            );
            painter.rect_filled(
                Rect::from_center_size(pos2(c.x + gap + bw * 0.5, c.y), Vec2::new(bw, bh)),
                CornerRadius::same(1),
                color,
            );
        }
        VectorIcon::LoadingDots => {
            let r = (s * 0.20).max(1.6);
            let dx = s * 0.52;
            painter.circle_filled(pos2(c.x - dx, c.y), r, color);
            painter.circle_filled(pos2(c.x, c.y), r, color);
            painter.circle_filled(pos2(c.x + dx, c.y), r, color);
        }
        VectorIcon::Previous => {
            // Left vertical bar + left-pointing triangle
            let bar_w = (s * 0.22).max(2.0);
            painter.rect_filled(
                Rect::from_center_size(pos2(c.x - s * 0.56, c.y), Vec2::new(bar_w, s * 1.15)),
                CornerRadius::same(1),
                color,
            );
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(c.x - s * 0.36, c.y),
                    pos2(c.x + s * 0.62, c.y - s * 0.58),
                    pos2(c.x + s * 0.62, c.y + s * 0.58),
                ],
                color,
                Stroke::NONE,
            ));
        }
        VectorIcon::Next => {
            // Right-pointing triangle + right vertical bar
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(c.x - s * 0.62, c.y - s * 0.58),
                    pos2(c.x - s * 0.62, c.y + s * 0.58),
                    pos2(c.x + s * 0.36, c.y),
                ],
                color,
                Stroke::NONE,
            ));
            let bar_w = (s * 0.22).max(2.0);
            painter.rect_filled(
                Rect::from_center_size(pos2(c.x + s * 0.56, c.y), Vec2::new(bar_w, s * 1.15)),
                CornerRadius::same(1),
                color,
            );
        }
        VectorIcon::Shuffle => {
            // Two crossing arrows
            let l = c.x - s * 0.72;
            let r = c.x + s * 0.68;
            let t = c.y - s * 0.46;
            let b = c.y + s * 0.46;
            let m1 = c.x - s * 0.22;
            let m2 = c.x + s * 0.22;

            // Top-left to bottom-right
            painter.line_segment([pos2(l, t), pos2(m1, t)], stroke);
            painter.line_segment([pos2(m1, t), pos2(m2, b)], stroke);
            painter.line_segment([pos2(m2, b), pos2(r, b)], stroke);
            // Bottom-left to top-right
            painter.line_segment([pos2(l, b), pos2(m1, b)], stroke);
            painter.line_segment([pos2(m1, b), pos2(m2, t)], stroke);
            painter.line_segment([pos2(m2, t), pos2(r, t)], stroke);

            // Right arrowheads
            let ah = s * 0.26;
            painter.line_segment([pos2(r - ah, t - ah), pos2(r, t)], stroke);
            painter.line_segment([pos2(r - ah, t + ah), pos2(r, t)], stroke);
            painter.line_segment([pos2(r - ah, b - ah), pos2(r, b)], stroke);
            painter.line_segment([pos2(r - ah, b + ah), pos2(r, b)], stroke);
        }
        VectorIcon::Loop | VectorIcon::LoopOne => {
            let l = c.x - s * 0.68;
            let r = c.x + s * 0.68;
            let t = c.y - s * 0.42;
            let b = c.y + s * 0.42;
            let ah = s * 0.25;

            // Top horizontal + left vertical stub + top-right arrowhead
            painter.line_segment([pos2(l, c.y - s * 0.08), pos2(l, t)], stroke);
            painter.line_segment([pos2(l, t), pos2(r, t)], stroke);
            painter.line_segment([pos2(r - ah, t - ah), pos2(r, t)], stroke);
            painter.line_segment([pos2(r - ah, t + ah), pos2(r, t)], stroke);

            // Bottom horizontal + right vertical stub + bottom-left arrowhead
            painter.line_segment([pos2(r, c.y + s * 0.08), pos2(r, b)], stroke);
            painter.line_segment([pos2(r, b), pos2(l, b)], stroke);
            painter.line_segment([pos2(l + ah, b - ah), pos2(l, b)], stroke);
            painter.line_segment([pos2(l + ah, b + ah), pos2(l, b)], stroke);

            if matches!(icon, VectorIcon::LoopOne) {
                painter.text(
                    c,
                    egui::Align2::CENTER_CENTER,
                    "1",
                    FontId::proportional((s * 0.85).max(8.5)),
                    color,
                );
            }
        }
        VectorIcon::VolumeHigh | VectorIcon::VolumeLow | VectorIcon::VolumeMuted => {
            // Speaker cone body (rectangle + trapezoid)
            let x0 = c.x - s * 0.72;
            let x1 = c.x - s * 0.34;
            let x2 = c.x + s * 0.06;
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(x0, c.y - s * 0.28),
                    pos2(x1, c.y - s * 0.28),
                    pos2(x2, c.y - s * 0.62),
                    pos2(x2, c.y + s * 0.62),
                    pos2(x1, c.y + s * 0.28),
                    pos2(x0, c.y + s * 0.28),
                ],
                color,
                Stroke::NONE,
            ));

            match icon {
                VectorIcon::VolumeMuted => {
                    let xl = c.x + s * 0.24;
                    let xr = c.x + s * 0.76;
                    let yt = c.y - s * 0.28;
                    let yb = c.y + s * 0.28;
                    painter.line_segment([pos2(xl, yt), pos2(xr, yb)], stroke);
                    painter.line_segment([pos2(xl, yb), pos2(xr, yt)], stroke);
                }
                VectorIcon::VolumeLow => {
                    let wx = c.x + s * 0.32;
                    painter.line_segment(
                        [pos2(wx, c.y - s * 0.28), pos2(wx + s * 0.08, c.y)],
                        stroke,
                    );
                    painter.line_segment(
                        [pos2(wx + s * 0.08, c.y), pos2(wx, c.y + s * 0.28)],
                        stroke,
                    );
                }
                VectorIcon::VolumeHigh => {
                    let w1 = c.x + s * 0.28;
                    painter.line_segment(
                        [pos2(w1, c.y - s * 0.26), pos2(w1 + s * 0.08, c.y)],
                        stroke,
                    );
                    painter.line_segment(
                        [pos2(w1 + s * 0.08, c.y), pos2(w1, c.y + s * 0.26)],
                        stroke,
                    );
                    let w2 = c.x + s * 0.56;
                    painter.line_segment(
                        [pos2(w2, c.y - s * 0.52), pos2(w2 + s * 0.14, c.y)],
                        stroke,
                    );
                    painter.line_segment(
                        [pos2(w2 + s * 0.14, c.y), pos2(w2, c.y + s * 0.52)],
                        stroke,
                    );
                }
                _ => {}
            }
        }
        VectorIcon::Queue => {
            let l = c.x - s * 0.65;
            let r = c.x + s * 0.65;
            let dy = s * 0.44;
            painter.line_segment([pos2(l, c.y - dy), pos2(r, c.y - dy)], stroke);
            painter.line_segment([pos2(l, c.y), pos2(r, c.y)], stroke);
            painter.line_segment([pos2(l, c.y + dy), pos2(r - s * 0.25, c.y + dy)], stroke);
        }
        VectorIcon::HeartFilled => {
            let r = s * 0.38;
            let top_y = c.y - s * 0.20;
            painter.circle_filled(pos2(c.x - r * 0.88, top_y), r, color);
            painter.circle_filled(pos2(c.x + r * 0.88, top_y), r, color);
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(c.x - r * 1.72, top_y + r * 0.35),
                    pos2(c.x + r * 1.72, top_y + r * 0.35),
                    pos2(c.x, c.y + s * 0.72),
                ],
                color,
                Stroke::NONE,
            ));
        }
        VectorIcon::HeartOutline => {
            let r = s * 0.34;
            let top_y = c.y - s * 0.18;
            let pts = vec![
                pos2(c.x, c.y + s * 0.66),
                pos2(c.x - s * 0.68, top_y + r * 0.30),
                pos2(c.x - s * 0.62, top_y - r * 0.60),
                pos2(c.x - s * 0.26, top_y - r * 0.85),
                pos2(c.x, top_y - r * 0.15),
                pos2(c.x + s * 0.26, top_y - r * 0.85),
                pos2(c.x + s * 0.62, top_y - r * 0.60),
                pos2(c.x + s * 0.68, top_y + r * 0.30),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        VectorIcon::Close => {
            let d = s * 0.52;
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], stroke);
            painter.line_segment([pos2(c.x - d, c.y + d), pos2(c.x + d, c.y - d)], stroke);
        }
        VectorIcon::ArrowUp => {
            let d = s * 0.48;
            painter.line_segment([pos2(c.x - d, c.y + d * 0.4), pos2(c.x, c.y - d * 0.5)], stroke);
            painter.line_segment([pos2(c.x, c.y - d * 0.5), pos2(c.x + d, c.y + d * 0.4)], stroke);
        }
        VectorIcon::ArrowDown => {
            let d = s * 0.48;
            painter.line_segment([pos2(c.x - d, c.y - d * 0.4), pos2(c.x, c.y + d * 0.5)], stroke);
            painter.line_segment([pos2(c.x, c.y + d * 0.5), pos2(c.x + d, c.y - d * 0.4)], stroke);
        }
        VectorIcon::MusicNote => {
            let stem_x = c.x + s * 0.18;
            let head_c = pos2(c.x - s * 0.10, c.y + s * 0.42);
            painter.circle_filled(head_c, s * 0.28, color);
            painter.line_segment(
                [pos2(stem_x, c.y + s * 0.40), pos2(stem_x, c.y - s * 0.58)],
                stroke,
            );
            painter.line_segment(
                [pos2(stem_x, c.y - s * 0.58), pos2(stem_x + s * 0.42, c.y - s * 0.36)],
                stroke,
            );
        }
        VectorIcon::Bolt => {
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(c.x + s * 0.12, c.y - s * 0.72),
                    pos2(c.x - s * 0.44, c.y + s * 0.06),
                    pos2(c.x + s * 0.04, c.y + s * 0.06),
                ],
                color,
                Stroke::NONE,
            ));
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(c.x - s * 0.04, c.y - s * 0.06),
                    pos2(c.x + s * 0.44, c.y - s * 0.06),
                    pos2(c.x - s * 0.12, c.y + s * 0.72),
                ],
                color,
                Stroke::NONE,
            ));
        }
    }
}

fn vector_icon_button(
    ui: &mut egui::Ui,
    icon: VectorIcon,
    btn_size: Vec2,
    icon_size: f32,
    fg: Color32,
    bg: Color32,
    hover_bg: Color32,
    corner_radius: u8,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(btn_size, Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() { hover_bg } else { bg };
        if fill != Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(corner_radius), fill);
        }
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
        paint_vector_icon(ui.painter(), icon_rect, icon, fg);
    }
    resp.on_hover_text(tooltip)
}

// ============================================================================
// Non-Thrashing, Bounded Async Thumbnail Cache (Max Once Per Session, <= 3 Concurrent)
// ============================================================================

struct LoadedThumb {
    url: String,
    image: Option<ColorImage>,
}

pub struct ThumbnailCache {
    loaded: HashMap<String, TextureHandle>,
    order: VecDeque<String>,
    in_flight: HashSet<String>,
    failed: HashSet<String>,
    /// Strict once-per-session ledger so evicted thumbnails NEVER re-trigger infinite fetch loops
    requested_once: HashSet<String>,
    req_tx: mpsc::UnboundedSender<String>,
    res_rx: mpsc::UnboundedReceiver<LoadedThumb>,
}

impl ThumbnailCache {
    pub fn new(
        rt: &tokio::runtime::Handle,
        egui_ctx: egui::Context,
        window_visible: Arc<AtomicBool>,
    ) -> Self {
        let (req_tx, mut req_rx) = mpsc::unbounded_channel::<String>();
        let (res_tx, res_rx) = mpsc::unbounded_channel::<LoadedThumb>();

        rt.spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(3)
                .build()
                .unwrap_or_default();

            // Strictly cap concurrent HTTP thumbnail downloads to 3
            let semaphore = Arc::new(tokio::sync::Semaphore::new(3));

            while let Some(url) = req_rx.recv().await {
                let permit = match semaphore.clone().acquire_owned().await {
                    Ok(p) => p,
                    Err(_) => break,
                };
                let client = client.clone();
                let res_tx = res_tx.clone();
                let ctx = egui_ctx.clone();
                let vis = Arc::clone(&window_visible);

                tokio::spawn(async move {
                    let _permit = permit;
                    let decoded = fetch_and_decode_thumb(&client, &url).await;
                    let _ = res_tx.send(LoadedThumb {
                        url,
                        image: decoded,
                    });
                    if vis.load(Ordering::Relaxed) {
                        ctx.request_repaint();
                    }
                });
            }
        });

        Self {
            loaded: HashMap::new(),
            order: VecDeque::new(),
            in_flight: HashSet::new(),
            failed: HashSet::new(),
            requested_once: HashSet::new(),
            req_tx,
            res_rx,
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context, enabled: bool) {
        while let Ok(item) = self.res_rx.try_recv() {
            self.in_flight.remove(&item.url);
            if !enabled {
                continue;
            }
            match item.image {
                Some(img) => {
                    if !self.loaded.contains_key(&item.url) {
                        if self.order.len() >= MAX_CACHED_THUMBNAILS {
                            if let Some(oldest) = self.order.pop_front() {
                                self.loaded.remove(&oldest);
                            }
                        }
                        let handle = ctx.load_texture(
                            format!("thumb:{}", item.url),
                            img,
                            TextureOptions::LINEAR,
                        );
                        self.loaded.insert(item.url.clone(), handle);
                        self.order.push_back(item.url);
                    }
                }
                None => {
                    self.failed.insert(item.url);
                }
            }
        }
    }

    pub fn get_or_request(&mut self, url: &str, enabled: bool) -> Option<&TextureHandle> {
        if !enabled || url.is_empty() {
            return None;
        }
        if let Some(tex) = self.loaded.get(url) {
            return Some(tex);
        }
        // Strict guarantee: each URL is requested AT MOST ONCE per session
        if self.in_flight.contains(url)
            || self.failed.contains(url)
            || self.requested_once.contains(url)
        {
            return None;
        }
        self.requested_once.insert(url.to_string());
        self.in_flight.insert(url.to_string());
        let _ = self.req_tx.send(url.to_string());
        None
    }

    pub fn clear(&mut self) {
        self.loaded.clear();
        self.order.clear();
        self.failed.clear();
        self.requested_once.clear();
    }

    pub fn len(&self) -> usize {
        self.loaded.len()
    }
}

async fn fetch_and_decode_thumb(client: &reqwest::Client, url: &str) -> Option<ColorImage> {
    // Only allow direct YouTube / Google image hosts (strictly no third-party proxies)
    if !url.starts_with("https://i.ytimg.com/")
        && !url.starts_with("https://i9.ytimg.com/")
        && !url.starts_with("https://lh3.googleusercontent.com/")
        && !url.starts_with("https://yt3.ggpht.com/")
    {
        return None;
    }

    let bytes = client.get(url).send().await.ok()?.bytes().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let img = image::load_from_memory(&bytes).ok()?;
        let cropped = img.resize_to_fill(96, 96, image::imageops::FilterType::Triangle);
        let rgba = cropped.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
    })
    .await
    .ok()
    .flatten()
}

// ============================================================================
// Background Data Task Results
// ============================================================================

pub enum DataEvent {
    DependenciesChecked(DependencyStatus),
    SearchFinished(Result<Vec<Track>, String>),
    HomeFeedLoaded(Result<(String, Vec<Track>), String>),
    PlaylistImported {
        url: String,
        result: Result<(String, Vec<Track>), String>,
    },
    LikedMusicPageLoaded {
        append: bool,
        result: Result<Vec<Track>, String>,
    },
}

// ============================================================================
// Main Native egui Application
// ============================================================================

pub struct YtmApp {
    rt: tokio::runtime::Handle,
    player: PlayerHandle,
    hwnd: Option<isize>,
    window_visible: Arc<AtomicBool>,
    smtc_active: Arc<AtomicBool>,
    _tray: crate::media::SystemTrayManager,
    tray_action_rx: mpsc::UnboundedReceiver<TrayAction>,

    // Navigation & persistent state
    active_tab: NavTab,
    settings: AppSettings,
    favorites: Vec<Track>,
    playlists: Vec<SavedPlaylist>,
    selected_playlist_idx: Option<usize>,

    // Dependency status
    deps: DependencyStatus,
    checking_deps: bool,

    // Search & Personalized Home state
    search_input: String,
    focus_search_next: bool,
    search_results: Vec<Track>,
    showing_search_results: bool,
    is_searching: bool,
    search_error: Option<String>,

    home_tracks: Vec<Track>,
    home_seed_label: Option<String>,
    is_loading_home: bool,
    home_error: Option<String>,
    home_fetched_once: bool,

    // Playlist import state
    playlist_url_input: String,
    is_importing_playlist: bool,
    playlist_error: Option<String>,

    // Liked Music state (cached locally + paginated in chunks of 50)
    liked_tracks: Vec<Track>,
    liked_has_more: bool,
    is_loading_liked: bool,
    liked_error: Option<String>,

    // Initial seed track from last session (for Home personalization before queue loads)
    last_session_track: Option<Track>,

    // Async data channel
    data_tx: mpsc::UnboundedSender<DataEvent>,
    data_rx: mpsc::UnboundedReceiver<DataEvent>,

    // Thumbnails
    thumbs: ThumbnailCache,

    // Interactive seek bar drag state
    dragging_seek: bool,
    drag_seek_secs: f64,

    // Cookie vault import UI state
    delete_plaintext_after_encrypt: bool,
    vault_status_msg: Option<(bool, String)>,

    // Clean exit flag
    force_quit: bool,
}

impl YtmApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rt: tokio::runtime::Handle,
        player: PlayerHandle,
        hwnd: Option<isize>,
        window_visible: Arc<AtomicBool>,
        smtc_active: Arc<AtomicBool>,
        tray: crate::media::SystemTrayManager,
        tray_action_rx: mpsc::UnboundedReceiver<TrayAction>,
        settings: AppSettings,
        favorites: Vec<Track>,
        playlists: Vec<SavedPlaylist>,
        liked_cache: LikedCache,
        last_session: Option<PlaybackSession>,
        egui_ctx: egui::Context,
    ) -> Self {
        let (data_tx, data_rx) = mpsc::unbounded_channel();
        let thumbs = ThumbnailCache::new(&rt, egui_ctx.clone(), Arc::clone(&window_visible));
        let last_session_track = last_session.and_then(|s| {
            s.current_index
                .and_then(|i| s.queue_tracks.get(i).cloned())
        });

        let mut app = Self {
            rt,
            player,
            hwnd,
            window_visible,
            smtc_active,
            _tray: tray,
            tray_action_rx,
            active_tab: NavTab::Home,
            settings,
            favorites,
            playlists,
            selected_playlist_idx: None,
            deps: DependencyStatus::default(),
            checking_deps: false,
            search_input: String::new(),
            focus_search_next: false,
            search_results: Vec::new(),
            showing_search_results: false,
            is_searching: false,
            search_error: None,
            home_tracks: Vec::new(),
            home_seed_label: None,
            is_loading_home: false,
            home_error: None,
            home_fetched_once: false,
            playlist_url_input: String::new(),
            is_importing_playlist: false,
            playlist_error: None,
            liked_tracks: liked_cache.tracks,
            liked_has_more: liked_cache.has_more,
            is_loading_liked: false,
            liked_error: None,
            last_session_track,
            data_tx,
            data_rx,
            thumbs,
            dragging_seek: false,
            drag_seek_secs: 0.0,
            delete_plaintext_after_encrypt: true,
            vault_status_msg: None,
            force_quit: false,
        };

        app.trigger_dependency_check(egui_ctx);
        app
    }

    fn trigger_dependency_check(&mut self, ctx: egui::Context) {
        self.checking_deps = true;
        let tx = self.data_tx.clone();
        self.rt.spawn(async move {
            let status = ytdlp::check_dependencies().await;
            let _ = tx.send(DataEvent::DependenciesChecked(status));
            ctx.request_repaint();
        });
    }

    fn trigger_search(&mut self, query: String, ctx: egui::Context) {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let Some(yt_dlp) = self
            .deps
            .yt_dlp_path
            .clone()
            .or_else(|| ytdlp::find_binary("yt-dlp"))
        else {
            self.search_error =
                Some("yt-dlp is missing. Install yt-dlp and click Re-check above.".to_string());
            return;
        };

        self.search_input = trimmed.clone();
        self.showing_search_results = true;
        self.is_searching = true;
        self.search_error = None;

        let cookie_source = self.settings.cookie_source.clone();
        let tx = self.data_tx.clone();
        self.rt.spawn(async move {
            let res = ytdlp::search_tracks(&yt_dlp, &trimmed, &cookie_source).await;
            let _ = tx.send(DataEvent::SearchFinished(res));
            ctx.request_repaint();
        });
    }

    fn collect_home_seeds(&self) -> Vec<Track> {
        let mut seeds = Vec::new();
        if let Some(cur) = self.player.snapshot().queue.current_track().cloned() {
            seeds.push(cur);
        }
        if let Some(ref last) = self.last_session_track {
            if !seeds.iter().any(|t| t.id == last.id) {
                seeds.push(last.clone());
            }
        }
        for t in self.liked_tracks.iter().take(6) {
            if !seeds.iter().any(|s| s.id == t.id) {
                seeds.push(t.clone());
            }
        }
        for t in self.favorites.iter().take(4) {
            if !seeds.iter().any(|s| s.id == t.id) {
                seeds.push(t.clone());
            }
        }
        seeds
    }

    fn trigger_home_feed_load(&mut self, ctx: egui::Context) {
        let Some(yt_dlp) = self
            .deps
            .yt_dlp_path
            .clone()
            .or_else(|| ytdlp::find_binary("yt-dlp"))
        else {
            return;
        };

        let seeds = self.collect_home_seeds();
        if seeds.is_empty() && !self.settings.cookie_source.is_configured() {
            return;
        }

        self.is_loading_home = true;
        self.home_error = None;
        self.home_fetched_once = true;

        let cookie_source = self.settings.cookie_source.clone();
        let tx = self.data_tx.clone();
        self.rt.spawn(async move {
            let res = ytdlp::fetch_home_recommendations(&yt_dlp, &cookie_source, seeds).await;
            let _ = tx.send(DataEvent::HomeFeedLoaded(res));
            ctx.request_repaint();
        });
    }

    fn trigger_playlist_import(&mut self, url: String, ctx: egui::Context) {
        let trimmed = url.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let Some(yt_dlp) = self
            .deps
            .yt_dlp_path
            .clone()
            .or_else(|| ytdlp::find_binary("yt-dlp"))
        else {
            self.playlist_error =
                Some("yt-dlp is missing. Install yt-dlp and click Re-check above.".to_string());
            return;
        };

        self.is_importing_playlist = true;
        self.playlist_error = None;

        let cookie_source = self.settings.cookie_source.clone();
        let tx = self.data_tx.clone();
        self.rt.spawn(async move {
            let result = ytdlp::fetch_playlist(&yt_dlp, &trimmed, &cookie_source).await;
            let _ = tx.send(DataEvent::PlaylistImported {
                url: trimmed,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn trigger_liked_music_page(&mut self, append: bool, ctx: egui::Context) {
        if !self.settings.cookie_source.is_configured() {
            self.liked_error = Some(
                "Configure local browser cookies or a cookies.txt file in Settings to access your Liked Music."
                    .to_string(),
            );
            return;
        }
        let Some(yt_dlp) = self
            .deps
            .yt_dlp_path
            .clone()
            .or_else(|| ytdlp::find_binary("yt-dlp"))
        else {
            self.liked_error =
                Some("yt-dlp is missing. Install yt-dlp and click Re-check above.".to_string());
            return;
        };

        let start = if append {
            self.liked_tracks.len() + 1
        } else {
            1
        };
        let end = start + LIKED_PAGE_SIZE - 1;

        self.is_loading_liked = true;
        self.liked_error = None;

        let cookie_source = self.settings.cookie_source.clone();
        let tx = self.data_tx.clone();
        self.rt.spawn(async move {
            let res = ytdlp::fetch_playlist_range(
                &yt_dlp,
                LIKED_MUSIC_URL,
                &cookie_source,
                Some(start),
                Some(end),
            )
            .await
            .map(|(_, tracks)| tracks);
            let _ = tx.send(DataEvent::LikedMusicPageLoaded {
                append,
                result: res,
            });
            ctx.request_repaint();
        });
    }

    fn is_favorite(&self, id: &str) -> bool {
        self.favorites.iter().any(|t| t.id == id)
    }

    fn toggle_favorite(&mut self, track: &Track) {
        if let Some(pos) = self.favorites.iter().position(|t| t.id == track.id) {
            self.favorites.remove(pos);
        } else {
            self.favorites.insert(0, track.clone());
        }
        save_favorites(&self.favorites);
    }

    fn sync_config_to_player(&self) {
        self.player.send(PlayerCommand::UpdateConfig {
            cookie_source: self.settings.cookie_source.clone(),
            audio_cache_mb: self.settings.audio_cache_mb,
            autoplay_radio: self.settings.autoplay_radio,
            yt_dlp_path: self.deps.yt_dlp_path.clone(),
            mpv_path: self.deps.mpv_path.clone(),
        });
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        // Tray events
        while let Ok(action) = self.tray_action_rx.try_recv() {
            match action {
                TrayAction::ToggleVisibility => {}
                TrayAction::Quit => {
                    self.force_quit = true;
                    self.player.send(PlayerCommand::Shutdown);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // Data events
        while let Ok(ev) = self.data_rx.try_recv() {
            match ev {
                DataEvent::DependenciesChecked(status) => {
                    self.checking_deps = false;
                    self.deps = status;
                    self.sync_config_to_player();
                    // Auto-populate personalized Home feed once on startup if cookies or seeds exist
                    if !self.home_fetched_once
                        && self.deps.yt_dlp_path.is_some()
                        && (self.settings.cookie_source.is_configured()
                            || !self.collect_home_seeds().is_empty())
                    {
                        self.trigger_home_feed_load(ctx.clone());
                    }
                }
                DataEvent::SearchFinished(res) => {
                    self.is_searching = false;
                    match res {
                        Ok(tracks) => {
                            self.search_results = tracks;
                            self.search_error = None;
                        }
                        Err(e) => {
                            self.search_error = Some(e);
                        }
                    }
                }
                DataEvent::HomeFeedLoaded(res) => {
                    self.is_loading_home = false;
                    match res {
                        Ok((seed_label, tracks)) => {
                            self.home_seed_label = Some(seed_label);
                            self.home_tracks = tracks;
                            self.home_error = None;
                        }
                        Err(e) => {
                            self.home_error = Some(e);
                        }
                    }
                }
                DataEvent::PlaylistImported { url, result } => {
                    self.is_importing_playlist = false;
                    match result {
                        Ok((name, tracks)) => {
                            if tracks.is_empty() {
                                self.playlist_error =
                                    Some("No playable tracks were found in that playlist.".into());
                            } else {
                                if let Some(existing) =
                                    self.playlists.iter_mut().find(|p| p.url == url)
                                {
                                    existing.name = name;
                                    existing.tracks = tracks;
                                } else {
                                    self.playlists.insert(
                                        0,
                                        SavedPlaylist { name, url, tracks },
                                    );
                                    self.selected_playlist_idx = Some(0);
                                }
                                save_playlists(&self.playlists);
                                self.playlist_url_input.clear();
                                self.playlist_error = None;
                            }
                        }
                        Err(e) => {
                            self.playlist_error = Some(e);
                        }
                    }
                }
                DataEvent::LikedMusicPageLoaded { append, result } => {
                    self.is_loading_liked = false;
                    match result {
                        Ok(page) => {
                            let received = page.len();
                            if append {
                                let existing: HashSet<String> =
                                    self.liked_tracks.iter().map(|t| t.id.clone()).collect();
                                for t in page {
                                    if !existing.contains(&t.id) {
                                        self.liked_tracks.push(t);
                                    }
                                }
                            } else {
                                self.liked_tracks = page;
                            }
                            self.liked_has_more = received >= LIKED_PAGE_SIZE;
                            self.liked_error = None;
                            save_liked_cache(&LikedCache {
                                tracks: self.liked_tracks.clone(),
                                has_more: self.liked_has_more,
                            });
                        }
                        Err(e) => {
                            self.liked_error = Some(e);
                        }
                    }
                }
            }
        }

        // Thumbnail results
        self.thumbs.poll(ctx, self.settings.load_thumbnails);
    }
}

impl eframe::App for YtmApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);

        if ctx.input(|i| i.viewport().close_requested()) {
            if self.force_quit || !self.settings.minimize_to_tray {
                self.player.send(PlayerCommand::Shutdown);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                hide_window(self.hwnd, &self.window_visible, ctx);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Suspend all UI updates and timed repaints while hidden or minimized
        let minimized = ctx.input(|i| i.viewport().minimized) == Some(true);
        let visible = self.window_visible.load(Ordering::Relaxed) && !minimized;
        if !visible {
            return;
        }

        // Global in-app shortcuts when not typing in a text box
        if !ctx.egui_wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                self.player.send(PlayerCommand::TogglePause);
            }
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            self.active_tab = NavTab::Home;
            self.focus_search_next = true;
        }

        let snap = self.player.snapshot();

        // Coarse, gaming-friendly repaint policy:
        // Only tick at ~2.8 Hz (350ms) while visible AND actively playing/loading.
        // Zero timed repaints when paused, idle, minimized, or hidden to tray!
        if snap.is_playing
            || snap.is_loading
            || self.is_searching
            || self.is_loading_home
            || self.is_importing_playlist
            || self.is_loading_liked
        {
            ctx.request_repaint_after(Duration::from_millis(350));
        }

        // 1. Persistent Bottom Now Playing Bar
        egui::Panel::bottom("now_playing_bar")
            .exact_size(86.0)
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(BG_BAR)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                self.render_now_playing_bar(ui, &snap);
            });

        // 2. Left Sidebar Navigation
        egui::Panel::left("sidebar")
            .exact_size(216.0)
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(Margin::symmetric(12, 14)),
            )
            .show(ui, |ui| {
                self.render_sidebar(ui, &ctx, &snap);
            });

        // 3. Main Content Panel
        egui::CentralPanel::default()
            .frame(
                Frame::NONE
                    .fill(BG_MAIN)
                    .inner_margin(Margin::symmetric(22, 18)),
            )
            .show(ui, |ui| {
                if self.deps.missing_any() {
                    self.render_missing_deps_banner(ui, &ctx);
                    ui.add_space(10.0);
                }

                if let Some(ref err) = snap.error_message {
                    render_alert_banner(ui, err, ACCENT_SOFT, ACCENT);
                    ui.add_space(10.0);
                }

                match self.active_tab {
                    NavTab::Home => self.render_home_view(ui, &ctx, &snap),
                    NavTab::Playlists => self.render_playlists_view(ui, &ctx, &snap),
                    NavTab::LikedMusic => self.render_liked_view(ui, &ctx, &snap),
                    NavTab::Favorites => self.render_favorites_view(ui, &snap),
                    NavTab::Queue => self.render_queue_view(ui, &snap),
                    NavTab::Settings => self.render_settings_view(ui, &ctx, &snap),
                }
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.player.send(PlayerCommand::Shutdown);
    }
}

// ============================================================================
// Sidebar & Navigation Rendering
// ============================================================================

impl YtmApp {
    fn render_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &SharedPlayerState,
    ) {
        // App Brand Header
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            let painter = ui.painter();
            painter.circle_filled(rect.center(), 13.0, ACCENT);
            painter.circle_stroke(
                rect.center(),
                9.5,
                Stroke::new(1.3_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 220)),
            );
            paint_vector_icon(
                painter,
                Rect::from_center_size(rect.center(), Vec2::splat(11.0)),
                VectorIcon::Play,
                Color32::WHITE,
            );

            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(
                    RichText::new("YT Music")
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("NATIVE RUST")
                        .size(9.5)
                        .color(TEXT_MUTED)
                        .strong(),
                );
            });
        });

        ui.add_space(18.0);

        self.nav_button(ui, NavTab::Home, "Home / Search", None, None);
        self.nav_button(
            ui,
            NavTab::Playlists,
            "Playlists",
            if self.playlists.is_empty() {
                None
            } else {
                Some(self.playlists.len().to_string())
            },
            None,
        );

        let liked_dot = if self.settings.cookie_source.is_configured() {
            Some(SUCCESS)
        } else {
            None
        };
        let liked_badge = if self.liked_tracks.is_empty() {
            None
        } else {
            Some(self.liked_tracks.len().to_string())
        };
        if self.nav_button(ui, NavTab::LikedMusic, "Liked Music", liked_badge, liked_dot) {
            // Only fetch automatically if cache is empty; tab switches never re-fetch!
            if self.settings.cookie_source.is_configured()
                && self.liked_tracks.is_empty()
                && !self.is_loading_liked
            {
                self.trigger_liked_music_page(false, ctx.clone());
            }
        }

        self.nav_button(
            ui,
            NavTab::Favorites,
            "Local Favorites",
            if self.favorites.is_empty() {
                None
            } else {
                Some(self.favorites.len().to_string())
            },
            None,
        );

        self.nav_button(
            ui,
            NavTab::Queue,
            "Queue",
            if snap.queue.tracks.is_empty() {
                None
            } else {
                Some(snap.queue.tracks.len().to_string())
            },
            None,
        );

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);

        self.nav_button(ui, NavTab::Settings, "Settings", None, None);

        // Bottom Gaming Status & Hide-to-Tray Card
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            let tray_btn = egui::Button::new(
                RichText::new("Hide to Tray (Gaming)")
                    .size(12.5)
                    .color(TEXT_PRIMARY),
            )
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(ui.available_width(), 32.0));

            if ui
                .add(tray_btn)
                .on_hover_text("Hide window to system tray while keeping audio playing")
                .clicked()
            {
                hide_window(self.hwnd, &self.window_visible, ctx);
            }

            ui.add_space(6.0);

            Frame::NONE
                .fill(BG_CARD)
                .corner_radius(CornerRadius::same(8))
                .stroke(Stroke::new(1.0_f32, BORDER))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let dot_color = if snap.mpv_connected {
                            SUCCESS
                        } else {
                            TEXT_MUTED
                        };
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, dot_color);
                        ui.label(
                            RichText::new(if snap.mpv_connected {
                                "mpv IPC Connected"
                            } else {
                                "mpv IPC Standby"
                            })
                            .size(11.0)
                            .color(TEXT_SECONDARY),
                        );
                    });
                    if self.smtc_active.load(Ordering::Relaxed) {
                        ui.label(
                            RichText::new("Media Keys: Active (SMTC)")
                                .size(10.5)
                                .color(TEXT_MUTED),
                        );
                    }
                    if self.settings.autoplay_radio {
                        ui.label(
                            RichText::new("Radio Autoplay: On")
                                .size(10.5)
                                .color(TEXT_MUTED),
                        );
                    }
                });
        });
    }

    fn nav_button(
        &mut self,
        ui: &mut egui::Ui,
        tab: NavTab,
        label: &str,
        badge: Option<String>,
        status_dot: Option<Color32>,
    ) -> bool {
        let active = self.active_tab == tab;
        let fill = if active { BG_HOVER } else { Color32::TRANSPARENT };
        let text_color = if active { TEXT_PRIMARY } else { TEXT_SECONDARY };

        let desired = Vec2::new(ui.available_width(), 36.0);
        let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());

        let bg = if active {
            fill
        } else if resp.hovered() {
            BG_CARD
        } else {
            Color32::TRANSPARENT
        };

        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(8), bg);

        if active {
            let accent_bar = Rect::from_min_size(
                pos2(rect.left() + 2.0, rect.top() + 8.0),
                Vec2::new(3.0, rect.height() - 16.0),
            );
            painter.rect_filled(accent_bar, CornerRadius::same(2), ACCENT);
        }

        let mut text_x = rect.left() + 14.0;
        if let Some(dot) = status_dot {
            painter.circle_filled(pos2(text_x + 3.0, rect.center().y), 3.5, dot);
            text_x += 12.0;
        }

        painter.text(
            pos2(text_x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            text_color,
        );

        if let Some(badge_text) = badge {
            painter.text(
                pos2(rect.right() - 10.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                badge_text,
                FontId::proportional(11.5),
                TEXT_MUTED,
            );
        }

        if resp.clicked() {
            self.active_tab = tab;
            return true;
        }
        false
    }
}

// ============================================================================
// Missing Dependency Banner
// ============================================================================

impl YtmApp {
    fn render_missing_deps_banner(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        Frame::NONE
            .fill(Color32::from_rgb(0x2D, 0x20, 0x0C))
            .stroke(Stroke::new(1.0_f32, WARNING))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let mut missing = Vec::new();
                        if self.deps.yt_dlp_path.is_none() {
                            missing.push("yt-dlp");
                        }
                        if self.deps.mpv_path.is_none() {
                            missing.push("mpv");
                        }
                        ui.label(
                            RichText::new(format!(
                                "Missing required tool(s): {}",
                                missing.join(" and ")
                            ))
                            .strong()
                            .color(WARNING)
                            .size(13.5),
                        );
                        ui.label(
                            RichText::new(
                                "Install locally via PowerShell (direct official tools, zero proxies):  winget install yt-dlp.yt-dlp   |   winget install shinchiro.mpv",
                            )
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn = egui::Button::new(if self.checking_deps {
                            "Checking..."
                        } else {
                            "Re-check"
                        })
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, WARNING));
                        if ui.add_enabled(!self.checking_deps, btn).clicked() {
                            self.trigger_dependency_check(ctx.clone());
                        }
                    });
                });
            });
    }
}

// ============================================================================
// Main Views: Home/Search, Playlists, Liked, Favorites, Queue, Settings
// ============================================================================

impl YtmApp {
    fn render_home_view(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &SharedPlayerState,
    ) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if self.showing_search_results {
                    "Search Results"
                } else {
                    "Home"
                })
                .size(22.0)
                .strong(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.showing_search_results {
                    if ui.button("Back to Home").clicked() {
                        self.showing_search_results = false;
                        self.search_input.clear();
                    }
                }
                if self.is_searching {
                    ui.label(RichText::new("Searching...").color(WARNING));
                } else if self.is_loading_home {
                    ui.label(RichText::new("Loading your mix...").color(WARNING));
                }
            });
        });

        ui.add_space(10.0);

        // Search input row
        let mut submit_search = false;
        ui.horizontal(|ui| {
            let input_width = (ui.available_width() - 104.0).max(200.0);
            let te = egui::TextEdit::singleline(&mut self.search_input)
                .hint_text("Search songs, artists, albums, or mixes... (Ctrl+F)")
                .desired_width(input_width)
                .margin(Margin::symmetric(12, 9));
            let resp = ui.add(te);
            if self.focus_search_next {
                resp.request_focus();
                self.focus_search_next = false;
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit_search = true;
            }

            let search_btn = egui::Button::new(
                RichText::new("Search").strong().color(Color32::WHITE),
            )
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(92.0, 34.0));
            if ui.add_enabled(!self.is_searching, search_btn).clicked() {
                submit_search = true;
            }
        });

        if submit_search {
            let q = self.search_input.clone();
            self.trigger_search(q, ctx.clone());
        }

        ui.add_space(12.0);

        // Search Results Mode
        if self.showing_search_results {
            if let Some(ref err) = self.search_error {
                render_alert_banner(ui, err, ACCENT_SOFT, ACCENT);
                ui.add_space(10.0);
            }
            let results = self.search_results.clone();
            if results.is_empty() && !self.is_searching {
                ui.add_space(36.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No matching songs found.").color(TEXT_SECONDARY));
                });
                return;
            }
            self.render_virtualized_track_list(ui, "search_scroll", &results, snap, true);
            return;
        }

        // Personalized Home Feed Mode (cached for session; manual Refresh Mix)
        if self.settings.cookie_source.is_configured() || !self.home_tracks.is_empty() {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Picked for You — Personalized Mix")
                            .size(16.0)
                            .strong(),
                    );
                    if let Some(ref seed) = self.home_seed_label {
                        ui.label(
                            RichText::new(format!("Inspired by {}", seed))
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(!self.is_loading_home, egui::Button::new("Refresh Mix"))
                        .clicked()
                    {
                        self.trigger_home_feed_load(ctx.clone());
                    }
                    if !self.home_tracks.is_empty() {
                        if ui.button("Shuffle Play").clicked() {
                            let start = rand::random::<usize>() % self.home_tracks.len();
                            self.player.send(PlayerCommand::PlayTracks {
                                tracks: self.home_tracks.clone(),
                                start_index: start,
                                shuffle: true,
                            });
                        }
                        let play_btn = egui::Button::new(
                            RichText::new("Play Mix").color(Color32::WHITE).strong(),
                        )
                        .fill(ACCENT)
                        .stroke(Stroke::NONE);
                        if ui.add(play_btn).clicked() {
                            self.player.send(PlayerCommand::PlayTracks {
                                tracks: self.home_tracks.clone(),
                                start_index: 0,
                                shuffle: false,
                            });
                        }
                    }
                });
            });

            ui.add_space(10.0);

            if let Some(ref err) = self.home_error {
                render_alert_banner(ui, err, ACCENT_SOFT, ACCENT);
                ui.add_space(10.0);
            }

            if !self.home_tracks.is_empty() {
                let tracks = self.home_tracks.clone();
                self.render_virtualized_track_list(ui, "home_feed_scroll", &tracks, snap, true);
                return;
            }
        }

        // Fallback quick search chips when not signed in or before first feed loads
        let quick_queries = [
            "Lo-Fi Gaming Beats",
            "Synthwave Retrowave Mix",
            "Phonk Gaming Music",
            "Focus Electronic Instrumental",
            "Chillstep Study Gaming",
        ];
        ui.label(
            RichText::new("Quick Mixes")
                .size(14.5)
                .strong()
                .color(TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for chip in quick_queries {
                let chip_btn = egui::Button::new(
                    RichText::new(chip).size(12.0).color(TEXT_SECONDARY),
                )
                .fill(BG_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(CornerRadius::same(16));
                if ui.add(chip_btn).clicked() {
                    self.trigger_search(chip.to_string(), ctx.clone());
                }
            }
        });

        ui.add_space(28.0);
        ui.vertical_centered(|ui| {
            if self.is_loading_home {
                ui.label(
                    RichText::new("Building your personalized YouTube Music recommendations...")
                        .size(14.0)
                        .color(TEXT_SECONDARY),
                );
            } else {
                ui.label(
                    RichText::new("Lightweight Native Gaming Audio")
                        .size(17.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Configure local cookies in Settings for personalized YouTube Music mixes, or search any song above.",
                    )
                    .size(13.0)
                    .color(TEXT_SECONDARY),
                );
            }
        });
    }

    fn render_playlists_view(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &SharedPlayerState,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Playlists").size(22.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.is_importing_playlist {
                    ui.label(RichText::new("Importing playlist...").color(WARNING));
                }
            });
        });

        ui.add_space(10.0);

        let mut do_import = false;
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 134.0).max(200.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.playlist_url_input)
                    .hint_text("Paste a YouTube or YouTube Music playlist URL...")
                    .desired_width(w)
                    .margin(Margin::symmetric(12, 9)),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                do_import = true;
            }
            let btn = egui::Button::new(
                RichText::new("Import URL").strong().color(Color32::WHITE),
            )
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(122.0, 34.0));
            if ui
                .add_enabled(!self.is_importing_playlist, btn)
                .clicked()
            {
                do_import = true;
            }
        });

        if do_import {
            let url = self.playlist_url_input.clone();
            self.trigger_playlist_import(url, ctx.clone());
        }

        ui.add_space(10.0);

        if let Some(ref err) = self.playlist_error {
            render_alert_banner(ui, err, ACCENT_SOFT, ACCENT);
            ui.add_space(10.0);
        }

        if self.playlists.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("No Imported Playlists Yet")
                        .size(16.0)
                        .strong(),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Paste any public or private (with cookies) YouTube / YouTube Music playlist URL above.",
                    )
                    .color(TEXT_SECONDARY),
                );
            });
            return;
        }

        let mut remove_idx: Option<usize> = None;
        let mut refresh_url: Option<String> = None;

        ui.horizontal_wrapped(|ui| {
            for (idx, pl) in self.playlists.iter().enumerate() {
                let selected = self.selected_playlist_idx.unwrap_or(0) == idx;
                let btn = egui::Button::new(
                    RichText::new(format!("{} ({})", pl.name, pl.tracks.len()))
                        .color(if selected { Color32::WHITE } else { TEXT_SECONDARY }),
                )
                .fill(if selected { ACCENT } else { BG_CARD })
                .stroke(Stroke::new(1.0_f32, if selected { ACCENT } else { BORDER }))
                .corner_radius(CornerRadius::same(8));
                if ui.add(btn).clicked() {
                    self.selected_playlist_idx = Some(idx);
                }
            }
        });

        let active_idx = self
            .selected_playlist_idx
            .unwrap_or(0)
            .min(self.playlists.len() - 1);
        self.selected_playlist_idx = Some(active_idx);

        ui.add_space(10.0);

        let selected_pl = self.playlists[active_idx].clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new(&selected_pl.name).size(16.0).strong());
            ui.label(
                RichText::new(format!("• {} tracks", selected_pl.tracks.len()))
                    .color(TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Delete").clicked() {
                    remove_idx = Some(active_idx);
                }
                if ui
                    .add_enabled(!self.is_importing_playlist, egui::Button::new("Refresh"))
                    .clicked()
                {
                    refresh_url = Some(selected_pl.url.clone());
                }
                if ui.button("Shuffle Play").clicked() && !selected_pl.tracks.is_empty() {
                    let start = rand::random::<usize>() % selected_pl.tracks.len();
                    self.player.send(PlayerCommand::PlayTracks {
                        tracks: selected_pl.tracks.clone(),
                        start_index: start,
                        shuffle: true,
                    });
                }
                let play_all = egui::Button::new(
                    RichText::new("Play All").color(Color32::WHITE).strong(),
                )
                .fill(ACCENT)
                .stroke(Stroke::NONE);
                if ui.add(play_all).clicked() && !selected_pl.tracks.is_empty() {
                    self.player.send(PlayerCommand::PlayTracks {
                        tracks: selected_pl.tracks.clone(),
                        start_index: 0,
                        shuffle: false,
                    });
                }
            });
        });

        ui.add_space(8.0);

        self.render_virtualized_track_list(
            ui,
            "playlist_tracks_scroll",
            &selected_pl.tracks,
            snap,
            true,
        );

        if let Some(idx) = remove_idx {
            self.playlists.remove(idx);
            self.selected_playlist_idx = if self.playlists.is_empty() {
                None
            } else {
                Some(0)
            };
            save_playlists(&self.playlists);
        }
        if let Some(url) = refresh_url {
            self.trigger_playlist_import(url, ctx.clone());
        }
    }

    fn render_liked_view(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &SharedPlayerState,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Liked Music").size(22.0).strong());
            ui.label(
                RichText::new(format!("{} loaded (cached locally)", self.liked_tracks.len()))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.settings.cookie_source.is_configured() {
                    if ui
                        .add_enabled(!self.is_loading_liked, egui::Button::new("Refresh"))
                        .clicked()
                    {
                        self.trigger_liked_music_page(false, ctx.clone());
                    }
                    if self.liked_has_more {
                        if ui
                            .add_enabled(
                                !self.is_loading_liked,
                                egui::Button::new(format!("Load More (+{})", LIKED_PAGE_SIZE)),
                            )
                            .clicked()
                        {
                            self.trigger_liked_music_page(true, ctx.clone());
                        }
                    }
                    if !self.liked_tracks.is_empty() {
                        if ui.button("Shuffle Play").clicked() {
                            let start = rand::random::<usize>() % self.liked_tracks.len();
                            self.player.send(PlayerCommand::PlayTracks {
                                tracks: self.liked_tracks.clone(),
                                start_index: start,
                                shuffle: true,
                            });
                        }
                        let play_btn = egui::Button::new(
                            RichText::new("Play All").color(Color32::WHITE).strong(),
                        )
                        .fill(ACCENT)
                        .stroke(Stroke::NONE);
                        if ui.add(play_btn).clicked() {
                            self.player.send(PlayerCommand::PlayTracks {
                                tracks: self.liked_tracks.clone(),
                                start_index: 0,
                                shuffle: false,
                            });
                        }
                    }
                }
                if self.is_loading_liked {
                    ui.label(RichText::new("Loading page...").color(WARNING));
                }
            });
        });

        ui.add_space(12.0);

        if !self.settings.cookie_source.is_configured() {
            Frame::NONE
                .fill(BG_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(20))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Local Cookie Authentication Required")
                            .size(16.0)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "To load your personal YouTube Music Liked Songs (playlist LM) and unlock 256kbps Premium audio, select a local browser cookie source or a local cookies.txt file in Settings.\nYour Google password is never asked for or stored.",
                        )
                        .color(TEXT_SECONDARY),
                    );
                    ui.add_space(12.0);
                    let open_btn = egui::Button::new(
                        RichText::new("Configure in Settings")
                            .color(Color32::WHITE)
                            .strong(),
                    )
                    .fill(ACCENT)
                    .stroke(Stroke::NONE);
                    if ui.add(open_btn).clicked() {
                        self.active_tab = NavTab::Settings;
                    }
                });
            return;
        }

        if let Some(ref err) = self.liked_error {
            render_alert_banner(ui, err, ACCENT_SOFT, ACCENT);
            ui.add_space(10.0);
        }

        if self.liked_tracks.is_empty() && !self.is_loading_liked {
            ui.add_space(32.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Click Refresh to load your YouTube Music Liked Songs.")
                        .color(TEXT_SECONDARY),
                );
            });
            return;
        }

        let tracks = self.liked_tracks.clone();
        self.render_virtualized_track_list(ui, "liked_scroll", &tracks, snap, true);
    }

    fn render_favorites_view(&mut self, ui: &mut egui::Ui, snap: &SharedPlayerState) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Local Favorites").size(22.0).strong());
            ui.label(
                RichText::new(format!("favorites.json • {} songs", self.favorites.len()))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.favorites.is_empty() {
                    if ui.button("Shuffle Play").clicked() {
                        let start = rand::random::<usize>() % self.favorites.len();
                        self.player.send(PlayerCommand::PlayTracks {
                            tracks: self.favorites.clone(),
                            start_index: start,
                            shuffle: true,
                        });
                    }
                    let play_btn = egui::Button::new(
                        RichText::new("Play All").color(Color32::WHITE).strong(),
                    )
                    .fill(ACCENT)
                    .stroke(Stroke::NONE);
                    if ui.add(play_btn).clicked() {
                        self.player.send(PlayerCommand::PlayTracks {
                            tracks: self.favorites.clone(),
                            start_index: 0,
                            shuffle: false,
                        });
                    }
                }
            });
        });

        ui.add_space(12.0);

        if self.favorites.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No Local Favorites Yet").size(16.0).strong());
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Click the heart button on any song to save it locally in favorites.json.")
                        .color(TEXT_SECONDARY),
                );
            });
            return;
        }

        let favs = self.favorites.clone();
        self.render_virtualized_track_list(ui, "favorites_scroll", &favs, snap, true);
    }

    fn render_queue_view(&mut self, ui: &mut egui::Ui, snap: &SharedPlayerState) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Playback Queue").size(22.0).strong());
            ui.label(
                RichText::new(format!("{} tracks", snap.queue.tracks.len()))
                    .size(12.5)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !snap.queue.tracks.is_empty() {
                    if ui.button("Clear Queue").clicked() {
                        self.player.send(PlayerCommand::ClearQueue);
                    }
                }
                if snap.pre_resolved_track_id.is_some() {
                    Frame::NONE
                        .fill(Color32::from_rgb(0x12, 0x2A, 0x1B))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                                paint_vector_icon(ui.painter(), r, VectorIcon::Bolt, SUCCESS);
                                ui.label(
                                    RichText::new("Next track pre-resolved")
                                        .size(11.5)
                                        .color(SUCCESS),
                                );
                            });
                        });
                } else if snap.pre_resolving_track_id.is_some() {
                    ui.label(
                        RichText::new("Pre-resolving next track...")
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                }
            });
        });

        ui.add_space(12.0);

        if snap.queue.tracks.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Queue is Empty").size(16.0).strong());
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Search for music or play a playlist to build your queue.")
                        .color(TEXT_SECONDARY),
                );
            });
            return;
        }

        let total = snap.queue.tracks.len();
        egui::ScrollArea::vertical()
            .id_salt("queue_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, QUEUE_ROW_HEIGHT, total, |ui, row_range| {
                for idx in row_range {
                    let track = &snap.queue.tracks[idx];
                    let is_current = snap.queue.current_index == Some(idx);
                    let is_next_ready = snap.queue.planned_next_index == Some(idx)
                        && snap.pre_resolved_track_id.as_deref() == Some(track.id.as_str());

                    Frame::NONE
                        .fill(if is_current { ACCENT_SOFT } else { BG_CARD })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if is_current { ACCENT } else { BORDER },
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.set_height(QUEUE_ROW_HEIGHT - 18.0);
                            ui.horizontal(|ui| {
                                if is_current {
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                    paint_vector_icon(
                                        ui.painter(),
                                        Rect::from_center_size(r.center(), Vec2::splat(11.0)),
                                        VectorIcon::Play,
                                        ACCENT,
                                    );
                                } else {
                                    ui.label(
                                        RichText::new(format!("{:2}", idx + 1))
                                            .monospace()
                                            .color(TEXT_MUTED),
                                    );
                                }

                                self.render_thumbnail_box(ui, track, 38.0);

                                let text_w = (ui.available_width() - 195.0).max(100.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(text_w, 38.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&track.title)
                                                        .strong()
                                                        .color(if is_current {
                                                            ACCENT
                                                        } else {
                                                            TEXT_PRIMARY
                                                        }),
                                                )
                                                .truncate(),
                                            );
                                            if is_next_ready {
                                                ui.label(
                                                    RichText::new("Ready")
                                                        .size(10.5)
                                                        .color(SUCCESS),
                                                );
                                            }
                                        });
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&track.artist)
                                                    .size(12.0)
                                                    .color(TEXT_SECONDARY),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if vector_icon_button(
                                        ui,
                                        VectorIcon::Close,
                                        Vec2::splat(26.0),
                                        11.0,
                                        TEXT_SECONDARY,
                                        BG_HOVER,
                                        Color32::from_rgb(0x36, 0x36, 0x36),
                                        6,
                                        "Remove from queue",
                                    )
                                    .clicked()
                                    {
                                        self.player.send(PlayerCommand::RemoveQueueIndex(idx));
                                    }
                                    if idx + 1 < total
                                        && vector_icon_button(
                                            ui,
                                            VectorIcon::ArrowDown,
                                            Vec2::splat(26.0),
                                            11.0,
                                            TEXT_SECONDARY,
                                            BG_HOVER,
                                            Color32::from_rgb(0x36, 0x36, 0x36),
                                            6,
                                            "Move down",
                                        )
                                        .clicked()
                                    {
                                        self.player.send(PlayerCommand::MoveQueueItem {
                                            from: idx,
                                            to: idx + 1,
                                        });
                                    }
                                    if idx > 0
                                        && vector_icon_button(
                                            ui,
                                            VectorIcon::ArrowUp,
                                            Vec2::splat(26.0),
                                            11.0,
                                            TEXT_SECONDARY,
                                            BG_HOVER,
                                            Color32::from_rgb(0x36, 0x36, 0x36),
                                            6,
                                            "Move up",
                                        )
                                        .clicked()
                                    {
                                        self.player.send(PlayerCommand::MoveQueueItem {
                                            from: idx,
                                            to: idx - 1,
                                        });
                                    }
                                    if !is_current
                                        && vector_icon_button(
                                            ui,
                                            VectorIcon::Play,
                                            Vec2::splat(26.0),
                                            11.0,
                                            Color32::WHITE,
                                            ACCENT,
                                            Color32::from_rgb(0xFF, 0x33, 0x5C),
                                            13,
                                            "Play now",
                                        )
                                        .clicked()
                                    {
                                        self.player.send(PlayerCommand::PlayQueueIndex(idx));
                                    }
                                    if let Some(d) = track.duration_secs {
                                        ui.label(
                                            RichText::new(format_duration(d))
                                                .size(12.0)
                                                .color(TEXT_MUTED),
                                        );
                                    }
                                });
                            });
                        });
                }
            });
    }

    fn render_settings_view(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &SharedPlayerState,
    ) {
        ui.label(RichText::new("Settings").size(22.0).strong());
        ui.add_space(12.0);

        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut settings_changed = false;

                // 1. Local Authentication Card
                settings_card(ui, "Authentication (Local Cookies Only)", |ui| {
                    ui.label(
                        RichText::new(
                            "Optional: Provide local browser cookies or a cookies.txt file to unlock Personalized Home, Liked Music (LM), and YouTube Music Premium 256kbps audio. Passwords are NEVER requested or stored, and cookies NEVER leave your PC.",
                        )
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                    );
                    ui.add_space(10.0);

                    let is_none = matches!(self.settings.cookie_source, CookieSource::None);
                    let is_vault =
                        matches!(self.settings.cookie_source, CookieSource::EncryptedVault);
                    let is_ff = matches!(
                        self.settings.cookie_source,
                        CookieSource::Browser(BrowserKind::Firefox)
                    );
                    let is_chrome = matches!(
                        self.settings.cookie_source,
                        CookieSource::Browser(BrowserKind::Chrome)
                    );
                    let is_edge = matches!(
                        self.settings.cookie_source,
                        CookieSource::Browser(BrowserKind::Edge)
                    );
                    let is_file = matches!(self.settings.cookie_source, CookieSource::File(_));

                    ui.horizontal_wrapped(|ui| {
                        if ui.selectable_label(is_none, "None (Public)").clicked() {
                            self.settings.cookie_source = CookieSource::None;
                            settings_changed = true;
                        }
                        if ui
                            .selectable_label(is_vault, "Encrypted Vault (Windows DPAPI)")
                            .clicked()
                        {
                            self.settings.cookie_source = CookieSource::EncryptedVault;
                            settings_changed = true;
                        }
                        if ui
                            .selectable_label(is_ff, "Firefox (--cookies-from-browser)")
                            .clicked()
                        {
                            self.settings.cookie_source =
                                CookieSource::Browser(BrowserKind::Firefox);
                            settings_changed = true;
                        }
                        if ui.selectable_label(is_chrome, "Chrome").clicked() {
                            self.settings.cookie_source =
                                CookieSource::Browser(BrowserKind::Chrome);
                            settings_changed = true;
                        }
                        if ui.selectable_label(is_edge, "Edge").clicked() {
                            self.settings.cookie_source = CookieSource::Browser(BrowserKind::Edge);
                            settings_changed = true;
                        }
                        if ui
                            .selectable_label(is_file, "Plaintext cookies.txt")
                            .clicked()
                        {
                            if !is_file {
                                self.settings.cookie_source =
                                    CookieSource::File(Default::default());
                                settings_changed = true;
                            }
                        }
                    });

                    // One-click migration if user currently has a plaintext cookies.txt selected
                    if let CookieSource::File(ref path) = self.settings.cookie_source.clone() {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let display = if path.as_os_str().is_empty() {
                                "No file selected".to_string()
                            } else {
                                path.display().to_string()
                            };
                            ui.label(RichText::new(display).size(12.0).color(TEXT_SECONDARY));
                            if ui.button("Browse cookies.txt...").clicked() {
                                if let Some(picked) = rfd::FileDialog::new()
                                    .add_filter("Netscape Cookies", &["txt"])
                                    .set_title("Select local cookies.txt")
                                    .pick_file()
                                {
                                    self.settings.cookie_source = CookieSource::File(picked);
                                    settings_changed = true;
                                }
                            }
                        });
                        if !path.as_os_str().is_empty() && path.is_file() {
                            ui.add_space(6.0);
                            ui.checkbox(
                                &mut self.delete_plaintext_after_encrypt,
                                "Securely overwrite & delete original plaintext cookies.txt after encrypting",
                            );
                            let enc_btn = egui::Button::new(
                                RichText::new("Encrypt & Protect Current cookies.txt Now (Windows DPAPI)")
                                    .color(Color32::WHITE)
                                    .strong(),
                            )
                            .fill(ACCENT)
                            .stroke(Stroke::NONE);
                            if ui.add(enc_btn).clicked() {
                                match import_and_encrypt_cookie_file(
                                    path,
                                    self.delete_plaintext_after_encrypt,
                                ) {
                                    Ok(()) => {
                                        self.settings.cookie_source = CookieSource::EncryptedVault;
                                        settings_changed = true;
                                        self.vault_status_msg = Some((
                                            true,
                                            if self.delete_plaintext_after_encrypt {
                                                "Cookies encrypted with Windows DPAPI and original plaintext file securely wiped."
                                                    .to_string()
                                            } else {
                                                "Cookies encrypted with Windows DPAPI into cookies.enc."
                                                    .to_string()
                                            },
                                        ));
                                    }
                                    Err(e) => {
                                        self.vault_status_msg = Some((false, e));
                                    }
                                }
                            }
                        }
                    }

                    // Encrypted Vault management panel
                    if is_vault {
                        ui.add_space(8.0);
                        let vault_exists = has_encrypted_cookie_vault();
                        ui.label(
                            RichText::new(
                                "Cookies are encrypted with Windows DPAPI (bound to your Windows user account — no encryption key is stored on disk) and only decrypted ephemerally in memory/hidden temp file during yt-dlp calls, then zero-wiped immediately.",
                            )
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                        );
                        ui.add_space(6.0);
                        ui.checkbox(
                            &mut self.delete_plaintext_after_encrypt,
                            "Securely overwrite & delete original plaintext cookies.txt after importing",
                        );
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let imp_btn = egui::Button::new(
                                RichText::new("Import & Encrypt cookies.txt...")
                                    .color(Color32::WHITE)
                                    .strong(),
                            )
                            .fill(ACCENT)
                            .stroke(Stroke::NONE);
                            if ui.add(imp_btn).clicked() {
                                if let Some(picked) = rfd::FileDialog::new()
                                    .add_filter("Netscape Cookies", &["txt"])
                                    .set_title("Select cookies.txt to encrypt into Windows DPAPI vault")
                                    .pick_file()
                                {
                                    match import_and_encrypt_cookie_file(
                                        &picked,
                                        self.delete_plaintext_after_encrypt,
                                    ) {
                                        Ok(()) => {
                                            settings_changed = true;
                                            self.vault_status_msg = Some((
                                                true,
                                                if self.delete_plaintext_after_encrypt {
                                                    "Encrypted into cookies.enc and securely wiped original cookies.txt."
                                                        .to_string()
                                                } else {
                                                    "Encrypted into cookies.enc (Windows DPAPI)."
                                                        .to_string()
                                                },
                                            ));
                                        }
                                        Err(e) => {
                                            self.vault_status_msg = Some((false, e));
                                        }
                                    }
                                }
                            }

                            if vault_exists && ui.button("Delete Encrypted Vault").clicked() {
                                delete_encrypted_cookie_vault();
                                settings_changed = true;
                                self.vault_status_msg = Some((
                                    true,
                                    "Encrypted cookie vault securely deleted.".to_string(),
                                ));
                            }
                        });
                        ui.label(
                            RichText::new(format!(
                                "Vault file: {} ({})",
                                encrypted_cookies_path().display(),
                                if vault_exists {
                                    "Encrypted & Ready"
                                } else {
                                    "Not imported yet"
                                }
                            ))
                            .size(11.0)
                            .color(if vault_exists { SUCCESS } else { TEXT_MUTED }),
                        );
                    }

                    if let Some((ok, ref msg)) = self.vault_status_msg {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(msg)
                                .size(11.5)
                                .color(if ok { SUCCESS } else { ACCENT }),
                        );
                    }

                    if is_chrome || is_edge {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Note: On Windows, Chrome/Edge App-Bound Encryption may block yt-dlp from reading cookies directly. If that happens, use Firefox or export a Netscape-format cookies.txt file.",
                            )
                            .size(11.5)
                            .color(WARNING),
                        );
                    }

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Active source: {}",
                            self.settings.cookie_source.summary()
                        ))
                        .size(11.5)
                        .color(TEXT_MUTED),
                    );
                });

                ui.add_space(12.0);

                // 2. Playback, Startup & Gaming Optimization Card
                settings_card(ui, "Playback, Startup & Gaming Optimization", |ui| {
                    if ui
                        .checkbox(
                            &mut self.settings.resume_autoplay_on_startup,
                            "Resume last played track automatically on startup (disable to restore paused at last timestamp)",
                        )
                        .changed()
                    {
                        settings_changed = true;
                    }

                    if ui
                        .checkbox(
                            &mut self.settings.autoplay_radio,
                            "Autoplay similar songs (YouTube Music Radio) when queue ends",
                        )
                        .changed()
                    {
                        settings_changed = true;
                    }

                    ui.add_space(6.0);

                    if ui
                        .checkbox(
                            &mut self.settings.load_thumbnails,
                            "Load visible album art thumbnails asynchronously (disable to save RAM)",
                        )
                        .changed()
                    {
                        if !self.settings.load_thumbnails {
                            self.thumbs.clear();
                        }
                        settings_changed = true;
                    }

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Cached thumbnails in memory: {} / {}",
                                self.thumbs.len(),
                                MAX_CACHED_THUMBNAILS
                            ))
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                        );
                        if ui.button("Clear Thumbnail Cache").clicked() {
                            self.thumbs.clear();
                        }
                    });

                    ui.add_space(6.0);

                    if ui
                        .checkbox(
                            &mut self.settings.minimize_to_tray,
                            "Minimize to Windows System Tray on window close (keeps music playing in games)",
                        )
                        .changed()
                    {
                        settings_changed = true;
                    }

                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        ui.label("mpv Audio Stream Cache (MiB):");
                        if ui
                            .add(egui::Slider::new(&mut self.settings.audio_cache_mb, 8..=64))
                            .changed()
                        {
                            settings_changed = true;
                        }
                    });
                });

                ui.add_space(12.0);

                // 3. Engine & Diagnostics Card
                settings_card(ui, "Native Engine & Diagnostics", |ui| {
                    status_row(
                        ui,
                        "yt-dlp",
                        self.deps.yt_dlp_path.is_some(),
                        self.deps
                            .yt_dlp_version
                            .as_deref()
                            .unwrap_or("Not found in PATH"),
                    );
                    status_row(
                        ui,
                        "mpv",
                        self.deps.mpv_path.is_some(),
                        &match (&self.deps.mpv_version, &self.deps.mpv_path) {
                            (Some(v), Some(p)) => format!("{} ({})", v, p.display()),
                            (None, Some(p)) => p.display().to_string(),
                            _ => "Not found in PATH".to_string(),
                        },
                    );
                    status_row(
                        ui,
                        "mpv IPC Pipe",
                        snap.mpv_connected,
                        &format!(
                            "{} ({})",
                            MPV_PIPE_NAME,
                            if snap.mpv_connected {
                                "Connected"
                            } else {
                                "Idle / Starts on play"
                            }
                        ),
                    );
                    status_row(
                        ui,
                        "Windows SMTC",
                        self.smtc_active.load(Ordering::Relaxed),
                        if self.smtc_active.load(Ordering::Relaxed) {
                            "Active (Laptop Play/Pause/Next/Prev media keys enabled)"
                        } else {
                            "Unavailable"
                        },
                    );
                    status_row(
                        ui,
                        "Session File",
                        true,
                        &session_path().display().to_string(),
                    );
                    status_row(
                        ui,
                        "Debug Log",
                        true,
                        &app_log_path().display().to_string(),
                    );
                    if let Some(ref quality) = snap.active_quality_hint {
                        status_row(ui, "Active Stream", true, quality);
                    }

                    ui.add_space(8.0);
                    if ui
                        .add_enabled(
                            !self.checking_deps,
                            egui::Button::new("Re-check yt-dlp & mpv"),
                        )
                        .clicked()
                    {
                        self.trigger_dependency_check(ctx.clone());
                    }
                });

                if settings_changed {
                    save_settings(&self.settings);
                    self.sync_config_to_player();
                }
            });
    }
}

// ============================================================================
// Virtualized Track List & Bottom Now Playing Bar (100% Vector Icons)
// ============================================================================

impl YtmApp {
    fn render_virtualized_track_list(
        &mut self,
        ui: &mut egui::Ui,
        scroll_id: &str,
        tracks: &[Track],
        snap: &SharedPlayerState,
        queue_entire_list_on_play: bool,
    ) {
        let playing_id = snap.queue.current_track().map(|t| t.id.as_str());

        egui::ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false])
            .show_rows(ui, TRACK_ROW_HEIGHT, tracks.len(), |ui, row_range| {
                for idx in row_range {
                    let track = &tracks[idx];
                    let is_current = playing_id == Some(track.id.as_str());
                    let is_fav = self.is_favorite(&track.id);

                    Frame::NONE
                        .fill(if is_current { ACCENT_SOFT } else { BG_CARD })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if is_current { ACCENT } else { BORDER },
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.set_height(TRACK_ROW_HEIGHT - 18.0);
                            ui.horizontal(|ui| {
                                self.render_thumbnail_box(ui, track, 44.0);
                                ui.add_space(4.0);

                                // Title & Artist
                                let text_max_w = (ui.available_width() - 210.0).max(120.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(text_max_w, 44.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.add_space(2.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&track.title)
                                                    .size(13.5)
                                                    .strong()
                                                    .color(if is_current {
                                                        ACCENT
                                                    } else {
                                                        TEXT_PRIMARY
                                                    }),
                                            )
                                            .truncate(),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&track.artist)
                                                    .size(12.0)
                                                    .color(TEXT_SECONDARY),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );

                                // Right-aligned actions & duration
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if vector_icon_button(
                                        ui,
                                        if is_fav {
                                            VectorIcon::HeartFilled
                                        } else {
                                            VectorIcon::HeartOutline
                                        },
                                        Vec2::splat(28.0),
                                        15.0,
                                        if is_fav { ACCENT } else { TEXT_MUTED },
                                        Color32::TRANSPARENT,
                                        BG_HOVER,
                                        14,
                                        if is_fav {
                                            "Remove from Local Favorites"
                                        } else {
                                            "Save to Local Favorites"
                                        },
                                    )
                                    .clicked()
                                    {
                                        self.toggle_favorite(track);
                                    }

                                    let q_btn = egui::Button::new(
                                        RichText::new("+ Queue").size(12.0).color(TEXT_SECONDARY),
                                    )
                                    .fill(BG_HOVER)
                                    .stroke(Stroke::new(1.0_f32, BORDER))
                                    .corner_radius(CornerRadius::same(6));
                                    if ui.add(q_btn).clicked() {
                                        self.player.send(PlayerCommand::Enqueue(track.clone()));
                                    }

                                    if vector_icon_button(
                                        ui,
                                        if is_current && snap.is_playing {
                                            VectorIcon::Pause
                                        } else {
                                            VectorIcon::Play
                                        },
                                        Vec2::new(32.0, 28.0),
                                        12.0,
                                        Color32::WHITE,
                                        ACCENT,
                                        Color32::from_rgb(0xFF, 0x33, 0x5C),
                                        14,
                                        if is_current && snap.is_playing {
                                            "Pause"
                                        } else {
                                            "Play"
                                        },
                                    )
                                    .clicked()
                                    {
                                        if is_current {
                                            self.player.send(PlayerCommand::TogglePause);
                                        } else if queue_entire_list_on_play {
                                            self.player.send(PlayerCommand::PlayTracks {
                                                tracks: tracks.to_vec(),
                                                start_index: idx,
                                                shuffle: snap.queue.shuffle,
                                            });
                                        } else {
                                            self.player
                                                .send(PlayerCommand::PlayTrackNow(track.clone()));
                                        }
                                    }

                                    if let Some(d) = track.duration_secs {
                                        ui.label(
                                            RichText::new(format_duration(d))
                                                .size(12.0)
                                                .color(TEXT_MUTED),
                                        );
                                    }
                                });
                            });
                        });
                }
            });
    }

    fn render_thumbnail_box(&mut self, ui: &mut egui::Ui, track: &Track, size: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        let thumb_url = track.best_thumbnail_url();
        let texture = thumb_url
            .as_deref()
            .and_then(|u| self.thumbs.get_or_request(u, self.settings.load_thumbnails));

        if let Some(tex) = texture {
            ui.painter().image(
                tex.id(),
                rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), BG_HOVER);
            paint_vector_icon(
                ui.painter(),
                Rect::from_center_size(rect.center(), Vec2::splat(size * 0.48)),
                VectorIcon::MusicNote,
                TEXT_MUTED,
            );
        }
    }

    fn render_now_playing_bar(&mut self, ui: &mut egui::Ui, snap: &SharedPlayerState) {
        let total_w = ui.available_width();
        let left_w = (total_w * 0.28).clamp(200.0, 300.0);
        let right_w = (total_w * 0.22).clamp(185.0, 240.0);
        let center_w = (total_w - left_w - right_w - 24.0).max(240.0);

        ui.horizontal_centered(|ui| {
            // LEFT: Track info + album art + favorite heart
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, 64.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    if let Some(track) = snap.queue.current_track() {
                        self.render_thumbnail_box(ui, track, 52.0);
                        ui.add_space(4.0);
                        let meta_w = (left_w - 94.0).max(80.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(meta_w, 52.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&track.title)
                                            .size(13.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    )
                                    .truncate(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&track.artist)
                                            .size(11.5)
                                            .color(TEXT_SECONDARY),
                                    )
                                    .truncate(),
                                );
                                if let Some(ref err) = snap.error_message {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("Error: {}", err))
                                                .size(10.5)
                                                .color(ACCENT),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(err);
                                } else if let Some(ref st) = snap.status_message {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(st).size(10.5).color(WARNING),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(st);
                                } else if let Some(ref q) = snap.active_quality_hint {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(q).size(10.0).color(TEXT_MUTED),
                                        )
                                        .truncate(),
                                    );
                                }
                            },
                        );

                        let is_fav = self.is_favorite(&track.id);
                        if vector_icon_button(
                            ui,
                            if is_fav {
                                VectorIcon::HeartFilled
                            } else {
                                VectorIcon::HeartOutline
                            },
                            Vec2::splat(28.0),
                            15.0,
                            if is_fav { ACCENT } else { TEXT_MUTED },
                            Color32::TRANSPARENT,
                            BG_HOVER,
                            14,
                            if is_fav {
                                "Remove from Local Favorites"
                            } else {
                                "Save to Local Favorites"
                            },
                        )
                        .clicked()
                        {
                            self.toggle_favorite(track);
                        }
                    } else if let Some(ref err) = snap.error_message {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Error: {}", err))
                                    .size(11.5)
                                    .color(ACCENT),
                            )
                            .truncate(),
                        )
                        .on_hover_text(err);
                    } else if let Some(ref st) = snap.status_message {
                        ui.add(
                            egui::Label::new(RichText::new(st).size(12.0).color(WARNING))
                                .truncate(),
                        );
                    } else {
                        ui.label(
                            RichText::new("Nothing Playing")
                                .size(13.5)
                                .color(TEXT_MUTED),
                        );
                    }
                },
            );

            ui.add_space(8.0);

            // CENTER: Crisp Vector Transport Controls + Interactive Seek Slider
            ui.allocate_ui_with_layout(
                Vec2::new(center_w, 66.0),
                Layout::top_down(Align::Center),
                |ui| {
                    ui.horizontal(|ui| {
                        // 5 buttons total width ~196px (32 + 32 + 36 + 32 + 32 + 4*8 spacing)
                        let pad = ((center_w - 196.0) * 0.5).max(0.0);
                        ui.add_space(pad);

                        // Shuffle
                        if vector_icon_button(
                            ui,
                            VectorIcon::Shuffle,
                            Vec2::splat(32.0),
                            16.0,
                            if snap.queue.shuffle {
                                ACCENT
                            } else {
                                TEXT_SECONDARY
                            },
                            Color32::TRANSPARENT,
                            BG_HOVER,
                            16,
                            if snap.queue.shuffle {
                                "Shuffle: On"
                            } else {
                                "Shuffle: Off"
                            },
                        )
                        .clicked()
                        {
                            self.player.send(PlayerCommand::ToggleShuffle);
                        }

                        // Previous
                        if vector_icon_button(
                            ui,
                            VectorIcon::Previous,
                            Vec2::splat(32.0),
                            16.0,
                            TEXT_PRIMARY,
                            Color32::TRANSPARENT,
                            BG_HOVER,
                            16,
                            "Previous",
                        )
                        .clicked()
                        {
                            self.player.send(PlayerCommand::Previous);
                        }

                        // Play / Pause / Loading circle button
                        let pp_icon = if snap.is_loading {
                            VectorIcon::LoadingDots
                        } else if snap.is_playing {
                            VectorIcon::Pause
                        } else {
                            VectorIcon::Play
                        };
                        if vector_icon_button(
                            ui,
                            pp_icon,
                            Vec2::splat(36.0),
                            15.0,
                            Color32::WHITE,
                            if snap.is_loading { BG_HOVER } else { ACCENT },
                            if snap.is_loading {
                                Color32::from_rgb(0x36, 0x36, 0x36)
                            } else {
                                Color32::from_rgb(0xFF, 0x33, 0x5C)
                            },
                            18,
                            if snap.is_loading {
                                "Cancel loading"
                            } else {
                                "Play / Pause (Space)"
                            },
                        )
                        .clicked()
                        {
                            self.player.send(PlayerCommand::TogglePause);
                        }

                        // Next
                        if vector_icon_button(
                            ui,
                            VectorIcon::Next,
                            Vec2::splat(32.0),
                            16.0,
                            TEXT_PRIMARY,
                            Color32::TRANSPARENT,
                            BG_HOVER,
                            16,
                            "Next",
                        )
                        .clicked()
                        {
                            self.player.send(PlayerCommand::Next);
                        }

                        // Loop mode
                        let loop_icon = if snap.queue.loop_mode == LoopMode::One {
                            VectorIcon::LoopOne
                        } else {
                            VectorIcon::Loop
                        };
                        if vector_icon_button(
                            ui,
                            loop_icon,
                            Vec2::splat(32.0),
                            16.0,
                            if snap.queue.loop_mode == LoopMode::Off {
                                TEXT_SECONDARY
                            } else {
                                ACCENT
                            },
                            Color32::TRANSPARENT,
                            BG_HOVER,
                            16,
                            snap.queue.loop_mode.label(),
                        )
                        .clicked()
                        {
                            self.player.send(PlayerCommand::CycleLoopMode);
                        }
                    });

                    // Interactive Seek Row
                    let dur = snap.duration_secs.max(1.0);
                    let display_pos = if self.dragging_seek {
                        self.drag_seek_secs
                    } else {
                        snap.position_secs.clamp(0.0, dur)
                    };

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format_duration(display_pos))
                                .size(11.0)
                                .monospace()
                                .color(TEXT_SECONDARY),
                        );

                        let slider_w = (center_w - 94.0).max(100.0);
                        let mut seek_val = display_pos;
                        ui.spacing_mut().slider_width = slider_w;
                        let resp = ui.add_enabled(
                            snap.queue.current_track().is_some() && snap.duration_secs > 0.0,
                            egui::Slider::new(&mut seek_val, 0.0..=dur)
                                .show_value(false)
                                .trailing_fill(true),
                        );
                        if resp.drag_started() || resp.dragged() {
                            self.dragging_seek = true;
                            self.drag_seek_secs = seek_val;
                        } else if resp.drag_stopped() {
                            self.dragging_seek = false;
                            self.player.send(PlayerCommand::SeekAbsolute(seek_val));
                        } else if resp.changed() {
                            self.player.send(PlayerCommand::SeekAbsolute(seek_val));
                        }

                        ui.label(
                            RichText::new(format_duration(snap.duration_secs))
                                .size(11.0)
                                .monospace()
                                .color(TEXT_SECONDARY),
                        );
                    });
                },
            );

            ui.add_space(8.0);

            // RIGHT: Volume slider + Vector Mute + Vector Queue button
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, 64.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let mut vol = if snap.muted { 0.0 } else { snap.volume };
                    ui.spacing_mut().slider_width = 96.0;
                    let vol_resp = ui.add(
                        egui::Slider::new(&mut vol, 0.0..=100.0)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    if vol_resp.changed() {
                        self.settings.volume = vol;
                        self.player.send(PlayerCommand::SetVolume(vol));
                    }
                    if vol_resp.drag_stopped() {
                        save_settings(&self.settings);
                    }

                    let vol_icon = if snap.muted || snap.volume <= 0.5 {
                        VectorIcon::VolumeMuted
                    } else if snap.volume < 50.0 {
                        VectorIcon::VolumeLow
                    } else {
                        VectorIcon::VolumeHigh
                    };
                    if vector_icon_button(
                        ui,
                        vol_icon,
                        Vec2::splat(30.0),
                        16.0,
                        if snap.muted { ACCENT } else { TEXT_SECONDARY },
                        Color32::TRANSPARENT,
                        BG_HOVER,
                        15,
                        &format!("Volume: {:.0}% (click to mute)", snap.volume),
                    )
                    .clicked()
                    {
                        self.player.send(PlayerCommand::ToggleMute);
                    }

                    if vector_icon_button(
                        ui,
                        VectorIcon::Queue,
                        Vec2::splat(30.0),
                        15.0,
                        if self.active_tab == NavTab::Queue {
                            ACCENT
                        } else {
                            TEXT_SECONDARY
                        },
                        Color32::TRANSPARENT,
                        BG_HOVER,
                        15,
                        "Open Queue",
                    )
                    .clicked()
                    {
                        self.active_tab = NavTab::Queue;
                    }
                },
            );
        });
    }
}

// ============================================================================
// Small UI Helpers
// ============================================================================

fn render_alert_banner(ui: &mut egui::Ui, msg: &str, fill: Color32, border: Color32) {
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(msg).size(12.5).color(TEXT_PRIMARY));
        });
}

fn settings_card(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    Frame::NONE
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(15.5).strong());
            ui.add_space(8.0);
            add_contents(ui);
        });
}

fn status_row(ui: &mut egui::Ui, label: &str, ok: bool, detail: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 4.0, if ok { SUCCESS } else { WARNING });
        ui.label(
            RichText::new(format!("{}:", label))
                .size(12.5)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.label(RichText::new(detail).size(12.5).color(TEXT_SECONDARY));
    });
}
