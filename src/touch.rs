//! Touch gesture recognition, independent of any GUI toolkit so the
//! state machine can be unit-tested directly.

pub const SWIPE_THRESHOLD: f32 = 48.0;
pub const TAP_MAX_MS: u64 = 300;
pub const TAP_MAX_MOVE: f32 = 12.0;
pub const DOUBLE_TAP_MS: u64 = 350;
pub const LONG_PRESS_MS: u64 = 500;
// One touch sequence turns exactly one page: a natural flick is the
// normal way to turn a single page, so flick velocity and travel
// distance are never read as multi-page intent (unlike the mouse
// wheel, where fast spinning does mean fast paging). The gesture is
// consumed the moment the swipe threshold is crossed.
//
// On some touch stacks a hard flick is reported as fragmented
// sequences or late inertia, which can sneak extra page turns past
// the one-per-sequence rule. So after a swipe turns a page, further
// swipe page turns are ignored (not queued) for PAGE_LOCKOUT_MS.
// That caps touch paging at roughly 1.6 pages per second — strict
// one-page-at-a-time, preferred over accidental multi-page jumps.
// Tap page turns are not locked out (double-tap must be able to undo
// the first tap's turn), and synthesized wheel inertia is suppressed
// in the wheel pager.

/// After a swipe turns a page, ignore further swipe page turns for
/// this long.
pub const PAGE_LOCKOUT_MS: u64 = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Start,
    Move,
    End,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchAction {
    NextPage,
    PrevPage,
    ToggleProgress,
    ToggleFullscreen,
    ContextMenu { x: f32, y: f32 },
    Pan { dx: f32, dy: f32 },
}

#[derive(Clone, Copy)]
pub struct TouchContext {
    /// Content is wider than the viewport: horizontal drags pan.
    pub overflow_x: bool,
    /// Content is taller than the viewport: vertical drags pan.
    /// A swipe along an axis that does not overflow still turns pages,
    /// even when the other axis overflows.
    pub overflow_y: bool,
    pub right_to_left: bool,
    pub viewport_width: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GestureState {
    /// Not yet decided: could become a tap, swipe, pan, or long press.
    Pending,
    /// Dragging to pan overflowed content.
    Panning,
    /// Already produced its action (swipe, long press, second finger).
    Consumed,
}

struct Active {
    id: u64,
    start: (f32, f32),
    last: (f32, f32),
    start_ms: u64,
    state: GestureState,
}

#[derive(Default)]
pub struct TouchTracker {
    active: Option<Active>,
    other_ids: Vec<u64>,
    last_tap: Option<(u64, (f32, f32), TouchAction)>,
    /// Swipe page turns are ignored before this time.
    page_lockout_until_ms: u64,
    /// A swipe was swallowed by the lockout since last checked
    /// (for input diagnostics).
    lockout_ignored: bool,
}

impl TouchTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// True (once) if a swipe page turn was swallowed by the
    /// post-swipe lockout since the last call.
    pub fn take_lockout_ignored(&mut self) -> bool {
        std::mem::take(&mut self.lockout_ignored)
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some() || !self.other_ids.is_empty()
    }

    /// Cancel any in-progress gesture (e.g. a pinch took over).
    pub fn cancel(&mut self) {
        self.active = None;
        self.other_ids.clear();
    }

    fn displacement(a: &Active) -> (f32, f32) {
        (a.last.0 - a.start.0, a.last.1 - a.start.1)
    }

