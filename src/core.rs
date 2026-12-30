//! Pure logic: ordering, spreads, zoom geometry, border trimming.

use std::cmp::Ordering;

pub const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "webp", "avif", "jxl", "gif", "bmp", "dib", "tga",
];
pub const ARCHIVE_EXTS: &[&str] = &["zip", "cbz"];

/// Default window inner size (logical px) when no size is remembered,
/// and the size "restore default size" returns to.
pub const DEFAULT_WINDOW_SIZE: [f32; 2] = [1100.0, 800.0];
/// Smallest the window can be shrunk to (logical px).
pub const MIN_WINDOW_SIZE: [f32; 2] = [320.0, 240.0];

/// Top-left position (logical px) that centers a window of `size`
/// on `center` (the work-area center).
pub fn centered_window_pos(center: (f32, f32), size: [f32; 2]) -> [f32; 2] {
    [center.0 - size[0] / 2.0, center.1 - size[1] / 2.0]
}

/// Which window edge or corner a borderless-window resize drag
/// grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeDir {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

/// Resize direction for a pointer at `pos` inside a window spanning
/// `min`..=`max` (logical px), with an `edge`-wide grab zone.
/// None away from the edges.
pub fn resize_dir_at(
    pos: (f32, f32),
    min: (f32, f32),
    max: (f32, f32),
    edge: f32,
) -> Option<ResizeDir> {
    let (l, r) = (pos.0 - min.0 < edge, max.0 - pos.0 < edge);
    let (t, b) = (pos.1 - min.1 < edge, max.1 - pos.1 < edge);
    use ResizeDir as D;
    match (l, r, t, b) {
        (true, _, true, _) => Some(D::NorthWest),
        (_, true, true, _) => Some(D::NorthEast),
        (true, _, _, true) => Some(D::SouthWest),
        (_, true, _, true) => Some(D::SouthEast),
        (true, ..) => Some(D::West),
        (_, true, ..) => Some(D::East),
        (_, _, true, _) => Some(D::North),
        (_, _, _, true) => Some(D::South),
        _ => None,
    }
}

/// Captures the resize direction when the pointer is pressed in an
/// edge zone, so the drag that follows is recognized as a resize
/// even after the pointer has moved out of the zone. Judging by the
/// pointer position at drag-start instead breaks shrinking: dragging
/// inward (to shrink) leaves the edge zone before the drag threshold
/// is crossed, so the gesture was misread as a window move or pan,
/// while dragging outward (to enlarge) stays in the zone and worked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EdgeResizeCapture {
    pending: Option<ResizeDir>,
}

impl EdgeResizeCapture {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a pointer press; returns the captured direction.
    pub fn on_press(
        &mut self,
        pos: (f32, f32),
        min: (f32, f32),
        max: (f32, f32),
        edge: f32,
    ) -> Option<ResizeDir> {
        self.pending = resize_dir_at(pos, min, max, edge);
        self.pending
    }

    /// Direction for a drag that just started: the one captured at
    /// press time, wherever the pointer has moved since.
    pub fn on_drag_started(&self) -> Option<ResizeDir> {
        self.pending
    }

    pub fn on_release(&mut self) {
        self.pending = None;
    }

    pub fn pending(&self) -> Option<ResizeDir> {
        self.pending
    }
}

