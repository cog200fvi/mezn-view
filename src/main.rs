#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use mezn_view::config::{self, Settings};
use mezn_view::core::{self, ZoomMode};
use mezn_view::decode::{DecodedPage, decode_page};
use mezn_view::document::{Document, open_path};
use mezn_view::touch::{Phase, TouchAction, TouchContext, TouchTracker};

/// Decoded-page cache budget. Sized to hold the current spread plus
/// a neighbor or two of typical comic pages without letting a few
/// very large pages pin hundreds of megabytes.
const CACHE_CAP_BYTES: usize = 96 * 1024 * 1024;
/// Width of the borderless window's edge resize grab zone.
const EDGE: f32 = 8.0;

/// Alt+Space is the auto-browse shortcut, but Windows also treats it as a
/// request to open the system menu (WM_SYSCOMMAND / SC_KEYMENU). Subclass
/// the window procedure and swallow just that command; everything else,
/// including Alt+F4 (SC_CLOSE), is forwarded to the original procedure.
#[cfg(windows)]
mod sysmenu {
    use std::sync::atomic::{AtomicIsize, Ordering};

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, SC_KEYMENU, SetWindowLongPtrW,
        WM_SYSCOMMAND, WNDPROC,
    };

    static ORIGINAL_PROC: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SYSCOMMAND && (wparam as u32 & 0xfff0) == SC_KEYMENU {
            return 0;
        }
        let original = ORIGINAL_PROC.load(Ordering::SeqCst);
        if original == 0 || original == wnd_proc as *const () as isize {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        let original: WNDPROC = unsafe { std::mem::transmute(original) };
        unsafe { CallWindowProcW(original, hwnd, msg, wparam, lparam) }
    }

    pub fn install(window: &impl HasWindowHandle) {
        if ORIGINAL_PROC.load(Ordering::SeqCst) != 0 {
            return;
        }
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = win32.hwnd.get() as HWND;
        // Runs on the UI thread outside message dispatch, so no message can
        // reach wnd_proc before ORIGINAL_PROC is stored below.
        let previous =
            unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wnd_proc as *const () as isize) };
        if previous != 0 {
            ORIGINAL_PROC.store(previous, Ordering::SeqCst);
        }
    }

    /// Work area (excluding taskbar) of the monitor the window is on,
    /// in physical pixels: (left, top, width, height).
    pub fn work_area(window: &impl HasWindowHandle) -> Option<(f32, f32, f32, f32)> {
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return None;
        };
        let hwnd = win32.hwnd.get() as HWND;
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let r = info.rcWork;
            Some((
                r.left as f32,
                r.top as f32,
                (r.right - r.left) as f32,
                (r.bottom - r.top) as f32,
            ))
        }
    }
}

/// Return freed heap pages to the OS after large buffers are dropped;
/// the allocator otherwise retains them and RSS stays at its peak.
#[cfg(unix)]
fn trim_heap() {
    unsafe {
        libc::malloc_trim(0);
    }
}
#[cfg(not(unix))]
fn trim_heap() {}

type DecodeMsg = (u64, usize, Result<DecodedPage, String>);

#[derive(Clone, Copy, PartialEq)]
enum Action {
    OpenFile,
    OpenFolder,
    FirstPage,
    LastPage,
    Single,
    Double,
    Zoom(ZoomMode),
    RotateCw,
    RotateCcw,
    Rotate180,
    RotateReset,
    AdaptWindow,
    RestoreDefaultWindow,
    Fullscreen,
    AutoBrowse,
    Minimize,
    Close,
}

struct App {
    settings: Settings,
    doc: Option<Arc<Document>>,
    doc_id: u64,
    page: usize,
    rotation: u8,
    zoom_mode: ZoomMode,
    pan: egui::Vec2,
    last_scale: f32,
    fullscreen: bool,
    auto: bool,
    auto_deadline: Option<Instant>,
    page_shown_at: Instant,
    cache: HashMap<usize, Arc<DecodedPage>>,
    cache_order: VecDeque<usize>,
    cache_bytes: usize,
    pending: HashSet<usize>,
    errors: HashMap<usize, String>,
    sizes: HashMap<usize, (u32, u32)>,
    trim_cache: HashMap<usize, Option<(u32, u32, u32, u32)>>,
    textures: HashMap<(usize, usize, u32, u8), egui::TextureHandle>,
    tx: Sender<DecodeMsg>,
    rx: Receiver<DecodeMsg>,
    progress: core::OverlayTimer,
    page_input: String,
    focus_input: bool,
    progress_input_focused: bool,
    wheel: core::WheelPager,
    /// Downscale filter from the config file, fixed at startup.
    resize_filter: config::ResizeFilter,
    diag: Option<std::io::BufWriter<std::fs::File>>,
    status: Option<(String, Instant)>,
    custom_interval: String,
    save_dirty: bool,
    touch: TouchTracker,
    touch_menu: Option<(egui::Pos2, Instant)>,
    last_touch_at: Option<Instant>,
    touch_mode: bool,
    started_at: Instant,
    /// Adapt the window to the current spread once its size is known.
    pending_adapt: bool,
    /// Restore the default window size/position next frame.
    pending_restore: bool,
    /// Resize direction captured at pointer-press in an edge zone.
    edge_resize: core::EdgeResizeCapture,
    /// Debounced save of remembered window size/position.
    geometry_save_at: Option<Instant>,
    /// Last auto-adapted window size; not saved as the manual size.
    adapted_size: Option<[f32; 2]>,
    /// Pages the prefetcher currently wants; decode results for pages
    /// outside this set (skipped over by a fast wheel spin) are dropped
    /// instead of cached.
    wanted: HashSet<usize>,
}

/// Opt-in input diagnostics: with MEZN_VIEW_DEBUG_INPUT=1, input events
/// and recognized gestures are appended to input-debug.log next to the
/// config file. Off by default.
fn open_diag_log() -> Option<std::io::BufWriter<std::fs::File>> {
    if std::env::var("MEZN_VIEW_DEBUG_INPUT").as_deref() != Ok("1") {
        return None;
    }
    let path = config::debug_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    let mut writer = std::io::BufWriter::new(file);
    use std::io::Write;
    let _ = writeln!(writer, "mezn-view {} input log", env!("CARGO_PKG_VERSION"));
    let _ = writer.flush();
    Some(writer)
}

impl App {
    fn diag(&mut self, msg: String) {
        if let Some(writer) = &mut self.diag {
            use std::io::Write;
            let _ = writeln!(writer, "{} {}", self.started_at.elapsed().as_millis(), msg);
            let _ = writer.flush();
        }
    }

    fn new(initial: Option<PathBuf>) -> Self {
        let settings = config::load();
        let resize_filter = settings.resize_filter();
        let custom_interval = format!("{}", settings.auto_interval_secs);
        let (tx, rx) = channel();
        let mut app = Self {
            settings,
            doc: None,
            doc_id: 0,
            page: 0,
            rotation: 0,
            // Per-document state: every document opens in fit-page.
            zoom_mode: ZoomMode::FitPage,
            pan: egui::Vec2::ZERO,
            last_scale: 1.0,
            fullscreen: false,
            auto: false,
            auto_deadline: None,
            page_shown_at: Instant::now(),
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_bytes: 0,
            pending: HashSet::new(),
            errors: HashMap::new(),
            sizes: HashMap::new(),
            trim_cache: HashMap::new(),
            textures: HashMap::new(),
            tx,
            rx,
            progress: core::OverlayTimer::new(),
            page_input: String::new(),
            focus_input: false,
            progress_input_focused: false,
            wheel: core::WheelPager::new(),
            resize_filter,
            diag: open_diag_log(),
            status: None,
            custom_interval,
            save_dirty: false,
            touch: TouchTracker::new(),
            touch_menu: None,
            last_touch_at: None,
            touch_mode: false,
            started_at: Instant::now(),
            pending_adapt: false,
            pending_restore: false,
            edge_resize: core::EdgeResizeCapture::new(),
            geometry_save_at: None,
            adapted_size: None,
            wanted: HashSet::new(),
        };
        if let Some(path) = initial {
            app.open(path);
        }
        app
    }