    pub fn on_touch(
        &mut self,
        id: u64,
        phase: Phase,
        pos: (f32, f32),
        now_ms: u64,
        ctx: TouchContext,
    ) -> Vec<TouchAction> {
        let mut out = Vec::new();
        match phase {
            Phase::Start => {
                if self.active.is_none() && self.other_ids.is_empty() {
                    self.active = Some(Active {
                        id,
                        start: pos,
                        last: pos,
                        start_ms: now_ms,
                        state: GestureState::Pending,
                    });
                } else {
                    // Second finger: pinch territory; cancel the swipe/tap.
                    if let Some(a) = &mut self.active {
                        a.state = GestureState::Consumed;
                    }
                    if !self.other_ids.contains(&id) {
                        self.other_ids.push(id);
                    }
                }
            }
            Phase::Move => {
                if let Some(a) = &mut self.active
                    && a.id == id
                {
                    let delta = (pos.0 - a.last.0, pos.1 - a.last.1);
                    a.last = pos;
                    // Pan only along axes where content actually overflows.
                    let pan = |d: (f32, f32)| TouchAction::Pan {
                        dx: if ctx.overflow_x { d.0 } else { 0.0 },
                        dy: if ctx.overflow_y { d.1 } else { 0.0 },
                    };
                    match a.state {
                        GestureState::Panning => {
                            if delta != (0.0, 0.0) {
                                out.push(pan(delta));
                            }
                        }
                        GestureState::Consumed => {}
                        GestureState::Pending => {
                            let (dx, dy) = Self::displacement(a);
                            let horizontal = dx.abs() >= dy.abs();
                            let dist = if horizontal { dx.abs() } else { dy.abs() };
                            let axis_overflow = if horizontal {
                                ctx.overflow_x
                            } else {
                                ctx.overflow_y
                            };
                            if dist >= SWIPE_THRESHOLD && !axis_overflow {
                                // Swipe along a fitting axis turns one page,
                                // even if the other axis overflows — unless
                                // the post-swipe lockout is still running,
                                // in which case this sequence (possibly a
                                // fragment of the previous flick) is
                                // consumed without turning.
                                if now_ms < self.page_lockout_until_ms {
                                    self.lockout_ignored = true;
                                    a.state = GestureState::Consumed;
                                    return out;
                                }
                                self.page_lockout_until_ms = now_ms.saturating_add(PAGE_LOCKOUT_MS);
                                let next = if horizontal {
                                    if ctx.right_to_left {
                                        dx > 0.0
                                    } else {
                                        dx < 0.0
                                    }
                                } else {
                                    dy < 0.0
                                };
                                out.push(if next {
                                    TouchAction::NextPage
                                } else {
                                    TouchAction::PrevPage
                                });
                                a.state = GestureState::Consumed;
                            } else if dist > TAP_MAX_MOVE && axis_overflow {
                                // Drag along an overflowing axis pans.
                                a.state = GestureState::Panning;
                                out.push(pan((dx, dy)));
                            }
                        }
                    }
                }
            }
            Phase::End | Phase::Cancel => {
                self.other_ids.retain(|&o| o != id);
                if let Some(a) = self.active.take_if(|a| a.id == id) {
                    if phase == Phase::End
                        && a.state == GestureState::Pending
                        && now_ms.saturating_sub(a.start_ms) <= TAP_MAX_MS
                    {
                        let (dx, dy) = (pos.0 - a.start.0, pos.1 - a.start.1);
                        if dx.abs() <= TAP_MAX_MOVE && dy.abs() <= TAP_MAX_MOVE {
                            out.extend(self.tap(pos, now_ms, ctx));
                        }
                    }
                }
            }
        }
        out
    }

    fn tap(&mut self, pos: (f32, f32), now_ms: u64, ctx: TouchContext) -> Vec<TouchAction> {
        // Double tap: toggle fullscreen and undo the first tap's action
        // so a double tap does not also turn a page or toggle the overlay.
        if let Some((at, prev_pos, prev_action)) = self.last_tap.take()
            && now_ms.saturating_sub(at) <= DOUBLE_TAP_MS
            && (pos.0 - prev_pos.0).abs() <= 48.0
            && (pos.1 - prev_pos.1).abs() <= 48.0
        {
            let undo = match prev_action {
                TouchAction::NextPage => Some(TouchAction::PrevPage),
                TouchAction::PrevPage => Some(TouchAction::NextPage),
                TouchAction::ToggleProgress => Some(TouchAction::ToggleProgress),
                _ => None,
            };
            let mut out: Vec<TouchAction> = undo.into_iter().collect();
            out.push(TouchAction::ToggleFullscreen);
            return out;
        }
        let third = ctx.viewport_width / 3.0;
        let action = if pos.0 < third {
            if ctx.right_to_left {
                TouchAction::NextPage
            } else {
                TouchAction::PrevPage
            }
        } else if pos.0 > third * 2.0 {
            if ctx.right_to_left {
                TouchAction::PrevPage
            } else {
                TouchAction::NextPage
            }
        } else {
            TouchAction::ToggleProgress
        };
        self.last_tap = Some((now_ms, pos, action));
        vec![action]
    }

