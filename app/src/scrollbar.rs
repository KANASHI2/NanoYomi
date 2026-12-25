//! The thin draggable bar down the right of anything that scrolls.
//! It shows while you scroll or point at it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::Location;
use std::time::{Duration, Instant};

use crate::theme::rgb;
use gpui::{
    Bounds, Corners, DispatchPhase, HitboxBehavior, Hsla, IntoElement, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, ScrollHandle, Styled, UniformListScrollHandle, canvas, fill, point, px, size,
};

use crate::{TEXT, theme, u};

/// Anything that scrolls up and down and can say how far
pub(crate) trait Scrolls: Clone + 'static {
    /// Runs before the others
    fn ready(&self) {}
    /// The box on screen that scrolls
    fn view(&self) -> Bounds<Pixels>;
    /// The furthest it can go
    fn max(&self) -> Pixels;
    /// How far down it is now
    fn at(&self) -> Pixels;
    fn go(&self, y: Pixels);
    fn held(&self, _on: bool) {}
}

impl Scrolls for ScrollHandle {
    fn view(&self) -> Bounds<Pixels> {
        self.bounds()
    }
    fn max(&self) -> Pixels {
        self.max_offset().y
    }
    fn at(&self) -> Pixels {
        -self.offset().y
    }
    fn go(&self, y: Pixels) {
        self.set_offset(point(self.offset().x, -y));
    }
}

/// A bar this far in from the right, clear of a fixed panel
impl Scrolls for (ScrollHandle, Pixels) {
    fn view(&self) -> Bounds<Pixels> {
        let mut view = self.0.view();
        view.size.width -= self.1;
        view
    }
    fn max(&self) -> Pixels {
        self.0.max()
    }
    fn at(&self) -> Pixels {
        self.0.at()
    }
    fn go(&self, y: Pixels) {
        self.0.go(y);
    }
}

impl Scrolls for UniformListScrollHandle {
    fn view(&self) -> Bounds<Pixels> {
        self.0.borrow().base_handle.view()
    }
    fn max(&self) -> Pixels {
        self.0.borrow().base_handle.max()
    }
    fn at(&self) -> Pixels {
        self.0.borrow().base_handle.at()
    }
    fn go(&self, y: Pixels) {
        self.0.borrow().base_handle.go(y);
    }
}

/// A list, and a guess for rows it hasn't drawn
impl Scrolls for (ListState, Pixels) {
    fn ready(&self) {
        // GPUI forgets the guesses on a new width
        if self.0.is_scrolled_to_end().is_none() {
            self.0.clone().with_uniform_item_height(self.1);
        }
    }
    fn view(&self) -> Bounds<Pixels> {
        self.0.viewport_bounds()
    }
    fn max(&self) -> Pixels {
        self.0.max_offset_for_scrollbar().y
    }
    fn at(&self) -> Pixels {
        -self.0.scroll_px_offset_for_scrollbar().y
    }
    fn go(&self, y: Pixels) {
        self.0.set_offset_from_scrollbar(point(px(0.), -y));
    }
    // Holds the list's height still, so rows measured mid-drag don't move the thumb
    fn held(&self, on: bool) {
        if on { self.0.scrollbar_drag_started() } else { self.0.scrollbar_drag_ended() }
    }
}

thread_local! {
    /// The view whose thumb is being dragged, and where on the thumb the pointer holds it
    static DRAG: Cell<Option<(Bounds<Pixels>, Pixels)>> = const { Cell::new(None) };
    /// Where each bar was, and when it was last used
    static USED: RefCell<HashMap<&'static Location<'static>, (Pixels, Option<Instant>)>> = RefCell::default();
}

const STAY: Duration = Duration::from_millis(900);
const FADE: Duration = Duration::from_millis(300);

/// How visible the bar is this long after use
fn strength(idle: Duration) -> f32 {
    1. - (idle.saturating_sub(STAY).as_secs_f32() / FADE.as_secs_f32()).min(1.)
}

/// The thumb's length and how far down its track it sits
fn thumb(track: Pixels, view: Pixels, max: Pixels, at: Pixels, least: Pixels) -> (Pixels, Pixels) {
    // Stays a small pill
    let len = (track * (view / (view + max))).clamp(least, least * 2.).min(track);
    (len, (track - len) * (at / max).clamp(0., 1.))
}

/// Height of a line of text, rounded as GPUI does
pub(crate) fn line(size: f32) -> Pixels {
    (u(size) * 1.618034).round()
}

/// Guesses rows from `from` on, keeping your place
pub(crate) fn guess_rows(list: &ListState, from: usize, tall: Pixels) {
    let (count, top) = (list.item_count(), list.logical_scroll_top());
    if from >= count {
        return;
    }
    list.splice(from..count, count - from);
    list.clone().with_uniform_item_height(tall);
    if top.item_ix >= from {
        list.scroll_to(top);
    }
}

/// Goes after the thing it scrolls, and shows only when there is more to see
#[track_caller]
pub(crate) fn scrollbar(scroll: impl Scrolls) -> impl IntoElement {
    bar(scroll, false, Location::caller())
}