pub fn ext_of(name: &str) -> String {
    name.rsplit('.')
        .next()
        .filter(|_| name.contains('.'))
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn is_image_name(name: &str) -> bool {
    IMAGE_EXTS.contains(&ext_of(name).as_str())
}

pub fn is_archive_name(name: &str) -> bool {
    ARCHIVE_EXTS.contains(&ext_of(name).as_str())
}

/// Natural, case-insensitive ordering: digit runs compare numerically,
/// path segments compare one by one.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();
    loop {
        match (ia.peek(), ib.peek()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(&ca), Some(&cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let na = take_number(&mut ia);
                    let nb = take_number(&mut ib);
                    // Compare by stripped length, then lexicographically.
                    let sa = na.trim_start_matches('0');
                    let sb = nb.trim_start_matches('0');
                    let ord = sa.len().cmp(&sb.len()).then_with(|| sa.cmp(sb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    // Equal values: fewer leading zeros first, but keep
                    // scanning so a later difference wins.
                    let zeros = (na.len() - sa.len()).cmp(&(nb.len() - sb.len()));
                    if zeros != Ordering::Equal {
                        // Remember only as a tiebreak via recursion on rest.
                        let rest_a: String = ia.collect();
                        let rest_b: String = ib.collect();
                        return natural_cmp(&rest_a, &rest_b).then(zeros);
                    }
                } else {
                    let la = ca.to_lowercase().next().unwrap_or(ca);
                    let lb = cb.to_lowercase().next().unwrap_or(cb);
                    match la.cmp(&lb) {
                        Ordering::Equal => {
                            ia.next();
                            ib.next();
                        }
                        ord => return ord,
                    }
                }
            }
        }
    }
}

fn take_number(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek() {
        if c.is_ascii_digit() {
            s.push(*c);
            it.next();
        } else {
            break;
        }
    }
    s
}

/// Group page indices into spreads. In double mode the first page (cover)
/// stands alone, wide pages stand alone, the rest pair up.
pub fn spreads(total: usize, double: bool, is_wide: impl Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    if total == 0 {
        return out;
    }
    if !double {
        return (0..total).map(|i| vec![i]).collect();
    }
    let mut i = 0;
    while i < total {
        if i == 0 || is_wide(i) {
            out.push(vec![i]);
            i += 1;
        } else if i + 1 < total && !is_wide(i + 1) {
            out.push(vec![i, i + 1]);
            i += 2;
        } else {
            out.push(vec![i]);
            i += 1;
        }
    }
    out
}

/// Index of the spread containing `page`.
pub fn spread_index(spreads: &[Vec<usize>], page: usize) -> usize {
    spreads.iter().position(|s| s.contains(&page)).unwrap_or(0)
}

/// Step a spread index with optional wrap-around. Returns None when
/// clamped at an end with looping off.
pub fn step_spread(current: usize, count: usize, delta: i64, loop_on: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let next = current as i64 + delta;
    if (0..count as i64).contains(&next) {
        Some(next as usize)
    } else if loop_on {
        Some(next.rem_euclid(count as i64) as usize)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomMode {
    FitPage,
    ActualSize,
    FitWidth,
    FitContent,
    Custom,
}

/// Scale (displayed logical px per image px) for a spread of `content`
/// image pixels inside `viewport` logical px. `pixels_per_point` converts
/// logical to physical px. `trimmed` is the content bounding box size used
/// by FitContent (falls back to `content`). FitPage does not upscale
/// beyond 100% (one image px per physical px) unless `fit_upscale` is set.
pub fn zoom_scale(
    mode: ZoomMode,
    content: (f32, f32),
    trimmed: Option<(f32, f32)>,
    viewport: (f32, f32),
    pixels_per_point: f32,
    custom: f32,
    fit_upscale: bool,
) -> f32 {
    let (cw, ch) = (content.0.max(1.0), content.1.max(1.0));
    let (vw, vh) = (viewport.0.max(1.0), viewport.1.max(1.0));
    let native = 1.0 / pixels_per_point.max(0.1);
    match mode {
        ZoomMode::FitPage => {
            let fit = (vw / cw).min(vh / ch);
            if fit_upscale { fit } else { fit.min(native) }
        }
        ZoomMode::FitWidth => vw / cw,
        ZoomMode::ActualSize => native,
        ZoomMode::FitContent => {
            let (tw, th) = trimmed.unwrap_or(content);
            (vw / tw.max(1.0)).min(vh / th.max(1.0))
        }
        ZoomMode::Custom => custom.clamp(0.01, 64.0),
    }
}

/// Zoom mode to use when a new document opens: always fit-page.
/// Zoom modes are per-document state, never a persisted preference:
/// actual size, fit width/content, and custom zoom are for inspecting
/// the current document, and the next document starts fitted again
/// (small images at native size, large ones shrunk to fit).
pub fn zoom_on_new_document(_mode: ZoomMode) -> ZoomMode {
    ZoomMode::FitPage
}

/// Window inner size (logical px) adapted to `content_px` image pixels:
/// native size (100%, one image px per physical px) when that fits the
/// work area, otherwise scaled down to fit within 92% of it, preserving
/// aspect. Never below `min_size` unless the work area itself is smaller.
pub fn adapt_window_size(
    content_px: (f32, f32),
    pixels_per_point: f32,
    work_area: (f32, f32),
    min_size: (f32, f32),
) -> (f32, f32) {
    let ppp = pixels_per_point.max(0.1);
    let native = ((content_px.0.max(1.0)) / ppp, (content_px.1.max(1.0)) / ppp);
    let max = (work_area.0.max(1.0) * 0.92, work_area.1.max(1.0) * 0.92);
    let scale = (max.0 / native.0).min(max.1 / native.1).min(1.0);
    let size = (native.0 * scale, native.1 * scale);
    (
        size.0.clamp(min_size.0.min(max.0), max.0),
        size.1.clamp(min_size.1.min(max.1), max.1),
    )
}

/// Remaining fraction after `current` (1-based) of `total` pages.
pub fn remaining_fraction(current: usize, total: usize) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let current = current.clamp(1, total);
    (total - current) as f32 / total as f32
}

/// Bounding box (x, y, w, h) of content differing from the corner color.
/// Returns None when the whole image is uniform.
pub fn trim_bbox(
    rgba: &[u8],
    width: u32,
    height: u32,
    threshold: u8,
) -> Option<(u32, u32, u32, u32)> {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return None;
    }
    let px = |x: u32, y: u32| -> &[u8] {
        let i = (y as usize * width as usize + x as usize) * 4;
        &rgba[i..i + 4]
    };
    // Background: majority of the four corners (first corner wins ties).
    let corners = [
        px(0, 0),
        px(width - 1, 0),
        px(0, height - 1),
        px(width - 1, height - 1),
    ];
    let bg = corners[0];
    let differs = |p: &[u8]| -> bool {
        (0..3).any(|c| p[c].abs_diff(bg[c]) > threshold) || p[3].abs_diff(bg[3]) > threshold
    };
    let row_has = |y: u32| (0..width).any(|x| differs(px(x, y)));
    let col_has = |x: u32, y0: u32, y1: u32| (y0..=y1).any(|y| differs(px(x, y)));

    let top = (0..height).find(|&y| row_has(y))?;
    let bottom = (0..height).rev().find(|&y| row_has(y))?;
    let left = (0..width).find(|&x| col_has(x, top, bottom))?;
    let right = (0..width).rev().find(|&x| col_has(x, top, bottom))?;
    Some((left, top, right - left + 1, bottom - top + 1))
}

/// Unit of a raw wheel delta, mirroring the windowing layer's units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelUnit {
    /// Lines. A physical wheel notch reports a delta of about 1.0
    /// line; high-resolution wheels and precision touchpads report
    /// fractions of a line per event.
    Line,
    /// Points/pixels, reported by some touchpads and platforms.
    Point,
    /// Whole pages.
    Page,
}

