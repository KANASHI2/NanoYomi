//! A category picker: the pill opens a drawer beside it with the options on a dial, and the one you pick flies back into the pill.

use crate::{BODY, FAINT, HOVER, LINE, MUTED, SURFACE, TEXT, u};
use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, ScrollDelta,
    ScrollEvent, SharedString, StatefulInteractiveElement, Styled, Task, Window, deferred, div, ease_out_quint, rgb,
};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct Picked(pub usize);

enum Phase {
    Closed,
    Open,
    Leaving(Option<(SharedString, f32, f32)>),
}

pub struct Dial {
    labels: Vec<SharedString>,
    selected: usize,
    phase: Phase,
    at: usize,
    from: f32,
    moves: usize,
    /// Bumped on each open and close, kept apart from `moves` so turning doesn't replay the drawer's slide.
    opens: usize,
    spun: f32,
    query: String,
    focus: FocusHandle,
    closed_at: Option<Instant>,
    pill_w: Rc<Cell<f32>>,
    label_w: Rc<Cell<f32>>,
    drawer_x: f32,
    drawer_w: f32,
    _leave: Option<Task<()>>,
}

impl EventEmitter<Picked> for Dial {}

const PAD: f32 = 6.;
const SEARCH_H: f32 = 36.;
const ARROW_H: f32 = 24.;
const ROW: f32 = 34.;
fn rows_shown(n: usize) -> usize {
    n.clamp(1, 7)
}
fn first_row(at: f32, n: usize) -> f32 {
    let half = (rows_shown(n) - 1) as f32 / 2.;
    (at - half).clamp(0., (n.max(1) - rows_shown(n)) as f32)
}
fn place(r: f32, at: f32, n: usize) -> (f32, f32, f32) {
    let d = (r - at).abs().min(3.5);
    ((r - first_row(at, n)) * ROW, 15. - d * 1.2, (1. - d * 0.22).max(0.12))
}
const ROW_INSET: f32 = 6.;
const LABEL_X: f32 = 16.;
const STEP: f32 = 30.;
const LEAVE: Duration = Duration::from_millis(320);