    fn set_status(&mut self, text: String) {
        self.status = Some((text, Instant::now()));
    }

    fn open(&mut self, path: PathBuf) {
        match open_path(&path) {
            Ok((doc, start)) => {
                let key = doc.identity_key();
                let total = doc.pages.len();
                let remembered = self.settings.last_pages.get(&key).copied();
                self.doc = Some(Arc::new(doc));
                self.doc_id += 1;
                self.cache.clear();
                self.cache_order.clear();
                self.cache_bytes = 0;
                self.pending.clear();
                self.errors.clear();
                self.sizes.clear();
                self.trim_cache.clear();
                self.textures.clear();
                self.wanted.clear();
                self.rotation = 0;
                self.pan = egui::Vec2::ZERO;
                // Every document opens in fit-page (small images at
                // native size, large ones shrunk to fit), whatever
                // zoom the previous document was left in.
                self.zoom_mode = core::zoom_on_new_document(self.zoom_mode);
                self.settings.custom_scale = 1.0;
                self.pending_adapt = self.settings.auto_adapt_window;
                trim_heap();
                self.page = remembered
                    .filter(|&p| p < total)
                    .unwrap_or(start.min(total.saturating_sub(1)));
                self.page_shown_at = Instant::now();
                self.reset_auto_timer();
            }
            Err(e) => self.set_status(e),
        }
    }

    fn total(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.pages.len())
    }

    fn is_wide(&self, page: usize) -> bool {
        match self.sizes.get(&page) {
            Some(&(w, h)) => {
                if self.rotation % 2 == 1 {
                    h > w
                } else {
                    w > h
                }
            }
            None => false,
        }
    }

    fn spreads(&self) -> Vec<Vec<usize>> {
        core::spreads(self.total(), self.settings.double_page, |i| self.is_wide(i))
    }

    fn current_spread(&self) -> Vec<usize> {
        let spreads = self.spreads();
        if spreads.is_empty() {
            return Vec::new();
        }
        spreads[core::spread_index(&spreads, self.page)].clone()
    }

    fn goto_page(&mut self, page: usize) {
        let total = self.total();
        if total == 0 {
            return;
        }
        self.page = page.min(total - 1);
        if self.progress.is_open() {
            // Keep the overlay input in sync when pages turn under it
            // (arrows, wheel, auto-browse) without touching its timer.
            self.page_input = format!("{}", self.page + 1);
            if self.progress_input_focused {
                self.focus_input = true;
            }
        }
        self.pan = egui::Vec2::ZERO;
        self.page_shown_at = Instant::now();
        self.reset_auto_timer();
        if let Some(doc) = &self.doc {
            let key = doc.identity_key();
            self.settings.last_pages.insert(key, self.page);
            self.save_dirty = true;
        }
    }

    fn step(&mut self, delta: i64) {
        let spreads = self.spreads();
        if spreads.is_empty() {
            return;
        }
        let idx = core::spread_index(&spreads, self.page);
        let target = if self.settings.loop_on {
            core::step_spread(idx, spreads.len(), delta, true)
        } else {
            // A multi-page skip clamps at the last/first spread instead
            // of not moving at all.
            let clamped = (idx as i64 + delta).clamp(0, spreads.len() as i64 - 1) as usize;
            (clamped != idx).then_some(clamped)
        };
        match target {
            Some(next) => {
                let page = spreads[next][0];
                self.goto_page(page);
            }
            None => {
                self.auto = false;
                self.auto_deadline = None;
            }
        }
    }

    fn reset_auto_timer(&mut self) {
        if self.auto {
            let interval = Duration::from_secs_f32(self.settings.auto_interval_secs.max(0.2));
            let anim = self
                .current_spread()
                .iter()
                .filter_map(|p| self.cache.get(p))
                .map(|d| d.loop_duration_ms())
                .max()
                .unwrap_or(0);
            let wait = interval.max(Duration::from_millis(anim));
            self.auto_deadline = Some(Instant::now() + wait);
        }
    }

    fn request_page(&mut self, ctx: &egui::Context, page: usize) {
        if page >= self.total()
            || self.cache.contains_key(&page)
            || self.pending.contains(&page)
            || self.errors.contains_key(&page)
        {
            return;
        }
        let Some(doc) = self.doc.clone() else { return };
        self.pending.insert(page);
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let doc_id = self.doc_id;
        std::thread::spawn(move || {
            let result = doc
                .page_bytes(page)
                .and_then(|bytes| decode_page(&bytes, &doc.pages[page].ext()));
            let _ = tx.send((doc_id, page, result));
            ctx.request_repaint();
        });
    }

    fn prefetch(&mut self, ctx: &egui::Context) {
        let spread = self.current_spread();
        let mut want: Vec<usize> = spread.clone();
        if let (Some(&first), Some(&last)) = (spread.first(), spread.last()) {
            // One spread ahead and behind: enough for instant page
            // turns without pinning several large pages in memory.
            let depth = if self.settings.double_page { 2 } else { 1 };
            for d in 1..=depth {
                if last + d < self.total() {
                    want.push(last + d);
                }
                if first >= d {
                    want.push(first - d);
                }
            }
        }
        self.wanted = want.iter().copied().collect();
        for page in want {
            self.request_page(ctx, page);
        }
    }

    fn poll_decoded(&mut self) {
        while let Ok((doc_id, page, result)) = self.rx.try_recv() {
            if doc_id != self.doc_id {
                continue;
            }
            self.pending.remove(&page);
            if !self.wanted.contains(&page) && !self.current_spread().contains(&page) {
                // Skipped over (e.g. by a fast wheel spin) before the
                // decode finished; do not retain the buffer.
                if let Ok(decoded) = &result {
                    self.sizes.insert(page, (decoded.width(), decoded.height()));
                }
                continue;
            }
            match result {
                Ok(decoded) => {
                    self.sizes.insert(page, (decoded.width(), decoded.height()));
                    self.cache_bytes += decoded.byte_len();
                    self.cache.insert(page, Arc::new(decoded));
                    self.cache_order.push_back(page);
                    self.evict_cache();
                    if self.auto && self.current_spread().contains(&page) {
                        self.reset_auto_timer();
                    }
                }
                Err(e) => {
                    self.errors.insert(page, e);
                }
            }
        }
    }

    fn evict_cache(&mut self) {
        let keep: HashSet<usize> = self.current_spread().into_iter().collect();
        let mut guard = 0;
        let mut evicted = false;
        while self.cache_bytes > CACHE_CAP_BYTES && guard < 10_000 {
            guard += 1;
            let Some(&front) = self.cache_order.front() else {
                break;
            };
            if keep.contains(&front) && self.cache_order.len() > keep.len() {
                self.cache_order.rotate_left(1);
                continue;
            }
            self.cache_order.pop_front();
            if let Some(old) = self.cache.remove(&front) {
                self.cache_bytes = self.cache_bytes.saturating_sub(old.byte_len());
                self.textures.retain(|k, _| k.0 != front);
                evicted = true;
            }
        }
        if evicted {
            trim_heap();
        }
    }

    fn save_settings(&mut self) {
        config::save(&self.settings);
        self.save_dirty = false;
    }
}

fn rotate_rgba(rgba: &[u8], w: u32, h: u32, rotation: u8) -> (Vec<u8>, u32, u32) {
    match rotation % 4 {
        0 => (rgba.to_vec(), w, h),
        2 => {
            let mut out = vec![0u8; rgba.len()];
            let n = (w * h) as usize;
            for i in 0..n {
                out[i * 4..i * 4 + 4].copy_from_slice(&rgba[(n - 1 - i) * 4..(n - i) * 4]);
            }
            (out, w, h)
        }
        r => {
            // 1 = clockwise, 3 = counter-clockwise; output is h x w.
            let (ow, oh) = (h, w);
            let mut out = vec![0u8; rgba.len()];
            for y in 0..h {
                for x in 0..w {
                    let (dx, dy) = if r == 1 {
                        (h - 1 - y, x)
                    } else {
                        (y, w - 1 - x)
                    };
                    let src = ((y * w + x) * 4) as usize;
                    let dst = ((dy * ow + dx) * 4) as usize;
                    out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
                }
            }
            let _ = oh;
            (out, ow, oh)
        }
    }
}