/// Mouse-wheel page turning, classified by delta shape.
///
/// Discrete notch events (line |delta| >= 0.9, or page units) are a
/// genuine mouse wheel: one notch turns one page immediately, and a
/// fast spin — many notch events, or one coalesced multi-notch
/// event — pages proportionally fast, with no burst cap and no
/// cooldown between notches.
///
/// Fractional events (line |delta| < 0.9, or point units) are a
/// gesture stream: a precision touchpad, or a touchscreen whose
/// swipes the OS translates into fractional wheel deltas with a long
/// sparse inertia tail. One gesture turns exactly one page: deltas
/// accumulate (point deltas normalized at `POINTS_PER_PAGE` points
/// per line) until they reach `GESTURE_THRESHOLD`, one page turns,
/// and the gesture is consumed. The stream has no touch-down/up
/// boundaries, so re-arming reads the delta profile: a flick head
/// carries large deltas while its inertia tail decays to small
/// sparse ones. Once decay is observed (several consecutive deltas
/// at tail level), a sudden large delta is a new flick's head and
/// re-arms immediately, as does a direction reversal (inertia
/// never reverses). A quiet gap of `GESTURE_QUIET_MS` also
/// re-arms. Large deltas before any decay are still the same
/// flick's head and stay suppressed, so one flick turns one page
/// while rapid repeated flicks each turn theirs. A discrete
/// notch arriving during gesture suppression is mouse input: it
/// pages normally and clears the gesture state.
///
/// Separately, devices that deliver real touch events can make the
/// OS synthesize wheel events from a touch pan. Those are suppressed
/// quiet-period style after touch activity (`note_touch` /
/// `note_page_lockout`): discarded deltas extend the suppression, so
/// the stream cannot outlive a fixed window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelPager {
    /// Accumulated fractional delta, in line-equivalents.
    gesture_acc: f32,
    /// The current gesture already turned its one page.
    gesture_consumed: bool,
    /// Fractional events suppressed since the gesture was consumed.
    gesture_suppressed: u32,
    /// Sign of the consumed gesture's deltas (+1 / -1 / 0).
    gesture_dir: i8,
    /// When the consumed gesture turned its page.
    gesture_consumed_ms: u64,
    /// Consecutive suppressed deltas at inertia-tail level.
    tail_small_streak: u32,
    /// Decay to tail level has been observed since consumption.
    gesture_tail: bool,
    last_fractional_ms: Option<u64>,
    suppress_until_ms: u64,
}

/// How one wheel event was classified; used for input diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelDecision {
    /// Discrete mouse-wheel notch (or page unit).
    Discrete,
    /// First fractional event of a new gesture.
    GestureStart,
    /// Fractional event accumulating toward the threshold.
    GestureAccumulating,
    /// Fractional gesture reached the threshold and turned its page.
    GesturePage,
    /// Fractional event suppressed because the gesture already
    /// turned its page; carries the suppressed count so far.
    GestureSuppressed(u32),
    /// New gesture re-armed by a head-sized delta after the
    /// previous gesture's deltas decayed to tail level.
    GestureRearmProfileSpike,
    /// New gesture re-armed by a direction reversal.
    GestureRearmReversal,
    /// New gesture re-armed after a quiet gap.
    GestureRearmQuiet,
    /// Discarded by touch-activity suppression.
    TouchSuppressed,
}

impl WheelPager {
    /// Point deltas per line-equivalent of gesture accumulation.
    pub const POINTS_PER_PAGE: f32 = 45.0;
    /// Accumulated line-equivalents that turn a gesture's one page.
    pub const GESTURE_THRESHOLD: f32 = 0.9;
    /// Silence after which a consumed fractional gesture re-arms.
    /// Inertia-tail events in the field arrive up to ~200ms apart,
    /// so this keeps a margin above that.
    pub const GESTURE_QUIET_MS: u64 = 280;
    /// Delta at or below this (line-equivalents) is inertia-tail
    /// level; flick heads run 0.25-0.58, tails 0.08-0.17.
    pub const TAIL_MAX_DELTA: f32 = 0.17;
    /// Consecutive tail-level deltas that count as observed decay.
    pub const TAIL_STREAK: u32 = 3;
    /// Delta at or above this after observed decay is a new
    /// flick's head, not the old flick's tail.
    pub const SPIKE_MIN_DELTA: f32 = 0.30;
    /// Smallest opposite-direction delta that re-arms as a
    /// reversal; below this it is treated as tail noise.
    pub const REVERSAL_MIN_DELTA: f32 = 0.17;
    /// Earliest a profile spike may re-arm after the page turned.
    /// A physical re-flick cannot produce a head this fast; this
    /// only guards against a tail bump right after consumption.
    pub const SPIKE_MIN_AGE_MS: u64 = 150;
    /// Silence required before wheel turns are accepted again
    /// after touch activity.
    pub const QUIET_MS: u64 = 500;
    /// Sanity bound for a single discrete event; real hardware
    /// never reaches it.
    pub const MAX_PAGES_PER_EVENT: i64 = 100;

    pub fn new() -> Self {
        Self::default()
    }

    fn clear_gesture(&mut self) {
        self.gesture_acc = 0.0;
        self.gesture_consumed = false;
        self.gesture_suppressed = 0;
        self.gesture_dir = 0;
        self.tail_small_streak = 0;
        self.gesture_tail = false;
        self.last_fractional_ms = None;
    }

    /// Record touch activity; synthesized wheel events are ignored
    /// until a quiet period of `QUIET_MS` has passed with no touch
    /// or wheel input.
    pub fn note_touch(&mut self, now_ms: u64) {
        self.suppress_until_ms = self
            .suppress_until_ms
            .max(now_ms.saturating_add(Self::QUIET_MS));
        self.clear_gesture();
    }

    /// Suppress wheel page turns for `duration_ms` from `now_ms`
    /// (used after a touch swipe turns a page, so late inertia or a
    /// fragmented second sequence cannot turn another). Discarded
    /// deltas during the lockout extend quiet-period suppression via
    /// `on_wheel`, which only ever makes the touch-side guard
    /// stricter, never the genuine-wheel path slower once input
    /// goes quiet.
    pub fn note_page_lockout(&mut self, now_ms: u64, duration_ms: u64) {
        self.suppress_until_ms = self
            .suppress_until_ms
            .max(now_ms.saturating_add(duration_ms));
        self.clear_gesture();
    }

    pub fn is_suppressed(&self, now_ms: u64) -> bool {
        now_ms < self.suppress_until_ms
    }

    /// Whether a fractional gesture has turned its page and is
    /// suppressing the rest of its stream until a quiet gap.
    pub fn gesture_consumed(&self) -> bool {
        self.gesture_consumed
    }

    /// Feed one raw wheel event. `delta` is the dominant-axis delta
    /// (positive = wheel up = previous page). Returns the page step
    /// to apply, if any; the magnitude exceeds one only for discrete
    /// multi-notch events.
    pub fn on_wheel(&mut self, unit: WheelUnit, delta: f32, now_ms: u64) -> Option<i64> {
        self.on_wheel_decision(unit, delta, now_ms).0
    }