impl Dial {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Dial { labels: vec![], selected: 0, phase: Phase::Closed, at: 0, from: 0., moves: 0, opens: 0, spun: 0., query: String::new(), focus: cx.focus_handle(), closed_at: None, pill_w: Rc::default(), label_w: Rc::default(), drawer_x: 0., drawer_w: 0., _leave: None }
    }

    /// Only takes `at` when the options changed, so a pick still flying isn't undone.
    pub fn set(&mut self, labels: Vec<String>, at: usize) {
        if self.labels.len() != labels.len() || self.labels.iter().zip(&labels).any(|(a, b)| a != b) {
            self.labels = labels.into_iter().map(SharedString::from).collect();
            self.selected = at.min(self.labels.len().saturating_sub(1));
        }
    }

    fn shown(&self) -> Vec<usize> {
        let q = self.query.trim().to_lowercase();
        (0..self.labels.len()).filter(|&i| q.is_empty() || self.labels[i].to_lowercase().contains(&q)).collect()
    }

    fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.shown().len().saturating_sub(1) as isize;
        let to = (self.at as isize + by).clamp(0, last) as usize;
        if to != self.at {
            (self.from, self.at) = (self.at as f32, to);
            self.moves += 1;
            cx.notify();
        }
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.at = self.selected;
        self.from = self.at as f32;
        self.spun = 0.;
        self.phase = Phase::Open;
        self.opens += 1;
        self.drawer_x = self.pill_w.get() + 10.;
        let style = window.text_style();
        let widest = self.labels.iter().map(|l| {
            let run = gpui::TextRun { len: l.len(), font: style.font(), color: style.color, background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(l.clone(), u(15.), &[run], None).width) / crate::zoom()
        });
        self.drawer_w = (widest.fold(0., f32::max) + 2. * (PAD + ROW_INSET + 13.)).clamp(150., 340.);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn leave(&mut self, row: Option<usize>, cx: &mut Context<Self>) {
        let shown = self.shown();
        let pick = row.and_then(|r| shown.get(r).map(|&i| (r, i)));
        let fly = pick.map(|(r, i)| {
            let (top, _, _) = place(r as f32, self.at as f32, shown.len());
            (self.labels[i].clone(), self.drawer_x + PAD + ROW_INSET, PAD + SEARCH_H + ARROW_H + top)
        });
        if let Some((_, i)) = pick {
            self.selected = i;
        }
        self.phase = Phase::Leaving(fly);
        self.opens += 1;
        self.closed_at = Some(Instant::now());
        self._leave = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LEAVE).await;
            let _ = this.update(cx, |this, cx| {
                this.phase = Phase::Closed;
                if let Some((_, i)) = pick {
                    cx.emit(Picked(i));
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            "escape" if !self.query.is_empty() => self.query.clear(),
            "escape" => return self.leave(None, cx),
            "enter" => return self.leave(Some(self.at), cx),
            "up" => return self.turn(-1, cx),
            "down" => return self.turn(1, cx),
            "backspace" => _ = self.query.pop(),
            _ => match &k.key_char {
                Some(c) if !k.modifiers.platform && !k.modifiers.control && !c.chars().any(char::is_control) => self.query.push_str(c),
                _ => return,
            },
        }
        (self.at, self.from) = (0, 0.);
        self.moves += 1;
        cx.stop_propagation();
        cx.notify();
    }

    fn drawer(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let shown = self.shown();
        let last = shown.len().saturating_sub(1);
        let (from, to) = (self.from, self.at as f32);
        let rows: Vec<(usize, SharedString)> = shown.iter().map(|&i| (i, self.labels[i].clone())).collect();
        let selected = self.selected;
        let listener = cx.listener(|this, row: &usize, _, cx| this.leave(Some(*row), cx));
        let pick = std::rc::Rc::new(listener);
        let n = rows.len();
        let wheel = div().id("dial-wheel").relative().h(u(rows_shown(n) as f32 * ROW)).overflow_hidden()
            .when(rows.is_empty(), |d| {
                d.child(div().absolute().left_0().right_0().top_0().h(u(ROW)).flex().items_center().justify_center().text_size(u(13.)).text_color(rgb(FAINT)).child("Nothing matches"))
            })
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.spun += match ev.delta {
                    ScrollDelta::Lines(p) => p.y * STEP,
                    ScrollDelta::Pixels(p) => f32::from(p.y),
                };
                let steps = (this.spun / STEP).trunc();
                if steps != 0. {
                    this.spun -= steps * STEP;
                    this.turn(-steps as isize, cx);
                }
                cx.stop_propagation();
            }))
            .with_animation(("dial-turn", self.moves), Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()), move |d, t| {
                let at = from + (to - from) * t;
                let start = first_row(at, n);
                let band = div().absolute().left(u(6.)).right(u(6.)).top(u((at - start) * ROW)).h(u(ROW)).rounded(u(8.)).bg(rgb(HOVER));
                d.when(n > 0, |d| d.child(band)).children(rows.iter().enumerate().filter(|(r, _)| *r as f32 > start - 1. && (*r as f32) < start + rows_shown(n) as f32).map(|(r, (i, label))| {
                    let (top, size, alpha) = place(r as f32, at, n);
                    let pick = pick.clone();
                    let middle = (r as f32 - at).abs() < 0.5;
                    div()
                        .id(("dial-row", r))
                        .absolute()
                        .left(u(ROW_INSET))
                        .right(u(ROW_INSET))
                        .top(u(top))
                        .h(u(ROW))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(u(8.))
                        .opacity(alpha)
                        .text_size(u(size))
                        .text_color(rgb(if middle { TEXT } else { BODY }))
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(TEXT)))
                        .child(
                            div()
                                .relative()
                                .min_w_0()
                                .child(div().truncate().child(label.clone()))
                                .when(*i == selected, |d| {
                                    d.child(div().absolute().left_full().top_0().bottom_0().pl(u(8.)).flex().items_center().child(div().size(u(5.)).rounded_full().bg(rgb(crate::ACCENT))))
                                }),
                        )
                        .on_click(move |_, window, cx| pick(&r, window, cx))
                }))
            });
        let arrow = |id: &'static str, up: bool, enabled: bool| {
            div()
                .id(id)
                .h(u(ARROW_H))
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(6.))
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(rgb(HOVER))))
                .child(
                    gpui::svg()
                        .path("icons/chevron.svg")
                        .size(u(12.))
                        .text_color(rgb(if enabled { MUTED } else { LINE }))
                        .when(up, |d| d.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI)))),
                )
        };
        let query = self.query.clone();
        let search = div()
            .h(u(SEARCH_H))
            .px(u(10.))
            .flex()
            .items_center()
            .gap(u(8.))
            .border_b_1()
            .border_color(rgb(crate::RULE))
            .child(gpui::svg().path("icons/search.svg").flex_none().size(u(13.)).text_color(rgb(FAINT)))
            .child(if query.is_empty() {
                div().text_size(u(12.5)).text_color(rgb(FAINT)).child("Type to search")
            } else {
                div().flex().items_center().text_size(u(13.)).text_color(rgb(TEXT)).child(query).child(div().ml(u(1.)).w(u(1.5)).h(u(15.)).bg(rgb(crate::ACCENT)))
            });
        div()
            .id("dial-drawer")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .w(u(self.drawer_w))
            .p(u(PAD))
            .rounded(u(14.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .occlude()
            .overflow_hidden()
            .child(search)
            .child(arrow("dial-up", true, self.at > 0).on_click(cx.listener(|this, _, _, cx| this.turn(-1, cx))))
            .child(wheel)
            .child(arrow("dial-down", false, self.at < last).on_click(cx.listener(|this, _, _, cx| this.turn(1, cx))))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if matches!(this.phase, Phase::Open) {
                    this.leave(None, cx);
                }
            }))
    }
}