    /// Call periodically while a touch is held; fires the long-press
    /// context menu once.
    pub fn poll(&mut self, now_ms: u64) -> Option<TouchAction> {
        let a = self.active.as_mut()?;
        if a.state != GestureState::Pending {
            return None;
        }
        let (dx, dy) = Self::displacement(a);
        if now_ms.saturating_sub(a.start_ms) >= LONG_PRESS_MS
            && dx.abs() <= TAP_MAX_MOVE
            && dy.abs() <= TAP_MAX_MOVE
        {
            a.state = GestureState::Consumed;
            return Some(TouchAction::ContextMenu {
                x: a.start.0,
                y: a.start.1,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> TouchContext {
        TouchContext {
            overflow_x: false,
            overflow_y: false,
            right_to_left: false,
            viewport_width: 900.0,
        }
    }

    fn swipe(
        t: &mut TouchTracker,
        from: (f32, f32),
        to: (f32, f32),
        c: TouchContext,
    ) -> Vec<TouchAction> {
        swipe_at(t, from, to, c, 0)
    }

    fn swipe_at(
        t: &mut TouchTracker,
        from: (f32, f32),
        to: (f32, f32),
        c: TouchContext,
        at: u64,
    ) -> Vec<TouchAction> {
        let mut out = t.on_touch(1, Phase::Start, from, at, c);
        out.extend(t.on_touch(1, Phase::Move, to, at + 100, c));
        out.extend(t.on_touch(1, Phase::End, to, at + 150, c));
        out
    }

    #[test]
    fn swipe_directions() {
        let mut t = TouchTracker::new();
        assert_eq!(
            swipe(&mut t, (500.0, 400.0), (400.0, 400.0), ctx()),
            vec![TouchAction::NextPage]
        );
        assert_eq!(
            swipe_at(&mut t, (400.0, 400.0), (500.0, 400.0), ctx(), 1000),
            vec![TouchAction::PrevPage]
        );
        assert_eq!(
            swipe_at(&mut t, (450.0, 500.0), (450.0, 400.0), ctx(), 2000),
            vec![TouchAction::NextPage]
        );
        assert_eq!(
            swipe_at(&mut t, (450.0, 400.0), (450.0, 500.0), ctx(), 3000),
            vec![TouchAction::PrevPage]
        );
    }

    #[test]
    fn short_drag_does_nothing() {
        let mut t = TouchTracker::new();
        assert!(swipe(&mut t, (500.0, 400.0), (470.0, 400.0), ctx()).is_empty());
    }

    #[test]
    fn one_page_per_swipe() {
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (600.0, 400.0), 0, ctx());
        let a = t.on_touch(1, Phase::Move, (500.0, 400.0), 50, ctx());
        let b = t.on_touch(1, Phase::Move, (300.0, 400.0), 100, ctx());
        assert_eq!(a, vec![TouchAction::NextPage]);
        assert!(b.is_empty());
    }

    #[test]
    fn tap_zones_and_rtl() {
        let mut t = TouchTracker::new();
        let tap = |t: &mut TouchTracker, x: f32, at: u64, c: TouchContext| {
            t.on_touch(1, Phase::Start, (x, 400.0), at, c);
            t.on_touch(1, Phase::End, (x, 400.0), at + 80, c)
        };
        assert_eq!(tap(&mut t, 100.0, 0, ctx()), vec![TouchAction::PrevPage]);
        assert_eq!(tap(&mut t, 800.0, 1000, ctx()), vec![TouchAction::NextPage]);
        assert_eq!(
            tap(&mut t, 450.0, 2000, ctx()),
            vec![TouchAction::ToggleProgress]
        );
        let rtl = TouchContext {
            right_to_left: true,
            ..ctx()
        };
        assert_eq!(tap(&mut t, 100.0, 3000, rtl), vec![TouchAction::NextPage]);
        assert_eq!(tap(&mut t, 800.0, 4000, rtl), vec![TouchAction::PrevPage]);
        // RTL horizontal swipe swaps; vertical does not.
        assert_eq!(
            swipe_at(&mut t, (500.0, 400.0), (400.0, 400.0), rtl, 5000),
            vec![TouchAction::PrevPage]
        );
        assert_eq!(
            swipe_at(&mut t, (450.0, 500.0), (450.0, 400.0), rtl, 6000),
            vec![TouchAction::NextPage]
        );
    }

    #[test]
    fn double_tap_fullscreen_undoes_first() {
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (800.0, 400.0), 0, ctx());
        assert_eq!(
            t.on_touch(1, Phase::End, (800.0, 400.0), 80, ctx()),
            vec![TouchAction::NextPage]
        );
        t.on_touch(1, Phase::Start, (810.0, 400.0), 200, ctx());
        assert_eq!(
            t.on_touch(1, Phase::End, (810.0, 400.0), 280, ctx()),
            vec![TouchAction::PrevPage, TouchAction::ToggleFullscreen]
        );
    }

    #[test]
    fn long_press_opens_menu_and_suppresses_tap() {
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (450.0, 400.0), 0, ctx());
        assert_eq!(t.poll(400), None);
        assert_eq!(
            t.poll(520),
            Some(TouchAction::ContextMenu { x: 450.0, y: 400.0 })
        );
        assert_eq!(t.poll(900), None);
        assert!(
            t.on_touch(1, Phase::End, (450.0, 400.0), 950, ctx())
                .is_empty()
        );
    }

    #[test]
    fn overflow_drag_pans_instead_of_turning() {
        let c = TouchContext {
            overflow_x: true,
            overflow_y: true,
            ..ctx()
        };
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (500.0, 400.0), 0, c);
        assert_eq!(
            t.on_touch(1, Phase::Move, (450.0, 390.0), 50, c),
            vec![TouchAction::Pan {
                dx: -50.0,
                dy: -10.0
            }]
        );
        assert_eq!(
            t.on_touch(1, Phase::Move, (400.0, 390.0), 100, c),
            vec![TouchAction::Pan { dx: -50.0, dy: 0.0 }]
        );
        assert!(t.on_touch(1, Phase::End, (400.0, 390.0), 150, c).is_empty());
    }