    /// Like `on_wheel`, also reporting the classification decision.
    pub fn on_wheel_decision(
        &mut self,
        unit: WheelUnit,
        delta: f32,
        now_ms: u64,
    ) -> (Option<i64>, WheelDecision) {
        if delta == 0.0 {
            return (None, WheelDecision::GestureAccumulating);
        }
        if self.is_suppressed(now_ms) {
            // Likely touch inertia: discard the delta and extend the
            // suppression, so the stream cannot outlive a fixed
            // window and start turning pages mid-flick.
            self.suppress_until_ms = now_ms.saturating_add(Self::QUIET_MS);
            self.clear_gesture();
            return (None, WheelDecision::TouchSuppressed);
        }
        let discrete = match unit {
            WheelUnit::Line => delta.abs() >= 0.9,
            WheelUnit::Point => false,
            WheelUnit::Page => true,
        };
        if discrete {
            // Genuine mouse wheel. Also clears any gesture state, so
            // a notch during gesture suppression pages normally.
            self.clear_gesture();
            let pages = match unit {
                WheelUnit::Page => {
                    let whole = delta.round() as i64;
                    if whole == 0 {
                        delta.signum() as i64
                    } else {
                        whole
                    }
                }
                _ => delta.round() as i64,
            }
            .clamp(-Self::MAX_PAGES_PER_EVENT, Self::MAX_PAGES_PER_EVENT);
            // Positive delta is wheel up: previous page.
            return (Some(-pages), WheelDecision::Discrete);
        }
        // Fractional gesture stream, normalized to line-equivalents.
        let normalized = match unit {
            WheelUnit::Point => delta / Self::POINTS_PER_PAGE,
            _ => delta,
        };
        let gap = self
            .last_fractional_ms
            .map(|last| now_ms.saturating_sub(last));
        let mut decision = WheelDecision::GestureAccumulating;
        match gap {
            None => decision = WheelDecision::GestureStart,
            Some(g) if g >= Self::GESTURE_QUIET_MS => {
                // Quiet gap: previous gesture (consumed or not) is
                // over; this event starts a new one.
                decision = if self.gesture_consumed {
                    WheelDecision::GestureRearmQuiet
                } else {
                    WheelDecision::GestureStart
                };
                self.gesture_acc = 0.0;
                self.gesture_consumed = false;
                self.gesture_suppressed = 0;
                self.gesture_dir = 0;
                self.tail_small_streak = 0;
                self.gesture_tail = false;
            }
            _ => {}
        }
        self.last_fractional_ms = Some(now_ms);
        if self.gesture_consumed {
            let dir = if normalized > 0.0 { 1 } else { -1 };
            let age = now_ms.saturating_sub(self.gesture_consumed_ms);
            let reversal = dir != self.gesture_dir && normalized.abs() >= Self::REVERSAL_MIN_DELTA;
            let spike = dir == self.gesture_dir
                && self.gesture_tail
                && normalized.abs() >= Self::SPIKE_MIN_DELTA
                && age >= Self::SPIKE_MIN_AGE_MS;
            if reversal || spike {
                // A new physical flick: start its gesture with this
                // delta included, without waiting for quiet.
                self.gesture_consumed = false;
                self.gesture_suppressed = 0;
                self.gesture_dir = 0;
                self.tail_small_streak = 0;
                self.gesture_tail = false;
                self.gesture_acc = 0.0;
                decision = if reversal {
                    WheelDecision::GestureRearmReversal
                } else {
                    WheelDecision::GestureRearmProfileSpike
                };
            } else {
                // Still the consumed gesture: track decay toward
                // tail level so a later head spike can re-arm.
                if normalized.abs() <= Self::TAIL_MAX_DELTA {
                    self.tail_small_streak += 1;
                    if self.tail_small_streak >= Self::TAIL_STREAK {
                        self.gesture_tail = true;
                    }
                } else {
                    self.tail_small_streak = 0;
                }
                self.gesture_suppressed += 1;
                return (
                    None,
                    WheelDecision::GestureSuppressed(self.gesture_suppressed),
                );
            }
        }
        // Direction reversal before the threshold resets accumulation.
        if self.gesture_acc != 0.0 && (self.gesture_acc > 0.0) != (normalized > 0.0) {
            self.gesture_acc = 0.0;
            if decision == WheelDecision::GestureAccumulating {
                decision = WheelDecision::GestureStart;
            }
        }
        self.gesture_acc += normalized;
        if self.gesture_acc.abs() >= Self::GESTURE_THRESHOLD {
            let step = if self.gesture_acc > 0.0 { -1 } else { 1 };
            self.gesture_dir = if self.gesture_acc > 0.0 { 1 } else { -1 };
            self.gesture_acc = 0.0;
            self.gesture_consumed = true;
            self.gesture_consumed_ms = now_ms;
            self.gesture_suppressed = 0;
            self.tail_small_streak = 0;
            self.gesture_tail = false;
            (Some(step), WheelDecision::GesturePage)
        } else {
            (None, decision)
        }
    }
}

/// Idle auto-hide state for the progress overlay.
///
/// The countdown restarts only on explicit interaction (typing in the page
/// input, clicking or dragging the overlay). Holding keyboard focus, page
/// turns, and rendering frames do not count as interaction, so an open
/// overlay always hides itself after the idle interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayTimer {
    deadline: Option<std::time::Instant>,
}

impl OverlayTimer {
    pub const IDLE: std::time::Duration = std::time::Duration::from_secs(3);

    pub fn new() -> Self {
        Self { deadline: None }
    }

    pub fn is_open(&self) -> bool {
        self.deadline.is_some()
    }

    pub fn open(&mut self, now: std::time::Instant) {
        self.deadline = Some(now + Self::IDLE);
    }

    pub fn close(&mut self) {
        self.deadline = None;
    }

    /// Toggle visibility; returns the new open state.
    pub fn toggle(&mut self, now: std::time::Instant) -> bool {
        if self.is_open() {
            self.close();
            false
        } else {
            self.open(now);
            true
        }
    }

    /// Restart the countdown after an actual interaction. No-op when closed.
    pub fn interact(&mut self, now: std::time::Instant) {
        if self.is_open() {
            self.deadline = Some(now + Self::IDLE);
        }
    }

    pub fn deadline(&self) -> Option<std::time::Instant> {
        self.deadline
    }