fn downscale(
    rgba: &[u8],
    w: u32,
    h: u32,
    target_w: u32,
    filter: config::ResizeFilter,
) -> (Vec<u8>, u32, u32) {
    if target_w >= w || target_w == 0 {
        return (rgba.to_vec(), w, h);
    }
    let target_h = ((u64::from(h) * u64::from(target_w)) / u64::from(w)).max(1) as u32;
    use fast_image_resize::{
        PixelType, ResizeAlg, ResizeOptions, Resizer,
        images::{Image, ImageRef},
    };
    let Ok(src) = ImageRef::new(w, h, rgba, PixelType::U8x4) else {
        return (rgba.to_vec(), w, h);
    };
    let mut dst = Image::new(target_w, target_h, PixelType::U8x4);
    use config::ResizeFilter as F;
    use fast_image_resize::FilterType as FT;
    let alg = match filter {
        F::Lanczos3 => ResizeAlg::Convolution(FT::Lanczos3),
        F::Mitchell => ResizeAlg::Convolution(FT::Mitchell),
        F::CatmullRom => ResizeAlg::Convolution(FT::CatmullRom),
        F::Hamming => ResizeAlg::Convolution(FT::Hamming),
        F::Bilinear => ResizeAlg::Convolution(FT::Bilinear),
        F::Box => ResizeAlg::Convolution(FT::Box),
        F::Nearest => ResizeAlg::Nearest,
    };
    let options = ResizeOptions::new().resize_alg(alg);
    if Resizer::new().resize(&src, &mut dst, &options).is_err() {
        return (rgba.to_vec(), w, h);
    }
    (dst.into_vec(), target_w, target_h)
}

impl App {
    fn texture_for(
        &mut self,
        ctx: &egui::Context,
        page: usize,
        frame_idx: usize,
        bucket_w: u32,
    ) -> Option<egui::TextureId> {
        let key = (page, frame_idx, bucket_w, self.rotation);
        if let Some(tex) = self.textures.get(&key) {
            return Some(tex.id());
        }
        let decoded = self.cache.get(&page)?.clone();
        let frame = decoded.frames.get(frame_idx).or(decoded.frames.first())?;
        // Downscale in original orientation, then rotate the smaller image.
        let target_w = if self.rotation % 2 == 1 {
            // bucket refers to rotated width = original height scale.
            let scale = f64::from(bucket_w) / f64::from(frame.height.max(1));
            ((f64::from(frame.width) * scale) as u32).clamp(1, frame.width)
        } else {
            bucket_w.min(frame.width)
        };
        let (small, sw, sh) = downscale(
            &frame.rgba,
            frame.width,
            frame.height,
            target_w,
            self.resize_filter,
        );
        let (pixels, rw, rh) = rotate_rgba(&small, sw, sh, self.rotation);
        let image = egui::ColorImage::from_rgba_unmultiplied([rw as usize, rh as usize], &pixels);
        let tex = ctx.load_texture(
            format!("page-{page}-{frame_idx}-{bucket_w}-{}", self.rotation),
            image,
            egui::TextureOptions::LINEAR,
        );
        let id = tex.id();
        // Bound GPU/CPU texture memory: keep only the current spread,
        // and for an animated page only the current and previous frame
        // (older frames are re-created if the loop comes back around).
        let spread = self.current_spread();
        self.textures.retain(|k, _| {
            spread.contains(&k.0)
                && (k.0 != page || k.1 == frame_idx || k.1 + 1 == frame_idx)
                && k.3 == self.rotation
        });
        self.textures.insert(key, tex);
        Some(id)
    }

    fn trim_bbox(&mut self, page: usize) -> Option<(u32, u32, u32, u32)> {
        if let Some(cached) = self.trim_cache.get(&page) {
            return *cached;
        }
        let decoded = self.cache.get(&page)?.clone();
        let frame = decoded.frames.first()?;
        let bbox = core::trim_bbox(&frame.rgba, frame.width, frame.height, 12);
        self.trim_cache.insert(page, bbox);
        bbox
    }

    fn rotated_size(&self, page: usize) -> Option<(f32, f32)> {
        let &(w, h) = self.sizes.get(&page)?;
        if self.rotation % 2 == 1 {
            Some((h as f32, w as f32))
        } else {
            Some((w as f32, h as f32))
        }
    }

    fn apply_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::OpenFile => {
                let picked = rfd::FileDialog::new()
                    .add_filter(
                        "Images and Comics",
                        &[
                            "jpg", "jpeg", "jfif", "png", "webp", "avif", "jxl", "gif", "bmp",
                            "dib", "tga", "zip", "cbz",
                        ],
                    )
                    .pick_file();
                if let Some(path) = picked {
                    self.open(path);
                }
            }
            Action::OpenFolder => {
                if let Some(path) = rfd::FileDialog::new().pick_folder() {
                    self.open(path);
                }
            }
            Action::FirstPage => self.goto_page(0),
            Action::LastPage => {
                let total = self.total();
                if total > 0 {
                    // First page of the last spread, so double-page
                    // mode lands on the final spread as displayed.
                    let spreads = self.spreads();
                    let last = spreads.last().map_or(total - 1, |s| s[0]);
                    self.goto_page(last);
                }
            }
            Action::Single => {
                self.settings.double_page = false;
                self.save_dirty = true;
            }
            Action::Double => {
                self.settings.double_page = true;
                self.save_dirty = true;
            }
            Action::Zoom(mode) => {
                self.zoom_mode = mode;
                self.pan = egui::Vec2::ZERO;
                self.save_dirty = true;
            }
            Action::RotateCw => self.rotation = (self.rotation + 1) % 4,
            Action::RotateCcw => self.rotation = (self.rotation + 3) % 4,
            Action::Rotate180 => self.rotation = (self.rotation + 2) % 4,
            Action::RotateReset => self.rotation = 0,
            Action::AdaptWindow => self.pending_adapt = true,
            Action::RestoreDefaultWindow => self.pending_restore = true,
            Action::Fullscreen => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!self.fullscreen));
            }
            Action::AutoBrowse => {
                self.auto = !self.auto;
                if self.auto {
                    self.reset_auto_timer();
                } else {
                    self.auto_deadline = None;
                }
            }
            Action::Minimize => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            Action::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn zoom_step(&mut self, factor: f32) {
        let base = if self.zoom_mode == ZoomMode::Custom {
            self.settings.custom_scale
        } else {
            self.last_scale
        };
        self.settings.custom_scale = (base * factor).clamp(0.01, 64.0);
        self.zoom_mode = ZoomMode::Custom;
        self.save_dirty = true;
    }
}

