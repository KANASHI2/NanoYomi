//! Turns mouse wheel notches into a short glide.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use gpui::{IntoElement, Modifiers, MouseDownEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, Styled, Window, canvas, point, px};

/// Seconds to cover about two thirds of what's left
const SETTLE: f32 = 0.07;
/// A glide still for this long lost its frame
const LOST: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Glide {
    left: Point<f32>,
    at: Option<Instant>,
}

/// Turning the wheel back drops what was left
pub(crate) fn add(left: f32, by: f32) -> f32 {
    if left * by < 0. { by } else { left + by }
}

impl Glide {
    fn push(&mut self, by: Point<f32>) {
        self.left = point(add(self.left.x, by.x), add(self.left.y, by.y));
    }

    fn idle(&self, now: Instant) -> bool {
        self.at.is_none_or(|at| now.duration_since(at) > LOST)
    }

    /// The next piece to scroll by, until it settles
    fn step(&mut self, now: Instant) -> Option<Point<Pixels>> {
        let dt = self.at.replace(now).map_or(1. / 60., |at| now.duration_since(at).as_secs_f32().min(0.05));
        if self.left == Point::default() {
            self.at = None;
            return None;
        }
        let share = 1. - (-dt / SETTLE).exp();
        let part = |left: f32| if left.abs() < 0.5 { left } else { left * share };
        let step = point(part(self.left.x), part(self.left.y));
        self.left = point(self.left.x - step.x, self.left.y - step.y);
        Some(point(px(step.x), px(step.y)))
    }
}

thread_local! {
    static GLIDE: RefCell<Glide> = RefCell::default();
}

pub(crate) fn stop() {
    GLIDE.with_borrow_mut(|g| g.left = Point::default());
}

/// Catches the wheel first
pub(crate) fn catcher() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            // The same distance a notch went before
            let line = window.line_height();
            window.on_mouse_event(|_: &MouseDownEvent, phase, _, _| {
                if phase.capture() {
                    stop();
                }
            });
            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                if !phase.capture() || ev.delta.precise() {
                    return;
                }
                cx.stop_propagation();
                let by = ev.delta.pixel_delta(line);
                let idle = GLIDE.with_borrow_mut(|g| {
                    g.push(point(f32::from(by.x), f32::from(by.y)));
                    g.idle(Instant::now())
                });
                if idle {
                    glide(ev.modifiers, window);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Scrolls by one frame's share
fn glide(modifiers: Modifiers, window: &mut Window) {
    let Some(step) = GLIDE.with_borrow_mut(|g| g.step(Instant::now())) else { return };
    window.on_next_frame(move |window, cx| {
        let position = window.mouse_position();
        window.dispatch_event(PlatformInput::Scroll(ScrollEvent { position, delta: ScrollDelta::Pixels(step), modifiers, ..Default::default() }), cx);
        glide(modifiers, window);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notch_goes_the_whole_way_and_settles_quickly() {
        let (mut g, start) = (Glide::default(), Instant::now());
        g.push(point(0., -60.));
        let (mut gone, mut frames) = (0., 0);
        while let Some(p) = g.step(start + Duration::from_millis(16 * frames)) {
            gone += f32::from(p.y);
            frames += 1;
        }
        assert!((gone + 60.).abs() < 0.01, "{gone}");
        assert!((10..30).contains(&frames), "{frames}");
        assert!(g.at.is_none());
    }

    #[test]
    fn a_lost_frame_does_not_kill_the_wheel() {
        let (mut g, start) = (Glide::default(), Instant::now());
        assert!(g.idle(start));
        g.push(point(0., -60.));
        g.step(start);
        assert!(!g.idle(start + Duration::from_millis(16)), "still gliding");
        assert!(g.idle(start + Duration::from_millis(150)), "the next notch starts it again");
    }

    #[test]
    fn turning_back_drops_what_was_left() {
        let mut g = Glide::default();
        g.push(point(0., -80.));
        g.push(point(0., 30.));
        assert_eq!(g.left.y, 30.);
    }
}