    /// Close the overlay if the idle interval has elapsed; returns true
    /// exactly once, on the frame it expires.
    pub fn expire(&mut self, now: std::time::Instant) -> bool {
        if self.deadline.is_some_and(|d| now >= d) {
            self.close();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec![
            "p10.jpg",
            "p2.jpg",
            "P1.jpg",
            "p02a.jpg",
            "p2a.jpg",
            "a/p3.jpg",
            "a/p20.jpg",
        ];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            vec![
                "a/p3.jpg",
                "a/p20.jpg",
                "P1.jpg",
                "p2.jpg",
                "p2a.jpg",
                "p02a.jpg",
                "p10.jpg"
            ]
        );
        assert_eq!(natural_cmp("x", "x"), Ordering::Equal);
        assert_eq!(natural_cmp("第2页", "第10页"), Ordering::Less);
    }

    #[test]
    fn spread_rules() {
        // Single mode.
        assert_eq!(
            spreads(3, false, |_| false),
            vec![vec![0], vec![1], vec![2]]
        );
        // Double: cover alone, then pairs, odd tail alone.
        assert_eq!(
            spreads(6, true, |_| false),
            vec![vec![0], vec![1, 2], vec![3, 4], vec![5]]
        );
        // Wide page (index 3) stands alone and breaks pairing.
        assert_eq!(
            spreads(6, true, |i| i == 3),
            vec![vec![0], vec![1, 2], vec![3], vec![4, 5]]
        );
        // Wide page right after cover.
        assert_eq!(
            spreads(4, true, |i| i == 1),
            vec![vec![0], vec![1], vec![2, 3]]
        );
        assert!(spreads(0, true, |_| false).is_empty());
        assert_eq!(spread_index(&spreads(6, true, |_| false), 4), 2);
    }

    #[test]
    fn spread_stepping_and_loop() {
        assert_eq!(step_spread(0, 5, 1, true), Some(1));
        assert_eq!(step_spread(4, 5, 1, true), Some(0));
        assert_eq!(step_spread(0, 5, -1, true), Some(4));
        assert_eq!(step_spread(4, 5, 1, false), None);
        assert_eq!(step_spread(0, 5, -1, false), None);
        assert_eq!(step_spread(0, 0, 1, true), None);
    }

    #[test]
    fn zoom_math() {
        // Fit page: height-limited.
        assert_eq!(
            zoom_scale(
                ZoomMode::FitPage,
                (1000.0, 2000.0),
                None,
                (500.0, 500.0),
                1.0,
                1.0,
                false
            ),
            0.25
        );
        // Fit page does not upscale a small image beyond 100% by
        // default; the toggle lets it fill the viewport.
        assert_eq!(
            zoom_scale(
                ZoomMode::FitPage,
                (200.0, 100.0),
                None,
                (1000.0, 1000.0),
                1.0,
                1.0,
                false
            ),
            1.0
        );
        assert_eq!(
            zoom_scale(
                ZoomMode::FitPage,
                (200.0, 100.0),
                None,
                (1000.0, 1000.0),
                1.0,
                1.0,
                true
            ),
            5.0
        );
        // At 200% display scaling, 100% is 0.5 logical px per image px.
        assert_eq!(
            zoom_scale(
                ZoomMode::FitPage,
                (200.0, 100.0),
                None,
                (1000.0, 1000.0),
                2.0,
                1.0,
                false
            ),
            0.5
        );
        // Fit width ignores height.
        assert_eq!(
            zoom_scale(
                ZoomMode::FitWidth,
                (1000.0, 2000.0),
                None,
                (500.0, 500.0),
                1.0,
                1.0,
                false
            ),
            0.5
        );
        // Actual size at 200% display scaling.
        assert_eq!(
            zoom_scale(
                ZoomMode::ActualSize,
                (1000.0, 2000.0),
                None,
                (500.0, 500.0),
                2.0,
                1.0,
                false
            ),
            0.5
        );
        // Fit content uses trimmed box.
        assert_eq!(
            zoom_scale(
                ZoomMode::FitContent,
                (1000.0, 2000.0),
                Some((500.0, 1000.0)),
                (500.0, 500.0),
                1.0,
                1.0,
                false
            ),
            0.5
        );
    }

    #[test]
    fn zoom_reset_on_new_document() {
        // Every document opens in fit-page, whatever mode the previous
        // document was left in (actual size included).
        for mode in [
            ZoomMode::FitPage,
            ZoomMode::ActualSize,
            ZoomMode::FitWidth,
            ZoomMode::FitContent,
            ZoomMode::Custom,
        ] {
            assert_eq!(zoom_on_new_document(mode), ZoomMode::FitPage);
        }
    }

    #[test]
    fn smart_fit_on_open() {
        // Opening state is fit-page without upscale: a small image
        // shows at native size (100% = 1 logical px per image px at
        // 100% display scaling), a large one shrinks to fit.
        let viewport = (1280.0, 800.0);
        assert_eq!(
            zoom_scale(
                ZoomMode::FitPage,
                (640.0, 480.0),
                None,
                viewport,
                1.0,
                1.0,
                false
            ),
            1.0
        );
        let scale = zoom_scale(
            ZoomMode::FitPage,
            (3000.0, 4000.0),
            None,
            viewport,
            1.0,
            1.0,
            false,
        );
        assert_eq!(scale, 0.2);
        assert!(3000.0 * scale <= viewport.0 && 4000.0 * scale <= viewport.1);
    }