impl App {
    fn draw_pages(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let ctx = ui.ctx().clone();
        let bg = self.settings.background_rgb();
        ui.painter()
            .rect_filled(rect, 0.0, egui::Color32::from_rgb(bg[0], bg[1], bg[2]));

        let Some(doc) = self.doc.clone() else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop images, folders, or CBZ/ZIP archives\nor right-click to open",
                egui::FontId::proportional(20.0),
                egui::Color32::from_gray(180),
            );
            return;
        };

        let mut spread = self.current_spread();
        if self.settings.right_to_left {
            spread.reverse();
        }
        if spread.is_empty() {
            return;
        }
        // Wait for the spread to decode.
        if spread.iter().any(|p| !self.cache.contains_key(p)) {
            let msg = spread
                .iter()
                .find_map(|p| self.errors.get(p))
                .map(|e| format!("Cannot open this page: {e}"))
                .unwrap_or_else(|| "Loading...".to_string());
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                msg,
                egui::FontId::proportional(18.0),
                egui::Color32::from_gray(200),
            );
            return;
        }

        let gap = 4.0f32;
        struct PageLayout {
            page: usize,
            full: (f32, f32),
            shown: (f32, f32),
            uv: egui::Rect,
        }
        let mut layouts = Vec::new();
        for &page in &spread {
            let full = self.rotated_size(page).unwrap_or((1.0, 1.0));
            let (shown, uv) = if self.zoom_mode == ZoomMode::FitContent {
                match self.trim_bbox(page) {
                    Some((x, y, w, h)) => {
                        let (ow, oh) = self.sizes[&page];
                        let (rx, ry, rw, rh) = match self.rotation % 4 {
                            0 => (x, y, w, h),
                            1 => (oh - y - h, x, h, w),
                            2 => (ow - x - w, oh - y - h, w, h),
                            _ => (y, ow - x - w, h, w),
                        };
                        let uv = egui::Rect::from_min_max(
                            egui::pos2(rx as f32 / full.0, ry as f32 / full.1),
                            egui::pos2((rx + rw) as f32 / full.0, (ry + rh) as f32 / full.1),
                        );
                        ((rw as f32, rh as f32), uv)
                    }
                    None => (
                        full,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    ),
                }
            } else {
                (
                    full,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                )
            };
            layouts.push(PageLayout {
                page,
                full,
                shown,
                uv,
            });
        }

        let content_w: f32 =
            layouts.iter().map(|l| l.shown.0).sum::<f32>() + gap * (layouts.len() - 1) as f32;
        let content_h: f32 = layouts.iter().map(|l| l.shown.1).fold(0.0, f32::max);
        let full_w: f32 =
            layouts.iter().map(|l| l.full.0).sum::<f32>() + gap * (layouts.len() - 1) as f32;
        let full_h: f32 = layouts.iter().map(|l| l.full.1).fold(0.0, f32::max);
        let ppp = ctx.pixels_per_point();
        let scale = core::zoom_scale(
            self.zoom_mode,
            (full_w, full_h),
            Some((content_w, content_h)),
            (rect.width(), rect.height()),
            ppp,
            self.settings.custom_scale,
            self.settings.fit_page_upscale,
        );
        self.last_scale = scale;

        let disp_w = content_w * scale;
        let disp_h = content_h * scale;
        let max_pan_x = ((disp_w - rect.width()) / 2.0).max(0.0);
        let max_pan_y = ((disp_h - rect.height()) / 2.0).max(0.0);
        self.pan.x = self.pan.x.clamp(-max_pan_x, max_pan_x);
        self.pan.y = self.pan.y.clamp(-max_pan_y, max_pan_y);

        let elapsed = self.page_shown_at.elapsed().as_millis() as u64;
        let mut x = rect.center().x - disp_w / 2.0 + self.pan.x;
        for layout in &layouts {
            let decoded = self.cache[&layout.page].clone();
            let frame_idx = decoded.frame_at(elapsed);
            if decoded.is_animated() {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            let page_disp_w = layout.shown.0 * scale;
            let page_disp_h = layout.shown.1 * scale;
            let y = rect.center().y - page_disp_h / 2.0 + self.pan.y;
            let needed = (layout.full.0 * scale * ppp).ceil() as u32;
            // Quantize to 256px steps so small resizes reuse the
            // texture, but never build one larger than displayed.
            let bucket = needed
                .div_ceil(256)
                .saturating_mul(256)
                .clamp(256, (layout.full.0 as u32).max(256))
                .min(layout.full.0 as u32)
                .max(1);
            if let Some(tex) = self.texture_for(&ctx, layout.page, frame_idx, bucket) {
                let dest = egui::Rect::from_min_size(
                    egui::pos2(x, y),
                    egui::vec2(page_disp_w, page_disp_h),
                );
                ui.painter()
                    .image(tex, dest, layout.uv, egui::Color32::WHITE);
            }
            x += page_disp_w + gap * scale;
        }
        let _ = doc;
    }

    fn content_overflow_axes(&self, rect: egui::Rect) -> (bool, bool) {
        // Recompute cheaply from the last scale and current spread sizes.
        let spread = self.current_spread();
        let mut w = 0.0f32;
        let mut h = 0.0f32;
        for p in &spread {
            if let Some(s) = self.rotated_size(*p) {
                w += s.0;
                h = h.max(s.1);
            }
        }
        (
            w * self.last_scale > rect.width() + 1.0,
            h * self.last_scale > rect.height() + 1.0,
        )
    }

    /// Resize and center the window to fit the current spread, once
    /// its page sizes are known. Never while fullscreen or maximized.
    fn try_adapt_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        #[cfg(not(windows))]
        let _ = frame;
        if !self.pending_adapt {
            return;
        }
        let viewport = ctx.input(|i| i.viewport().clone());
        if self.fullscreen
            || viewport.fullscreen.unwrap_or(false)
            || viewport.maximized.unwrap_or(false)
        {
            self.pending_adapt = false;
            return;
        }
        let spread = self.current_spread();
        if spread.is_empty() {
            self.pending_adapt = false;
            return;
        }
        if spread.iter().any(|p| self.errors.contains_key(p)) {
            self.pending_adapt = false;
            return;
        }
        let mut content_w = 0.0f32;
        let mut content_h = 0.0f32;
        for (i, page) in spread.iter().enumerate() {
            let Some(size) = self.rotated_size(*page) else {
                return; // Still decoding; retry next frame.
            };
            if i > 0 {
                content_w += 4.0 * ctx.pixels_per_point();
            }
            content_w += size.0;
            content_h = content_h.max(size.1);
        }
        self.pending_adapt = false;
        let ppp = ctx.pixels_per_point();
        let (center, work_size) = self.work_area(ctx, frame, &viewport);
        let (w, h) = core::adapt_window_size(
            (content_w, content_h),
            ppp,
            work_size,
            (core::MIN_WINDOW_SIZE[0], core::MIN_WINDOW_SIZE[1]),
        );
        self.adapted_size = Some([w, h]);
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
            center.x - w / 2.0,
            center.y - h / 2.0,
        )));
    }

    /// Work area of the current monitor and its center, in logical
    /// points. Windows gives the exact work area; elsewhere fall back
    /// to the monitor size centered on the current window.
    fn work_area(
        &self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        viewport: &egui::ViewportInfo,
    ) -> (egui::Pos2, (f32, f32)) {
        #[cfg(not(windows))]
        let _ = (frame, ctx);
        #[cfg(windows)]
        let ppp = ctx.pixels_per_point();
        #[cfg(windows)]
        let work = sysmenu::work_area(frame).map(|(x, y, w, h)| {
            (
                egui::pos2((x + w / 2.0) / ppp, (y + h / 2.0) / ppp),
                (w / ppp, h / ppp),
            )
        });
        #[cfg(not(windows))]
        let work: Option<(egui::Pos2, (f32, f32))> = None;
        match work {
            Some(w) => w,
            None => {
                let monitor = viewport.monitor_size.unwrap_or(egui::vec2(1920.0, 1080.0));
                let center = viewport
                    .outer_rect
                    .or(viewport.inner_rect)
                    .map_or(egui::pos2(monitor.x / 2.0, monitor.y / 2.0), |r| r.center());
                (center, (monitor.x, monitor.y))
            }
        }
    }

    /// Restore the default window size, centered on the current
    /// monitor's work area, and remember it as the window geometry.
    fn try_restore_default_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if !self.pending_restore {
            return;
        }
        let viewport = ctx.input(|i| i.viewport().clone());
        if self.fullscreen || viewport.fullscreen.unwrap_or(false) {
            // Leave fullscreen first; restore on a following frame.
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            return;
        }
        if viewport.maximized.unwrap_or(false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
            return;
        }
        self.pending_restore = false;
        let (center, _) = self.work_area(ctx, frame, &viewport);
        let size = core::DEFAULT_WINDOW_SIZE;
        let pos = core::centered_window_pos((center.x, center.y), size);
        self.adapted_size = None;
        self.settings.window_size = Some(size);
        self.settings.window_pos = Some(pos);
        self.save_dirty = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            size[0], size[1],
        )));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
            pos[0], pos[1],
        )));
    }

    fn content_overflows(&self, rect: egui::Rect) -> bool {
        let (x, y) = self.content_overflow_axes(rect);
        x || y
    }

    fn context_menu(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        if self.touch_mode {
            ui.spacing_mut().button_padding = egui::vec2(14.0, 9.0);
            ui.spacing_mut().interact_size.y = 38.0;
            ui.style_mut()
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(17.0));
        }
        let mut action = None;
        let mut pick = |a: Action| action = Some(a);
        if ui.button("Open File...").clicked() {
            pick(Action::OpenFile);
            ui.close();
        }
        if ui.button("Open Folder...").clicked() {
            pick(Action::OpenFolder);
            ui.close();
        }
        ui.separator();
        ui.menu_button("View", |ui| {
            if ui.radio(!self.settings.double_page, "Single Page").clicked() {
                pick(Action::Single);
                ui.close();
            }
            if ui.radio(self.settings.double_page, "Double Page").clicked() {
                pick(Action::Double);
                ui.close();
            }
            if ui
                .checkbox(&mut self.settings.right_to_left, "Right to Left (Manga)")
                .changed()
            {
                self.save_dirty = true;
            }
            if ui
                .checkbox(&mut self.settings.loop_on, "Loop")
                .changed()
            {
                self.save_dirty = true;
            }
            if ui
                .checkbox(&mut self.settings.auto_adapt_window, "Fit Window to Image on Open")
                .changed()
            {
                self.save_dirty = true;
            }
            ui.separator();
            if ui.button("Fit Window to Image  Ctrl+4").clicked() {
                pick(Action::AdaptWindow);
                ui.close();
            }
            if ui.button("Restore Default Size").clicked() {
                pick(Action::RestoreDefaultWindow);
                ui.close();
            }
            ui.separator();
            if ui
                .checkbox(&mut self.settings.always_on_top, "Always on Top")
                .changed()
            {
                self.save_dirty = true;
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                        if self.settings.always_on_top {
                            egui::WindowLevel::AlwaysOnTop
                        } else {
                            egui::WindowLevel::Normal
                        },
                    ));
            }
        });
        ui.menu_button("Zoom", |ui| {
            for (mode, label) in [
                (ZoomMode::FitPage, "Fit Page  Ctrl+0"),
                (ZoomMode::ActualSize, "Actual Size  Ctrl+1"),
                (ZoomMode::FitWidth, "Fit Width  Ctrl+2"),
                (ZoomMode::FitContent, "Fit Content  Ctrl+3"),
            ] {
                if ui.radio(self.zoom_mode == mode, label).clicked() {
                    pick(Action::Zoom(mode));
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .checkbox(&mut self.settings.fit_page_upscale, "Upscale to Fill in Fit Page")
                .changed()
            {
                self.save_dirty = true;
            }
        });
        ui.menu_button("Rotate", |ui| {
            if ui.button("Clockwise 90\u{b0}  Alt+1").clicked() {
                pick(Action::RotateCw);
                ui.close();
            }
            if ui.button("180\u{b0}  Alt+2").clicked() {
                pick(Action::Rotate180);
                ui.close();
            }
            if ui.button("Counter-clockwise 90\u{b0}  Alt+3").clicked() {
                pick(Action::RotateCcw);
                ui.close();
            }
            ui.separator();
            if ui.button("Reset Rotation  Alt+0").clicked() {
                pick(Action::RotateReset);
                ui.close();
            }
        });
        ui.menu_button("Progress", |ui| {
            if ui.button("First Page  Home").clicked() {
                pick(Action::FirstPage);
                ui.close();
            }
            if ui.button("Last Page  End").clicked() {
                pick(Action::LastPage);
                ui.close();
            }
        });
        ui.menu_button("Auto Play", |ui| {
            if ui.checkbox(&mut self.auto, "Auto Play  Alt+Space").changed() {
                if self.auto {
                    self.reset_auto_timer();
                } else {
                    self.auto_deadline = None;
                }
            }
            ui.separator();
            for secs in [1.0f32, 2.0, 3.0, 5.0, 10.0] {
                if ui
                    .radio(
                        (self.settings.auto_interval_secs - secs).abs() < 0.01,
                        format!("Every {secs:.0}s"),
                    )
                    .clicked()
                {
                    self.settings.auto_interval_secs = secs;
                    self.custom_interval = format!("{secs}");
                    self.save_dirty = true;
                    self.reset_auto_timer();
                }
            }
            ui.horizontal(|ui| {
                ui.label("Custom (seconds)");
                let edit = ui
                    .add(egui::TextEdit::singleline(&mut self.custom_interval).desired_width(56.0));
                if edit.lost_focus() {
                    if let Ok(v) = self.custom_interval.parse::<f32>() {
                        self.settings.auto_interval_secs = v.clamp(0.2, 3600.0);
                        self.save_dirty = true;
                        self.reset_auto_timer();
                    }
                }
            });
        });
        ui.menu_button("Background", |ui| {
            for (label, mode) in [
                ("Dark Grey", config::BackgroundMode::DarkGrey),
                ("Black", config::BackgroundMode::Black),
                ("Custom", config::BackgroundMode::Custom),
            ] {
                if ui
                    .radio(self.settings.background_mode() == mode, label)
                    .clicked()
                {
                    self.settings.background_mode = mode.as_str().into();
                    self.settings.background = self.settings.background_rgb();
                    self.save_dirty = true;
                    ui.close();
                }
            }
        });
        ui.separator();
        let mut fs = self.fullscreen;
        if ui.checkbox(&mut fs, "Fullscreen  Alt+Enter").changed() {
            pick(Action::Fullscreen);
            ui.close();
        }
        if ui.button("Minimize").clicked() {
            pick(Action::Minimize);
            ui.close();
        }
        if ui.button("Close").clicked() {
            pick(Action::Close);
            ui.close();
        }
        action
    }

    fn progress_overlay(&mut self, ctx: &egui::Context) {
        let total = self.total();
        if total == 0 {
            return;
        }
        let current = self.page + 1;
        let remaining = core::remaining_fraction(current, total) * 100.0;
        let mut interacted = false;
        let mut input_focused = false;
        let mut jump: Option<usize> = None;
        egui::Area::new(egui::Id::unique("progress-overlay"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -28.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let input_id = egui::Id::unique("page-input");
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.page_input)
                                .id(input_id)
                                .desired_width(56.0)
                                .align(egui::Align2::CENTER_CENTER),
                        );
                        self.page_input.retain(|c| c.is_ascii_digit());
                        if self.focus_input {
                            edit.request_focus();
                            if let Some(mut state) =
                                egui::widgets::text_edit::TextEditState::load(ctx, input_id)
                            {
                                let range =
                                    egui::text::CCursorRange::select_all_str(&self.page_input);
                                state.cursor.set_char_range(Some(range));
                                state.store(ctx, input_id);
                            }
                            self.focus_input = false;
                        }
                        // Only actual interaction restarts the idle
                        // countdown; holding focus does not.
                        input_focused = edit.has_focus();
                        if edit.changed() || edit.clicked() || edit.gained_focus() {
                            interacted = true;
                        }
                        ui.label(format!("/ {total}"));
                        ui.label(format!("{remaining:.1}% remaining"));
                    });
                    let (hit, response) = ui.allocate_exact_size(
                        egui::vec2(340.0, 30.0),
                        egui::Sense::click_and_drag(),
                    );
                    let bar =
                        egui::Rect::from_center_size(hit.center(), egui::vec2(hit.width(), 14.0));
                    let frac = current as f32 / total as f32;
                    let painter = ui.painter();
                    painter.rect_filled(bar, 4.0, egui::Color32::from_gray(70));
                    let mut fill = bar;
                    fill.max.x = bar.min.x + bar.width() * frac;
                    painter.rect_filled(fill, 4.0, egui::Color32::from_rgb(90, 160, 255));
                    if response.clicked() || response.dragged() {
                        interacted = true;
                    }
                    if (response.clicked() || response.dragged())
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        let f = ((pos.x - bar.min.x) / bar.width()).clamp(0.0, 1.0);
                        let target = ((f * total as f32).round() as usize).clamp(1, total);
                        jump = Some(target - 1);
                    }
                });
            });
        self.progress_input_focused = input_focused;
        if interacted {
            self.progress.interact(Instant::now());
        }
        if let Some(page) = jump {
            if page != self.page {
                self.goto_page(page);
                self.page_input = format!("{}", page + 1);
            }
            self.progress.interact(Instant::now());
        }
    }
}