    #[test]
    fn second_finger_cancels_swipe() {
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (600.0, 400.0), 0, ctx());
        t.on_touch(2, Phase::Start, (300.0, 400.0), 10, ctx());
        assert!(
            t.on_touch(1, Phase::Move, (400.0, 400.0), 50, ctx())
                .is_empty()
        );
        assert!(
            t.on_touch(1, Phase::End, (400.0, 400.0), 80, ctx())
                .is_empty()
        );
    }

    #[test]
    fn swipe_along_fitting_axis_turns_despite_other_axis_overflow() {
        // Tall page (fit-width): vertical drags pan, horizontal swipes
        // still turn pages.
        let tall = TouchContext {
            overflow_y: true,
            ..ctx()
        };
        let mut t = TouchTracker::new();
        assert_eq!(
            swipe(&mut t, (500.0, 400.0), (400.0, 400.0), tall),
            vec![TouchAction::NextPage]
        );
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (450.0, 500.0), 0, tall);
        assert_eq!(
            t.on_touch(1, Phase::Move, (450.0, 400.0), 50, tall),
            vec![TouchAction::Pan {
                dx: 0.0,
                dy: -100.0
            }]
        );

        // Wide page: horizontal drags pan, vertical swipes turn pages.
        let wide = TouchContext {
            overflow_x: true,
            ..ctx()
        };
        let mut t = TouchTracker::new();
        assert_eq!(
            swipe(&mut t, (450.0, 500.0), (450.0, 400.0), wide),
            vec![TouchAction::NextPage]
        );
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (500.0, 400.0), 0, wide);
        assert_eq!(
            t.on_touch(1, Phase::Move, (400.0, 400.0), 50, wide),
            vec![TouchAction::Pan {
                dx: -100.0,
                dy: 0.0
            }]
        );
    }

    #[test]
    fn swipe_lockout_ignores_fragments_then_rearms() {
        // A flick turns one page; a second sequence arriving inside
        // the lockout (fragmented flick, late inertia reported as a
        // new sequence, or an over-eager repeat) is ignored, not
        // queued. After the lockout, swiping pages again.
        let mut t = TouchTracker::new();
        // Swipe helper: threshold crossed at start+100, so the
        // lockout runs until start+100+PAGE_LOCKOUT_MS.
        assert_eq!(
            swipe_at(&mut t, (600.0, 400.0), (480.0, 400.0), ctx(), 0),
            vec![TouchAction::NextPage]
        );
        assert!(
            swipe_at(&mut t, (600.0, 400.0), (480.0, 400.0), ctx(), 300).is_empty(),
            "second flick inside the lockout must not turn a page"
        );
        assert!(t.take_lockout_ignored());
        assert!(!t.take_lockout_ignored());
        // Still inside the lockout just before it expires.
        assert!(swipe_at(&mut t, (600.0, 400.0), (480.0, 400.0), ctx(), 590).is_empty());
        // After expiry (crossing at 700+100 > 100+600): pages again.
        assert_eq!(
            swipe_at(&mut t, (600.0, 400.0), (480.0, 400.0), ctx(), 700),
            vec![TouchAction::NextPage]
        );
        // Repeated flicks spaced past the lockout page one-for-one.
        assert_eq!(
            swipe_at(&mut t, (600.0, 400.0), (480.0, 400.0), ctx(), 1_500),
            vec![TouchAction::NextPage]
        );
    }

    #[test]
    fn flick_turns_one_page_despite_long_travel() {
        // A hard flick: 650px of travel in 110ms. Velocity and
        // distance do not multiply pages — exactly one page, and
        // extra move events after the threshold produce nothing.
        // (Contrast with the wheel, where speed is paging intent.)
        let mut t = TouchTracker::new();
        let mut pages = 0;
        let mut count = |actions: Vec<TouchAction>| {
            pages += actions
                .iter()
                .filter(|a| matches!(a, TouchAction::NextPage | TouchAction::PrevPage))
                .count();
        };
        count(t.on_touch(1, Phase::Start, (800.0, 400.0), 0, ctx()));
        count(t.on_touch(1, Phase::Move, (700.0, 400.0), 30, ctx()));
        count(t.on_touch(1, Phase::Move, (500.0, 400.0), 60, ctx()));
        count(t.on_touch(1, Phase::Move, (200.0, 400.0), 90, ctx()));
        count(t.on_touch(1, Phase::End, (150.0, 400.0), 110, ctx()));
        assert_eq!(pages, 1);
    }

    #[test]
    fn deliberate_swipe_stop_lift_turns_one_page() {
        // Finger moves, stops, then lifts: exactly one page, and the
        // stop itself (no events for a while, finger still down) does
        // not produce anything extra on lift.
        let mut t = TouchTracker::new();
        t.on_touch(1, Phase::Start, (600.0, 400.0), 0, ctx());
        assert_eq!(
            t.on_touch(1, Phase::Move, (520.0, 400.0), 120, ctx()),
            vec![TouchAction::NextPage]
        );
        // Held still for a while, then lifted.
        assert!(
            t.on_touch(1, Phase::End, (520.0, 400.0), 900, ctx())
                .is_empty()
        );
        // And the next swipe after that works normally.
        assert_eq!(
            swipe_at(&mut t, (600.0, 400.0), (500.0, 400.0), ctx(), 2_000),
            vec![TouchAction::NextPage]
        );
    }
}