    #[test]
    fn adapt_window_math() {
        let min = (320.0, 240.0);
        // Fits the work area at 100%: window is the image size.
        assert_eq!(
            adapt_window_size((800.0, 600.0), 1.0, (1920.0, 1080.0), min),
            (800.0, 600.0)
        );
        // Oversized: scaled down to 92% of the work area, aspect kept.
        let (w, h) = adapt_window_size((3000.0, 4000.0), 1.0, (1920.0, 1080.0), min);
        assert!((h - 1080.0 * 0.92).abs() < 0.01);
        assert!((w / h - 0.75).abs() < 0.001);
        // Wide image: width-limited.
        let (w, h) = adapt_window_size((4000.0, 1000.0), 1.0, (1920.0, 1080.0), min);
        assert!((w - 1920.0 * 0.92).abs() < 0.01);
        assert!((w / h - 4.0).abs() < 0.001);
        // Double-page spread content adapts as one unit.
        let (w, h) = adapt_window_size((2000.0, 1500.0), 1.0, (1920.0, 1080.0), min);
        assert!(w <= 1920.0 * 0.92 && h <= 1080.0 * 0.92);
        assert!((w / h - 2000.0 / 1500.0).abs() < 0.001);
        // 200% scaling: native logical size halves.
        assert_eq!(
            adapt_window_size((1600.0, 1200.0), 2.0, (1920.0, 1080.0), min),
            (800.0, 600.0)
        );
        // Tiny image: minimum window size wins.
        assert_eq!(
            adapt_window_size((100.0, 50.0), 1.0, (1920.0, 1080.0), min),
            min
        );
        // Work area smaller than the minimum: stay inside it.
        let (w, h) = adapt_window_size((800.0, 600.0), 1.0, (300.0, 200.0), min);
        assert!(w <= 300.0 * 0.92 && h <= 200.0 * 0.92);
    }

    #[test]
    fn remaining() {
        assert_eq!(remaining_fraction(1, 100), 0.99);
        assert_eq!(remaining_fraction(100, 100), 0.0);
        assert_eq!(remaining_fraction(1, 1), 0.0);
        assert_eq!(remaining_fraction(0, 0), 0.0);
    }