impl App {
    fn handle_keys(&mut self, ctx: &egui::Context) {
        let focused_id = ctx.memory(|m| m.focused());
        let input_focused = focused_id == Some(egui::Id::unique("page-input"));
        // Some other text field (e.g. the custom interval in the menu):
        // leave its keys alone.
        let other_input_focused = focused_id.is_some() && !input_focused;
        let events: Vec<egui::Event> = ctx.input(|i| i.events.clone());
        for event in events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            use egui::Key;
            if modifiers.alt && key == Key::Space {
                self.apply_action(ctx, Action::AutoBrowse);
                continue;
            }
            if modifiers.alt && key == Key::Enter {
                self.apply_action(ctx, Action::Fullscreen);
                continue;
            }
            if modifiers.alt {
                match key {
                    Key::Num0 => self.rotation = 0,
                    Key::Num1 => self.rotation = (self.rotation + 1) % 4,
                    Key::Num2 => self.rotation = (self.rotation + 2) % 4,
                    Key::Num3 => self.rotation = (self.rotation + 3) % 4,
                    _ => {}
                }
                continue;
            }
            if modifiers.ctrl || modifiers.command {
                match key {
                    Key::Num0 => self.apply_action(ctx, Action::Zoom(ZoomMode::FitPage)),
                    Key::Num1 => self.apply_action(ctx, Action::Zoom(ZoomMode::ActualSize)),
                    Key::Num2 => self.apply_action(ctx, Action::Zoom(ZoomMode::FitWidth)),
                    Key::Num3 => self.apply_action(ctx, Action::Zoom(ZoomMode::FitContent)),
                    Key::Num4 => self.apply_action(ctx, Action::AdaptWindow),
                    Key::Plus | Key::Equals => self.zoom_step(1.25),
                    Key::Minus => self.zoom_step(1.0 / 1.25),
                    _ => {}
                }
                continue;
            }
            // Keystrokes in the page input count as interaction and restart
            // the overlay idle countdown; page turns do not.
            if input_focused
                && matches!(
                    key,
                    Key::Num0
                        | Key::Num1
                        | Key::Num2
                        | Key::Num3
                        | Key::Num4
                        | Key::Num5
                        | Key::Num6
                        | Key::Num7
                        | Key::Num8
                        | Key::Num9
                        | Key::Backspace
                        | Key::Delete
                        | Key::Home
                        | Key::End
                )
            {
                self.progress.interact(Instant::now());
            }
            match key {
                Key::Space if !other_input_focused => {
                    if self.progress.toggle(Instant::now()) {
                        // Open ready to type: input focused, contents selected.
                        self.page_input = format!("{}", self.page + 1);
                        self.focus_input = true;
                    } else {
                        ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("page-input")));
                    }
                }
                Key::Enter if self.progress.is_open() => {
                    if input_focused {
                        if let Ok(n) = self.page_input.parse::<usize>() {
                            let total = self.total();
                            if total > 0 {
                                self.goto_page(n.clamp(1, total) - 1);
                                self.page_input = format!("{}", self.page + 1);
                            }
                        }
                        self.focus_input = true;
                    } else {
                        self.page_input = format!("{}", self.page + 1);
                        self.focus_input = true;
                    }
                    self.progress.interact(Instant::now());
                }
                Key::Escape => {
                    if self.progress.is_open() {
                        self.progress.close();
                        ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("page-input")));
                    } else if self.fullscreen {
                        self.apply_action(ctx, Action::Fullscreen);
                    }
                }
                // Arrows turn pages even while the page input is focused.
                Key::ArrowUp | Key::ArrowLeft | Key::PageUp if !other_input_focused => {
                    self.step(-1)
                }
                Key::ArrowDown | Key::ArrowRight | Key::PageDown if !other_input_focused => {
                    self.step(1)
                }
                // Home/End jump outside text editing; while the page
                // input (or another text field) is focused they keep
                // their caret meaning there.
                Key::Home if !input_focused && !other_input_focused => {
                    self.apply_action(ctx, Action::FirstPage)
                }
                Key::End if !input_focused && !other_input_focused => {
                    self.apply_action(ctx, Action::LastPage)
                }
                Key::Plus | Key::Equals if !input_focused => self.zoom_step(1.25),
                Key::Minus if !input_focused => self.zoom_step(1.0 / 1.25),
                _ => {}
            }
        }
    }

    fn handle_wheel(&mut self, ctx: &egui::Context, rect: egui::Rect, allow_zoom: bool) {
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        let (smooth, ctrl, pointer) = ctx.input(|i| {
            (
                i.smooth_scroll_delta,
                i.modifiers.ctrl || i.modifiers.command,
                i.pointer.hover_pos(),
            )
        });
        if ctrl {
            if allow_zoom && smooth.y != 0.0 {
                let factor = (smooth.y * 0.002).exp();
                let old = if self.zoom_mode == ZoomMode::Custom {
                    self.settings.custom_scale
                } else {
                    self.last_scale
                };
                let new = (old * factor).clamp(0.01, 64.0);
                if let Some(pos) = pointer {
                    let rel = pos - rect.center() - self.pan;
                    self.pan += rel * (1.0 - new / old.max(0.0001));
                }
                self.settings.custom_scale = new;
                self.zoom_mode = ZoomMode::Custom;
                self.save_dirty = true;
            }
            return;
        }
        // Page turns use raw wheel events, not the smoothed delta: the
        // smoothed value decays over many frames and would re-trigger
        // turns from a single burst. Each event is fed to the pager
        // separately so one physical notch turns one page immediately
        // and a fast spin pages proportionally; the pager discards
        // wheel events synthesized from touch pans and their inertia.
        let mut step_total: i64 = 0;
        for event in ctx.input(|i| i.events.clone()) {
            if let egui::Event::MouseWheel { unit, delta: d, .. } = event {
                // Dominant axis wins; horizontal wheel right = next page.
                let (unit, effective) = match unit {
                    egui::MouseWheelUnit::Line => (core::WheelUnit::Line, (d.y, -d.x)),
                    egui::MouseWheelUnit::Point => (core::WheelUnit::Point, (d.y, -d.x)),
                    egui::MouseWheelUnit::Page => (core::WheelUnit::Page, (d.y, -d.x)),
                };
                let effective = if effective.0.abs() >= effective.1.abs() {
                    effective.0
                } else {
                    effective.1
                };
                let suppressed = self.wheel.is_suppressed(now_ms);
                if suppressed {
                    // Touch inertia is still arriving; keep the
                    // synthesized-pointer guard armed while it continues.
                    self.last_touch_at = Some(Instant::now());
                }
                let was_consumed = self.wheel.gesture_consumed();
                let (step, decision) = self.wheel.on_wheel_decision(unit, effective, now_ms);
                self.diag(format!(
                    "wheel-event unit={unit:?} delta=({:.2},{:.2}) effective={effective:.2} suppressed={suppressed} decision={decision:?} step={step:?}",
                    d.x, d.y
                ));
                if was_consumed && decision == core::WheelDecision::GestureRearmQuiet {
                    self.diag("gesture-quiet-lift".to_string());
                }
                if let Some(step) = step {
                    step_total += step;
                }
            }
        }
        if step_total != 0 {
            self.step(step_total);
        }
    }
}