fn measure(into: Rc<Cell<f32>>) -> impl IntoElement {
    gpui::canvas(move |bounds, _, _| into.set(f32::from(bounds.size.width) / crate::zoom()), |_, _, _, _| {}).absolute().size_full()
}

impl Render for Dial {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let flying = matches!(&self.phase, Phase::Leaving(Some(_)));
        let label = self.labels.get(self.selected).cloned().unwrap_or_default();
        let pill = div()
            .id("dial")
            .relative()
            .h(u(40.))
            .max_w(u(240.))
            .pl(u(LABEL_X))
            .pr(u(12.))
            .rounded(u(20.))
            .border_1()
            .border_color(rgb(LINE))
            .flex()
            .items_center()
            .gap(u(8.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(SURFACE)))
            .when(matches!(self.phase, Phase::Open), |d| d.bg(rgb(SURFACE)))
            .child(div().relative().min_w_0().truncate().text_size(u(13.)).text_color(rgb(BODY)).when(flying, |d| d.opacity(0.)).child(label).child(measure(self.label_w.clone())))
            .child(gpui::svg().path("icons/chevron.svg").flex_none().size(u(13.)).text_color(rgb(MUTED)).with_transformation(gpui::Transformation::rotate(gpui::radians(-std::f32::consts::FRAC_PI_2))))
            .child(measure(self.pill_w.clone()))
            .on_click(cx.listener(|this, _, window, cx| {
                // The click that closes the drawer also lands here, so don't reopen it.
                let just_closed = this.closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(300));
                match this.phase {
                    Phase::Open => this.leave(None, cx),
                    Phase::Closed if !just_closed => this.open(window, cx),
                    _ => {}
                }
            }));
        let moves = self.opens;
        let (dx, label_w) = (self.drawer_x, self.label_w.get());
        let layer = match &self.phase {
            Phase::Closed => None,
            Phase::Open => Some(
                self.drawer(cx)
                    .absolute()
                    .top_0()
                    .left(u(dx))
                    .with_animation(("dial-open", moves), Animation::new(Duration::from_millis(260)).with_easing(ease_out_quint()), move |d, t| {
                        d.opacity(t).left(u(dx - 24. * (1. - t)))
                    })
                    .into_any_element(),
            ),
            Phase::Leaving(fly) => {
                let drawer = self.drawer(cx).absolute().top_0().left(u(dx)).with_animation(("dial-close", moves), Animation::new(LEAVE).with_easing(ease_out_quint()), move |d, t| {
                    d.opacity(1. - t).left(u(dx - 24. * t))
                });
                let flier = fly.clone().map(|(label, x, y)| {
                    let w = self.drawer_w - 2. * PAD - 2. * ROW_INSET;
                    div().absolute().h(u(ROW)).flex().items_center().justify_center().overflow_hidden().text_color(rgb(TEXT)).whitespace_nowrap().child(label).with_animation(
                        ("dial-fly", moves),
                        Animation::new(LEAVE).with_easing(ease_out_quint()),
                        move |d, t| d.left(u(x + (LABEL_X - x) * t)).w(u(w + (label_w - w) * t)).top(u(y + (3. - y) * t)).text_size(u(15. + (13. - 15.) * t)),
                    )
                });
                Some(div().absolute().top_0().left_0().child(drawer).children(flier).into_any_element())
            }
        };
        div().flex_none().relative().child(pill).children(layer.map(|l| deferred(l).with_priority(1)))
    }
}