    #[test]
    fn trim() {
        // 10x8 white image with a black 4x3 block at (3,2).
        let (w, h) = (10u32, 8u32);
        let mut img = vec![255u8; (w * h * 4) as usize];
        for y in 2..5 {
            for x in 3..7 {
                let i = ((y * w + x) * 4) as usize;
                img[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
        assert_eq!(trim_bbox(&img, w, h, 12), Some((3, 2, 4, 3)));
        // Uniform image: no content box.
        let flat = vec![200u8; (w * h * 4) as usize];
        assert_eq!(trim_bbox(&flat, w, h, 12), None);
    }

    #[test]
    fn overlay_auto_hides_when_idle() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut timer = OverlayTimer::new();
        assert!(!timer.is_open());
        assert!(!timer.expire(t0 + Duration::from_secs(60)));

        assert!(timer.toggle(t0));
        assert!(timer.is_open());
        // Just before the deadline: still open. At the deadline: expires
        // exactly once, even though nothing interacted with it.
        assert!(!timer.expire(t0 + OverlayTimer::IDLE - Duration::from_millis(1)));
        assert!(timer.is_open());
        assert!(timer.expire(t0 + OverlayTimer::IDLE));
        assert!(!timer.is_open());
        assert!(!timer.expire(t0 + OverlayTimer::IDLE + Duration::from_secs(1)));
    }

    #[test]
    fn overlay_interaction_restarts_countdown() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut timer = OverlayTimer::new();
        timer.open(t0);
        // Typing near the deadline pushes the hide time out by a full
        // interval from the interaction, not from the original open.
        let typed_at = t0 + Duration::from_millis(2_900);
        timer.interact(typed_at);
        assert!(!timer.expire(t0 + OverlayTimer::IDLE));
        assert!(!timer.expire(typed_at + OverlayTimer::IDLE - Duration::from_millis(1)));
        assert!(timer.expire(typed_at + OverlayTimer::IDLE));

        // Interaction while closed does not reopen it.
        timer.interact(typed_at + Duration::from_secs(10));
        assert!(!timer.is_open());

        // Toggle closes immediately regardless of the countdown.
        timer.open(t0);
        assert!(!timer.toggle(t0 + Duration::from_millis(100)));
        assert!(!timer.is_open());
        assert_eq!(timer.deadline(), None);
    }

    #[test]
    fn wheel_one_notch_one_page_immediately() {
        let mut pager = WheelPager::new();
        // One physical notch: a line delta of 1.0 turns one page in
        // the same event, no accumulation needed.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 0), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 120), Some(1));
        // Notch up goes back one page.
        assert_eq!(pager.on_wheel(WheelUnit::Line, 1.0, 240), Some(-1));
        // Slightly under/over a line still counts as one notch.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.95, 360), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.05, 480), Some(1));
    }

    #[test]
    fn wheel_fast_spin_pages_proportionally_no_cap() {
        let mut pager = WheelPager::new();
        // Five rapid notches = five pages, one per event, no cooldown.
        for i in 0..5 {
            assert_eq!(
                pager.on_wheel(WheelUnit::Line, -1.0, i * 30),
                Some(1),
                "notch {i}"
            );
        }
        // Continued fast spinning keeps paging past the old 10-page
        // burst cap: fifteen more notches, fifteen more pages.
        for i in 5..20 {
            assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, i * 30), Some(1));
        }
        // A coalesced multi-notch event pages proportionally.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -4.0, 700), Some(4));
        assert_eq!(pager.on_wheel(WheelUnit::Line, 2.6, 730), Some(-3));
        // Page-unit deltas page directly.
        assert_eq!(pager.on_wheel(WheelUnit::Page, -1.0, 800), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Page, -3.0, 830), Some(3));
    }

    #[test]
    fn wheel_fractional_lines_accumulate() {
        let mut pager = WheelPager::new();
        // Fractional stream (touchpad / translated touch swipe):
        // deltas accumulate to the threshold, then one page turns.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.25, 0), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.25, 40), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.25, 80), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.25, 120), Some(1));
        // The gesture is consumed: the rest of the stream, however
        // large, turns no second page.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.6, 160), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.6, 200), None);
        // After a quiet gap a new gesture can turn its page.
        assert_eq!(
            pager.on_wheel(WheelUnit::Line, -0.6, 200 + WheelPager::GESTURE_QUIET_MS),
            None
        );
        assert_eq!(
            pager.on_wheel(
                WheelUnit::Line,
                -0.6,
                200 + WheelPager::GESTURE_QUIET_MS + 40
            ),
            Some(1)
        );
    }

    #[test]
    fn wheel_points_accumulate() {
        let mut pager = WheelPager::new();
        let step = WheelPager::POINTS_PER_PAGE / 3.0;
        assert_eq!(pager.on_wheel(WheelUnit::Point, -step, 0), None);
        assert_eq!(pager.on_wheel(WheelUnit::Point, -step, 40), None);
        assert_eq!(pager.on_wheel(WheelUnit::Point, -step, 80), Some(1));
        // Even a huge point delta is one gesture: exactly one page,
        // and the stream stays consumed until a quiet gap.
        let mut pager = WheelPager::new();
        assert_eq!(
            pager.on_wheel(WheelUnit::Point, -3.0 * WheelPager::POINTS_PER_PAGE, 0),
            Some(1)
        );
        assert_eq!(
            pager.on_wheel(WheelUnit::Point, -3.0 * WheelPager::POINTS_PER_PAGE, 40),
            None
        );
    }

    #[test]
    fn wheel_reversal_resets_remainder() {
        let mut pager = WheelPager::new();
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.6, 0), None);
        // Reversing drops the accumulated remainder.
        assert_eq!(pager.on_wheel(WheelUnit::Line, 0.6, 40), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, 0.6, 80), Some(-1));
        // A notch in the opposite direction pages immediately.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 120), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Line, 1.0, 150), Some(-1));
    }

    #[test]
    fn wheel_ignored_during_and_after_touch() {
        let mut pager = WheelPager::new();
        pager.note_touch(1_000);
        // Synthesized wheel events from the touch pan and its inertia.
        // Each one extends the suppression by a full quiet period, so
        // the stream is discarded however long it lasts.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 1_000), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 1_400), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 1_800), None);
        // Still suppressed just before a full quiet period has elapsed
        // since the last inertia event at 1_800.
        assert!(pager.is_suppressed(2_299));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 2_299), None);
        // That event extended suppression again; only after 500ms of
        // silence does a real notch work, paging immediately.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 2_799), Some(1));
        // A new touch re-arms suppression.
        pager.note_touch(5_000);
        assert!(pager.is_suppressed(5_400));
        assert_eq!(pager.on_wheel(WheelUnit::Line, 1.0, 5_400), None);
    }

    #[test]
    fn flick_inertia_over_a_second_turns_no_extra_pages() {
        // A flick turns one page via the touch gesture itself; the OS
        // then delivers synthesized wheel inertia in bursts for well
        // over a second. None of it may turn another page.
        let mut pager = WheelPager::new();
        pager.note_touch(0);
        pager.note_touch(80);
        pager.note_touch(150);
        let mut t = 250;
        let mut delta = -1.0;
        while t <= 2_150 {
            assert_eq!(
                pager.on_wheel(WheelUnit::Line, delta, t),
                None,
                "inertia at {t}ms"
            );
            t += 200;
            delta *= 0.85;
        }
        // Silence after the last inertia event lifts the suppression;
        // a deliberate notch then pages normally.
        assert_eq!(
            pager.on_wheel(WheelUnit::Line, -1.0, 2_050 + WheelPager::QUIET_MS),
            Some(1)
        );
    }

    #[test]
    fn edge_resize_capture_survives_inward_drag() {
        // Window 1100x800 at origin, 6px grab zone.
        let (min, max, edge) = ((0.0, 0.0), (1100.0, 800.0), 6.0);
        // Press on the right edge, then drag inward to shrink: by
        // drag-start the pointer is well outside the grab zone, but
        // the captured direction must still be East.
        let mut capture = EdgeResizeCapture::new();
        assert_eq!(
            capture.on_press((1097.0, 400.0), min, max, edge),
            Some(ResizeDir::East)
        );
        assert_eq!(resize_dir_at((1040.0, 400.0), min, max, edge), None);
        assert_eq!(capture.on_drag_started(), Some(ResizeDir::East));
        capture.on_release();
        assert_eq!(capture.on_drag_started(), None);

        // Every edge and corner is captured, so the window can shrink
        // from any of them; interior presses capture nothing.
        for (pos, dir) in [
            ((3.0, 400.0), ResizeDir::West),
            ((1097.0, 400.0), ResizeDir::East),
            ((550.0, 3.0), ResizeDir::North),
            ((550.0, 797.0), ResizeDir::South),
            ((3.0, 3.0), ResizeDir::NorthWest),
            ((1097.0, 3.0), ResizeDir::NorthEast),
            ((3.0, 797.0), ResizeDir::SouthWest),
            ((1097.0, 797.0), ResizeDir::SouthEast),
        ] {
            let mut capture = EdgeResizeCapture::new();
            assert_eq!(capture.on_press(pos, min, max, edge), Some(dir));
        }
        let mut capture = EdgeResizeCapture::new();
        assert_eq!(capture.on_press((550.0, 400.0), min, max, edge), None);
    }

    #[test]
    fn restore_default_window_geometry() {
        // Default size centered on a 1920x1040 work area.
        assert_eq!(DEFAULT_WINDOW_SIZE, [1100.0, 800.0]);
        assert_eq!(
            centered_window_pos((960.0, 520.0), DEFAULT_WINDOW_SIZE),
            [410.0, 120.0]
        );
        assert_eq!(MIN_WINDOW_SIZE, [320.0, 240.0]);
    }

    #[test]
    fn wheel_lockout_after_touch_page_turn() {
        let mut pager = WheelPager::new();
        // A touch swipe turned a page at t=1000: wheel input inside
        // the 600ms lockout turns nothing...
        pager.note_page_lockout(1_000, 600);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 1_200), None);
        // ...and because that discarded delta is treated as possible
        // inertia, suppression extends a quiet period past it.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 1_650), None);
        // Once input has been quiet, the genuine wheel works again.
        let quiet_end = 1_650 + WheelPager::QUIET_MS;
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, quiet_end), Some(1));
    }

    #[test]
    fn fractional_flick_with_sparse_inertia_tail_turns_one_page() {
        // Stream shape from a touchscreen whose swipes arrive as
        // fractional wheel deltas: a fast head, then sparse small
        // inertia events 100-180ms apart for over a second.
        let mut pager = WheelPager::new();
        let mut pages = 0;
        let head = [(0, -0.25), (30, -0.42), (60, -0.25), (90, -0.17)];
        for (t, d) in head {
            if pager.on_wheel(WheelUnit::Line, d, t).is_some() {
                pages += 1;
            }
        }
        assert_eq!(pages, 1);
        let mut t = 90;
        for gap in [120, 180, 100, 160, 140, 180, 120, 160, 100] {
            t += gap;
            assert_eq!(
                pager.on_wheel(WheelUnit::Line, -0.08, t),
                None,
                "inertia tail at {t}ms"
            );
        }
        assert!(pager.gesture_consumed());
    }

    #[test]
    fn fractional_gestures_separated_by_quiet_each_turn_one_page() {
        let mut pager = WheelPager::new();
        // First flick.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.58, 0), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.42, 40), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.08, 200), None);
        // Second flick after >500ms of silence: a new gesture.
        let t = 200 + WheelPager::GESTURE_QUIET_MS + 100;
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.58, t), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.42, t + 40), Some(1));
    }

    /// One flick in the field profile: large head deltas crossing
    /// the threshold, then small tail deltas. Returns the page
    /// steps emitted and the time of the last event.
    fn flick(pager: &mut WheelPager, start_ms: u64) -> (Vec<i64>, u64) {
        let events = [
            (0, -0.42),
            (30, -0.33),
            (60, -0.25),
            (110, -0.08),
            (160, -0.08),
            (210, -0.08),
        ];
        let mut steps = Vec::new();
        for (offset, delta) in events {
            if let Some(step) = pager.on_wheel(WheelUnit::Line, delta, start_ms + offset) {
                steps.push(step);
            }
        }
        (steps, start_ms + 210)
    }

    #[test]
    fn fractional_rapid_flicks_each_turn_one_page() {
        // Anti-lockout: three flicks back to back with no quiet
        // gap between them (50ms from tail to next head) each turn
        // exactly one page. The second and third re-arm on the
        // head spike after observed tail decay, not on silence.
        let mut pager = WheelPager::new();
        let (steps, end) = flick(&mut pager, 0);
        assert_eq!(steps, vec![1]);
        // Head spike of the second flick re-arms immediately.
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, -0.42, end + 50),
            (None, WheelDecision::GestureRearmProfileSpike)
        );
        let (steps, end) = flick(&mut pager, end + 80);
        assert_eq!(steps, vec![1]);
        let (steps, _) = flick(&mut pager, end + 50);
        assert_eq!(steps, vec![1]);
    }

    #[test]
    fn fractional_mid_head_large_deltas_without_decay_stay_suppressed() {
        // Large deltas right after the page, before any decay to
        // tail level, are the same flick's head: no re-arm, and
        // the following tail turns no second page either.
        let mut pager = WheelPager::new();
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.58, 0), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.42, 40), Some(1));
        for (t, d) in [(80, -0.58), (120, -0.50), (160, -0.42), (200, -0.33)] {
            assert_eq!(pager.on_wheel(WheelUnit::Line, d, t), None, "head at {t}ms");
        }
        for t in [260, 340, 420, 500] {
            assert_eq!(pager.on_wheel(WheelUnit::Line, -0.08, t), None);
        }
        assert!(pager.gesture_consumed());
    }

    #[test]
    fn fractional_reversal_rearms_immediately() {
        // Inertia never reverses: an opposite-direction flick right
        // after the tail is a new gesture.
        let mut pager = WheelPager::new();
        let (steps, end) = flick(&mut pager, 0);
        assert_eq!(steps, vec![1]);
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, 0.42, end + 50),
            (None, WheelDecision::GestureRearmReversal)
        );
        assert_eq!(pager.on_wheel(WheelUnit::Line, 0.33, end + 80), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, 0.25, end + 110), Some(-1));
    }

    #[test]
    fn fractional_quiet_gap_rearms_at_gesture_quiet_ms() {
        let mut pager = WheelPager::new();
        let (steps, end) = flick(&mut pager, 0);
        assert_eq!(steps, vec![1]);
        // A small delta after exactly GESTURE_QUIET_MS of silence
        // starts a new gesture even without a head spike.
        let t = end + WheelPager::GESTURE_QUIET_MS;
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, -0.25, t),
            (None, WheelDecision::GestureRearmQuiet)
        );
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.42, t + 30), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.33, t + 60), Some(1));
    }

    #[test]
    fn fractional_horizontal_stream_turns_one_page() {
        // Horizontal deltas reach the pager sign-flipped by the
        // caller (swipe left = next page); same one-page rule.
        let mut pager = WheelPager::new();
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.33, 0), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.50, 30), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.33, 60), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.50, 90), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.08, 300), None);
    }

    #[test]
    fn discrete_notch_during_gesture_suppression_pages_and_clears() {
        let mut pager = WheelPager::new();
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.58, 0), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.42, 40), Some(1));
        assert!(pager.gesture_consumed());
        // A genuine mouse notch is not part of the gesture stream.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 100), Some(1));
        assert!(!pager.gesture_consumed());
        // Gesture state was cleared: a fresh fractional stream
        // accumulates from zero and can turn its page.
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.58, 140), None);
        assert_eq!(pager.on_wheel(WheelUnit::Line, -0.42, 180), Some(1));
    }

    #[test]
    fn wheel_decision_classification() {
        let mut pager = WheelPager::new();
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, -0.25, 0),
            (None, WheelDecision::GestureStart)
        );
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, -0.25, 40),
            (None, WheelDecision::GestureAccumulating)
        );
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, -0.50, 80),
            (Some(1), WheelDecision::GesturePage)
        );
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, -0.08, 200),
            (None, WheelDecision::GestureSuppressed(1))
        );
        assert_eq!(
            pager.on_wheel_decision(WheelUnit::Line, -1.0, 300),
            (Some(1), WheelDecision::Discrete)
        );
    }

    #[test]
    fn mouse_wheel_alone_is_unaffected() {
        // No touch has ever occurred: no suppression, one notch one
        // page, however fast they arrive.
        let mut pager = WheelPager::new();
        assert!(!pager.is_suppressed(0));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 0), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 30), Some(1));
        assert_eq!(pager.on_wheel(WheelUnit::Line, -1.0, 60), Some(1));
    }
}