impl App {
    fn touch_recent(&self) -> bool {
        self.touch.is_active()
            || self
                .last_touch_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(700))
    }

    fn apply_touch_action(&mut self, ctx: &egui::Context, action: TouchAction) {
        self.diag(format!("touch-action {action:?}"));
        match action {
            TouchAction::NextPage => {
                self.note_touch_page_turn();
                self.step(1);
            }
            TouchAction::PrevPage => {
                self.note_touch_page_turn();
                self.step(-1);
            }
            TouchAction::ToggleProgress => {
                if self.progress.toggle(Instant::now()) {
                    self.page_input = format!("{}", self.page + 1);
                } else {
                    ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("page-input")));
                }
            }
            TouchAction::ToggleFullscreen => self.apply_action(ctx, Action::Fullscreen),
            TouchAction::ContextMenu { x, y } => {
                self.touch_menu = Some((egui::pos2(x, y), Instant::now()));
            }
            TouchAction::Pan { dx, dy } => self.pan += egui::vec2(dx, dy),
        }
    }

    /// A touch gesture turned a page: lock out further touch/wheel
    /// page turns briefly so fragmented sequences and late inertia
    /// cannot turn another. Ignored turns are dropped, not queued.
    fn note_touch_page_turn(&mut self) {
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        self.wheel
            .note_page_lockout(now_ms, mezn_view::touch::PAGE_LOCKOUT_MS);
    }

    fn log_pointer_events(&mut self, ctx: &egui::Context) {
        if self.diag.is_none() {
            return;
        }
        let any_down = ctx.input(|i| i.pointer.any_down());
        for event in ctx.input(|i| i.events.clone()) {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => self.diag(format!(
                    "pointer-button {button:?} pressed={pressed} pos=({:.1},{:.1})",
                    pos.x, pos.y
                )),
                egui::Event::PointerMoved(pos) if any_down => {
                    self.diag(format!("pointer-move pos=({:.1},{:.1})", pos.x, pos.y))
                }
                _ => {}
            }
        }
    }

    fn handle_touch(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        let events: Vec<egui::Event> = ctx.input(|i| i.events.clone());
        let (overflow_x, overflow_y) = self.content_overflow_axes(rect);
        let tctx = TouchContext {
            overflow_x,
            overflow_y,
            right_to_left: self.settings.right_to_left,
            viewport_width: rect.width(),
        };
        for event in events {
            if let egui::Event::Touch { id, phase, pos, .. } = event {
                self.touch_mode = true;
                self.last_touch_at = Some(Instant::now());
                self.wheel.note_touch(now_ms);
                self.diag(format!(
                    "touch id={} phase={phase:?} pos=({:.1},{:.1}) overflow=({overflow_x},{overflow_y})",
                    id.0, pos.x, pos.y
                ));
                let phase = match phase {
                    egui::TouchPhase::Start => Phase::Start,
                    egui::TouchPhase::Move => Phase::Move,
                    egui::TouchPhase::End => Phase::End,
                    egui::TouchPhase::Cancel => Phase::Cancel,
                };
                // Touches on the progress overlay / menu are handled by
                // those widgets through synthesized pointer events.
                let on_overlay = self.progress.is_open() && pos.y > rect.max.y - 140.0;
                if on_overlay || self.touch_menu.is_some() {
                    if phase == Phase::Start {
                        self.touch.cancel();
                    }
                    continue;
                }
                let actions = self
                    .touch
                    .on_touch(id.0, phase, (pos.x, pos.y), now_ms, tctx);
                for action in actions {
                    self.apply_touch_action(ctx, action);
                }
                if self.touch.take_lockout_ignored() {
                    self.diag("swipe-ignored page-lockout".to_string());
                }
            }
        }
        if self.touch.is_active() {
            if let Some(action) = self.touch.poll(now_ms) {
                self.apply_touch_action(ctx, action);
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        // Pinch zoom and two-finger pan.
        if let Some(multi) = ctx.multi_touch() {
            self.touch_mode = true;
            self.last_touch_at = Some(Instant::now());
            self.wheel.note_touch(now_ms);
            self.diag(format!(
                "multi-touch n={} center=({:.1},{:.1}) zoom_delta={:.3} translation=({:.1},{:.1})",
                multi.num_touches,
                multi.center_pos.x,
                multi.center_pos.y,
                multi.zoom_delta,
                multi.translation_delta.x,
                multi.translation_delta.y
            ));
            self.touch.cancel();
            if multi.zoom_delta != 1.0 {
                let old = if self.zoom_mode == ZoomMode::Custom {
                    self.settings.custom_scale
                } else {
                    self.last_scale
                };
                let new = (old * multi.zoom_delta).clamp(0.01, 64.0);
                let rel = multi.center_pos - rect.center() - self.pan;
                self.pan += rel * (1.0 - new / old.max(0.0001));
                self.settings.custom_scale = new;
                self.zoom_mode = ZoomMode::Custom;
                self.save_dirty = true;
            }
            self.pan += multi.translation_delta;
        }
    }

    fn touch_menu_overlay(&mut self, ctx: &egui::Context) -> Option<Action> {
        let (pos, opened_at) = self.touch_menu?;
        let mut action = None;
        let area = egui::Area::new(egui::Id::unique("touch-menu"))
            .fixed_pos(pos)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(220.0);
                    action = self.context_menu(ui);
                });
            });
        if action.is_some() {
            self.touch_menu = None;
            return action;
        }
        // Tap outside closes (ignore the release that followed long-press).
        if opened_at.elapsed() > Duration::from_millis(400)
            && ctx.input(|i| i.pointer.primary_clicked())
            && let Some(p) = ctx.input(|i| i.pointer.interact_pos())
            && !area.response.rect.contains(p)
        {
            self.touch_menu = None;
        }
        None
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        sysmenu::install(_frame);
        let ctx = ui.ctx().clone();
        self.poll_decoded();
        self.prefetch(&ctx);

        if let Some(fs) = ctx.input(|i| i.viewport().fullscreen) {
            self.fullscreen = fs;
        }
        if !self.fullscreen
            && let Some(inner) = ctx.input(|i| i.viewport().inner_rect)
        {
            // The auto-adapted size is not the user's manual size; only
            // remember sizes that differ from the last adaptation.
            let is_adapted = self.adapted_size.is_some_and(|[w, h]| {
                (inner.width() - w).abs() < 2.0 && (inner.height() - h).abs() < 2.0
            });
            if !is_adapted {
                let size = [inner.width(), inner.height()];
                let pos = [inner.min.x, inner.min.y];
                let changed = self.settings.window_size != Some(size)
                    || self.settings.window_pos != Some(pos);
                self.settings.window_size = Some(size);
                self.settings.window_pos = Some(pos);
                if changed && self.geometry_save_at.is_none() {
                    // Persist soon after the drag settles, not on
                    // every frame of it; on_exit also saves.
                    self.geometry_save_at = Some(Instant::now() + Duration::from_millis(800));
                }
            }
        }
        if let Some(at) = self.geometry_save_at
            && Instant::now() >= at
        {
            self.geometry_save_at = None;
            self.save_dirty = true;
        }
        self.try_adapt_window(&ctx, _frame);
        self.try_restore_default_window(&ctx, _frame);

        // Timers.
        if self.auto
            && let Some(deadline) = self.auto_deadline
        {
            if Instant::now() >= deadline {
                self.step(1);
            } else {
                ctx.request_repaint_after(deadline - Instant::now());
            }
        }
        if self.progress.expire(Instant::now()) {
            ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("page-input")));
        } else if let Some(deadline) = self.progress.deadline() {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(path) = dropped.into_iter().next() {
            self.open(path);
        }

        self.log_pointer_events(&ctx);
        self.handle_keys(&ctx);
        let screen = ui.max_rect();
        self.handle_touch(&ctx, screen);
        let touch_recent = self.touch_recent();

        let mut action: Option<Action> = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let rect = ui.max_rect();
                let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());

                // Always run: the wheel pager itself discards events
                // synthesized from touch pans.
                self.handle_wheel(&ctx, rect, !touch_recent);

                // Edge resize zones on the borderless window. The
                // direction is captured at pointer-press: judging by
                // the position at drag-start breaks shrinking, since
                // dragging inward leaves the edge zone before the
                // drag threshold is crossed (enlarging outward stays
                // in the zone, which is why only shrinking failed).
                let pointer = ctx.input(|i| i.pointer.hover_pos());
                let (primary_pressed, primary_down, press_pos) = ctx.input(|i| {
                    (
                        i.pointer.primary_pressed(),
                        i.pointer.primary_down(),
                        i.pointer.interact_pos(),
                    )
                });
                if !primary_down {
                    self.edge_resize.on_release();
                } else if primary_pressed && !touch_recent && !self.fullscreen {
                    if let Some(pos) = press_pos.or(pointer) {
                        self.edge_resize.on_press(
                            (pos.x, pos.y),
                            (rect.min.x, rect.min.y),
                            (rect.max.x, rect.max.y),
                            EDGE,
                        );
                    }
                }
                let hover_dir = if !touch_recent && !self.fullscreen {
                    pointer.and_then(|pos| {
                        core::resize_dir_at(
                            (pos.x, pos.y),
                            (rect.min.x, rect.min.y),
                            (rect.max.x, rect.max.y),
                            EDGE,
                        )
                    })
                } else {
                    None
                };
                let resize_dir = self.edge_resize.pending().or(hover_dir);
                if let Some(dir) = resize_dir {
                    use egui::ResizeDirection as D;
                    let cursor = match dir {
                        core::ResizeDir::East | core::ResizeDir::West => {
                            egui::CursorIcon::ResizeHorizontal
                        }
                        core::ResizeDir::North | core::ResizeDir::South => {
                            egui::CursorIcon::ResizeVertical
                        }
                        core::ResizeDir::NorthWest | core::ResizeDir::SouthEast => {
                            egui::CursorIcon::ResizeNwSe
                        }
                        core::ResizeDir::NorthEast | core::ResizeDir::SouthWest => {
                            egui::CursorIcon::ResizeNeSw
                        }
                    };
                    ctx.set_cursor_icon(cursor);
                    if response.drag_started()
                        && let Some(dir) = self.edge_resize.on_drag_started()
                    {
                        let dir = match dir {
                            core::ResizeDir::North => D::North,
                            core::ResizeDir::South => D::South,
                            core::ResizeDir::East => D::East,
                            core::ResizeDir::West => D::West,
                            core::ResizeDir::NorthEast => D::NorthEast,
                            core::ResizeDir::NorthWest => D::NorthWest,
                            core::ResizeDir::SouthEast => D::SouthEast,
                            core::ResizeDir::SouthWest => D::SouthWest,
                        };
                        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
                    }
                }

                if !touch_recent && response.double_clicked() {
                    action = Some(Action::Fullscreen);
                } else if !touch_recent && resize_dir.is_none() && response.drag_started() {
                    if !self.content_overflows(rect) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                }
                if !touch_recent
                    && resize_dir.is_none()
                    && response.dragged()
                    && self.content_overflows(rect)
                {
                    self.pan += response.drag_delta();
                }

                self.draw_pages(ui, rect);

                if self.auto {
                    // Small non-interactive status pill, top-right.
                    let secs = self.settings.auto_interval_secs;
                    let label = if (secs - secs.round()).abs() < 0.01 {
                        format!("Auto Play - {secs:.0}s")
                    } else {
                        format!("Auto Play - {secs:.1}s")
                    };
                    let font = egui::FontId::proportional(13.0);
                    let galley = ui.painter().layout_no_wrap(
                        label,
                        font,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 220),
                    );
                    let pad = egui::vec2(10.0, 5.0);
                    let size = galley.size() + pad * 2.0;
                    let pill = egui::Rect::from_min_size(
                        egui::pos2(rect.max.x - size.x - 12.0, rect.min.y + 12.0),
                        size,
                    );
                    ui.painter().rect_filled(
                        pill,
                        size.y / 2.0,
                        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 140),
                    );
                    ui.painter()
                        .galley(pill.min + pad, galley, egui::Color32::WHITE);
                }

                if let Some((text, at)) = &self.status {
                    if at.elapsed() < Duration::from_secs(4) {
                        ui.painter().text(
                            egui::pos2(rect.center().x, rect.min.y + 28.0),
                            egui::Align2::CENTER_CENTER,
                            text,
                            egui::FontId::proportional(16.0),
                            egui::Color32::from_rgb(255, 170, 120),
                        );
                        ctx.request_repaint_after(Duration::from_millis(250));
                    }
                }

                let mut menu_action = None;
                if !touch_recent {
                    response.context_menu(|ui| {
                        menu_action = self.context_menu(ui);
                    });
                }
                if menu_action.is_some() {
                    action = menu_action;
                }
            });

        if self.progress.is_open() {
            self.progress_overlay(&ctx);
        }
        if let Some(menu_action) = self.touch_menu_overlay(&ctx) {
            action = Some(menu_action);
        }
        if let Some(action) = action {
            self.apply_action(&ctx, action);
        }
        if self.save_dirty {
            self.save_settings();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_settings();
    }
}