/// The same bar, just past the right edge
#[track_caller]
pub(crate) fn scrollbar_beside(scroll: impl Scrolls) -> impl IntoElement {
    bar(scroll, true, Location::caller())
}

fn bar(scroll: impl Scrolls, beside: bool, name: &'static Location<'static>) -> impl IntoElement {
    canvas(
        move |_, window, _| {
            scroll.ready();
            let (view, max) = (scroll.view(), scroll.max());
            (max > px(0.)).then(|| {
                let (left, wide) = if beside { (view.right(), u(10.)) } else { (view.right() - u(12.), u(12.)) };
                let strip = Bounds::new(point(left, view.top()), size(wide, view.size.height));
                (window.insert_hitbox(strip, HitboxBehavior::BlockMouseExceptScroll), view, max, scroll)
            })
        },
        move |_, shown, window, _| {
            let Some((hit, view, max, scroll)) = shown else { return };
            // Stops short of a floating panel's round corners
            let inset = u(if theme::floating() && !beside && view.size.height > u(300.) { theme::ROUND } else { 4. });
            let track = view.size.height - inset * 2.;
            let (len, down) = thumb(track, view.size.height, max, scroll.at(), u(28.));
            let top = view.top() + inset + down;
            let hot = DRAG.get().is_some_and(|(v, _)| v == view) || hit.is_hovered(window);
            let at = scroll.at();
            let shows = USED.with_borrow_mut(|used| {
                let (last, since) = used.entry(name).or_insert((at, None));
                if hot || *last != at {
                    (*last, *since) = (at, Some(Instant::now()));
                }
                since.map_or(0., |t| strength(t.elapsed()))
            });
            if shows > 0. && !hot {
                window.request_animation_frame();
            }
            let middle = view.right() + u(if beside { 5. } else { -5. });
            let line = |top: Pixels, len: Pixels, width: Pixels, colour: Hsla| {
                let mut line = fill(Bounds::new(point(middle - width / 2., top), size(width, len)), colour);
                line.corner_radii = Corners::all(width / 2.);
                line
            };
            // The track shows only under the pointer
            if hot {
                window.paint_quad(line(view.top() + inset, track, u(2.), Hsla::from(rgb(TEXT)).opacity(0.1)));
            }
            let colour: Hsla = rgb(theme::BAR).into();
            window.paint_quad(line(top, len, u(4.), colour.opacity(shows * if hot { 1. } else { 0.7 })));

            // Keeps the held spot of the thumb under the pointer
            let follow = {
                let scroll = scroll.clone();
                move |y: Pixels, grab: Pixels| scroll.go(max * ((y - grab - view.top() - inset) / (track - len).max(px(1.))).clamp(0., 1.))
            };
            window.on_mouse_event({
                let (hit, scroll, follow) = (hit.clone(), scroll.clone(), follow.clone());
                move |e: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && e.button == MouseButton::Left && hit.is_hovered(window) {
                        // A click beside the thumb jumps its middle there
                        let grab = if e.position.y >= top && e.position.y <= top + len { e.position.y - top } else { len / 2. };
                        DRAG.set(Some((view, grab)));
                        scroll.held(true);
                        follow(e.position.y, grab);
                        cx.stop_propagation();
                        window.refresh();
                    }
                }
            });
            window.on_mouse_event({
                let scroll = scroll.clone();
                move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    match DRAG.get() {
                        Some((v, grab)) if v == view => {
                            if e.pressed_button == Some(MouseButton::Left) {
                                follow(e.position.y, grab);
                                cx.stop_propagation();
                            } else {
                                DRAG.set(None);
                                scroll.held(false);
                            }
                            window.refresh();
                        }
                        // Repaint as the pointer comes and goes
                        _ if hit.is_hovered(window) != hot => window.refresh(),
                        _ => {}
                    }
                }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
                if phase == DispatchPhase::Capture && e.button == MouseButton::Left && DRAG.get().is_some_and(|(v, _)| v == view) {
                    DRAG.set(None);
                    scroll.held(false);
                    window.refresh();
                }
            });
        },
    )
    // No size, so it never adds to what the parent has to scroll
    .absolute()
    .top_0()
    .left_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_stays_a_moment_then_fades() {
        assert_eq!(strength(Duration::ZERO), 1.);
        assert_eq!(strength(STAY), 1.);
        assert!((strength(STAY + FADE / 2) - 0.5).abs() < 0.01);
        assert_eq!(strength(STAY + FADE * 2), 0.);
    }

    #[test]
    fn thumb_stays_on_its_track() {
        let (track, view, max) = (px(392.), px(400.), px(1600.));
        assert_eq!(thumb(track, view, max, px(0.), px(32.)).1, px(0.));
        let (len, down) = thumb(track, view, max, max, px(32.));
        assert_eq!(len + down, track);
        assert_eq!(len, px(64.), "a long view still gets a small pill");
        // A view shorter than the smallest thumb fills the track and no more
        assert_eq!(thumb(px(20.), px(28.), max, max, px(32.)), (px(20.), px(0.)));
    }
}