fn install_system_fonts(ctx: &egui::Context) {
    // No embedded fonts: load a system CJK font for the UI, with a
    // generic sans-serif as fallback.
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let cjk_families = [
        "Microsoft YaHei",
        "Microsoft YaHei UI",
        "Noto Sans CJK SC",
        "Noto Sans CJK",
        "Source Han Sans SC",
        "PingFang SC",
        "WenQuanYi Micro Hei",
        "Noto Sans SC",
    ];
    let mut fonts = egui::FontDefinitions::default();
    let mut loaded: Vec<String> = Vec::new();
    let queries: Vec<Vec<fontdb::Family<'_>>> = vec![
        cjk_families
            .iter()
            .map(|f| fontdb::Family::Name(f))
            .collect(),
        vec![fontdb::Family::SansSerif],
    ];
    for (i, families) in queries.iter().enumerate() {
        let query = fontdb::Query {
            families,
            ..fontdb::Query::default()
        };
        let Some(id) = db.query(&query) else { continue };
        let Some((data, index)) = db.with_face_data(id, |data, index| (data.to_vec(), index))
        else {
            continue;
        };
        let name = format!("system-{i}");
        let mut font_data = egui::FontData::from_owned(data);
        font_data.index = index;
        fonts.font_data.insert(name.clone(), font_data.into());
        loaded.push(name);
    }
    if loaded.is_empty() {
        return;
    }
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.insert(family, loaded.clone());
    }
    ctx.set_fonts(fonts);
}

const HELP: &str = "\
mezn-view — lightweight image and comic archive viewer

Usage:
  mezn-view [path]    Open an image, folder, or ZIP/CBZ archive
  mezn-view --help    Show this help
  mezn-view --version Show version

Formats: JPEG, PNG (incl. APNG), WebP, AVIF, JPEG XL, GIF, BMP, TGA,
and images inside ZIP/CBZ archives. Opening an image pages through
the images in its folder. All settings are in the right-click menu.
";

fn main() -> std::process::ExitCode {
    let mut initial: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        let text = arg.to_string_lossy();
        match &*text {
            "-h" | "--help" => {
                print!("{HELP}");
                return std::process::ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("mezn-view {}", env!("CARGO_PKG_VERSION"));
                return std::process::ExitCode::SUCCESS;
            }
            _ => initial = Some(PathBuf::from(arg)),
        }
    }

    let settings = config::load();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png")).ok();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("mezn-view")
        .with_decorations(false)
        .with_inner_size(
            settings
                .window_size
                .filter(|[w, h]| *w >= core::MIN_WINDOW_SIZE[0] && *h >= core::MIN_WINDOW_SIZE[1])
                .unwrap_or(core::DEFAULT_WINDOW_SIZE),
        )
        .with_min_inner_size(core::MIN_WINDOW_SIZE);
    if let Some(pos) = settings.window_pos {
        viewport = viewport.with_position(pos);
    }
    if settings.always_on_top {
        viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnTop);
    }
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    match eframe::run_native(
        "mezn-view",
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            sysmenu::install(cc);
            install_system_fonts(&cc.egui_ctx);
            Ok(Box::new(App::new(initial)))
        }),
    ) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("failed to start window: {e}");
            std::process::ExitCode::from(1)
        }
    }
}
