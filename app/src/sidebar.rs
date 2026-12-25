//! The left rail: reading views, your sources, and the app's own pages. Collapses to short labels.

use crate::store::SyncStatus;
use crate::*;
use gpui::{Animation, AnimationExt, AnimationPhase, SpringAnimation, SpringConfig, StyledImage};

pub const WIDE: f32 = 232.;
pub const NARROW: f32 = 64.;

struct Tip(SharedString);

/// The source being dragged, and whether it is in the pinned group
struct Dragged(String, bool);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px(u(8.)).py(u(4.)).rounded(u(6.)).bg(rgb(SURFACE)).border_1().border_color(rgb(LINE)).text_size(u(12.)).text_color(rgb(TEXT)).child(self.0.clone())
    }
}

/// A row with a short label that stays when collapsed and a long one that hides.
pub(crate) fn item(id: impl Into<gpui::ElementId>, short: AnyElement, label: SharedString, on: bool, narrow: bool) -> gpui::Stateful<gpui::Div> {
    let tip = label.clone();
    div()
        .id(id)
        .flex_none()
        .h(u(32.))
        .px(u(10.))
        .rounded(u(7.))
        .flex()
        .items_center()
        .gap(u(10.))
        .when(narrow, |d| d.justify_center().px_0())
        .cursor_pointer()
        .text_color(rgb(if on { TEXT } else { BODY }))
        .when(on, |d| d.bg(rgb(crate::theme::NAV)).font_weight(FontWeight::MEDIUM))
        .hover(|s| s.bg(rgb(HOVER)))
        .child(short)
        .when(!narrow, |d| d.child(div().flex_1().min_w_0().truncate().child(label)))
        .when(narrow, |d| d.tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into()))
}

const MOVE: std::time::Duration = std::time::Duration::from_millis(320);

/// Remembers where rows sat last frame so a pin change can slide them from there
#[derive(Default)]
pub(crate) struct Reflow {
    pins: Option<Vec<String>>,
    at: std::collections::HashMap<String, f32>,
    from: std::collections::HashMap<String, f32>,
    changed: Vec<String>,
    moves: usize,
    since: Option<std::time::Instant>,
}

impl Reflow {
    pub(crate) fn step(&mut self, pins: &[String], rows: impl IntoIterator<Item = (String, f32)>) {
        let rows: std::collections::HashMap<String, f32> = rows.into_iter().collect();
        if let Some(old) = self.pins.as_ref().filter(|old| old.as_slice() != pins) {
            self.changed = old.iter().filter(|p| !pins.contains(p)).chain(pins.iter().filter(|p| !old.contains(p))).cloned().collect();
            self.from = rows.iter().filter_map(|(k, y)| Some((k.clone(), self.at.get(k)? - y))).collect();
            self.moves += 1;
            self.since = Some(std::time::Instant::now());
        } else if self.since.is_some_and(|t| t.elapsed() > MOVE) {
            // A row drawn again later must not replay the slide
            self.from.clear();
        }
        self.pins = Some(pins.to_vec());
        self.at = rows;
    }

    /// The row that was just pinned or unpinned travels above the others on a solid background
    pub(crate) fn slide(&self, key: &str, pkg: &str, bg: u32, row: AnyElement) -> AnyElement {
        let dy = self.from.get(key).copied().unwrap_or(0.);
        // Ends a little early so the row is back in the list, and clipped by it, when the slide stops
        let lifted = dy != 0. && self.changed.iter().any(|p| p == pkg) && self.since.is_some_and(|t| t.elapsed() + std::time::Duration::from_millis(40) < MOVE);
        let moving = div()
            .flex_none()
            .relative()
            .rounded(u(7.))
            .when(lifted, |d| d.bg(rgb(bg)))
            .child(row)
            .with_animation(SharedString::from(format!("move-{key}-{}", self.moves)), Animation::new(MOVE).with_easing(gpui::ease_in_out), move |d, t| d.top(u(dy * (1. - t))));
        if lifted { gpui::deferred(moving).with_priority(1).into_any_element() } else { moving.into_any_element() }
    }
}

pub(crate) fn grip(rest: f32) -> impl IntoElement {
    let dots = || div().flex().flex_col().gap(u(2.)).children((0..3).map(|_| div().size(u(2.)).rounded(u(1.)).bg(rgb(FAINT))));
    div()
        .flex_none()
        .flex()
        .gap(u(2.))
        .cursor(gpui::CursorStyle::OpenHand)
        .opacity(rest)
        .group_hover("source-row", |s| s.opacity(1.))
        .child(dots())
        .child(dots())
}

pub(crate) fn ja(text: &'static str, on: bool, narrow: bool) -> AnyElement {
    div()
        .font_family(CJK)
        .text_size(u(if narrow { 12. } else { 11. }))
        .text_color(rgb(if on { TEXT } else if narrow { MUTED } else { FAINT }))
        .when(!narrow, |d| d.w(u(26.)))
        .child(text)
        .into_any_element()
}

/// Settles in about 0.7 seconds without a bounce
const TIP: SpringConfig = SpringConfig::new(144., 24., 1.);

/// How far down the hat sits and its tilt in degrees
fn hat(on: bool, t: f32) -> (f32, f32) {
    let stops: &[(f32, f32, f32)] = if on {
        // Lifts, dips too far, then rests on the glasses
        &[(0., -1., 0.), (0.79, -4., 7.), (0.98, 4., -11.), (1., 3., -8.)]
    } else {
        &[(0., -1., 0.), (1., 3., -8.)]
    };
    let i = stops[1..stops.len() - 1].iter().take_while(|s| s.0 < t).count();
    let (a, b) = (stops[i], stops[i + 1]);
    let k = (t - a.0) / (b.0 - a.0);
    (a.1 + (b.1 - a.1) * k, a.2 + (b.2 - a.2) * k)
}

/// The hat and glasses, drawn part way between off and on
pub(crate) fn spy(on: bool, t: f32, color: gpui::Rgba, size: f32) -> gpui::Div {
    let (drop, tilt) = hat(on, t);
    let layer = |path: &'static str| gpui::svg().path(path).absolute().top_0().left_0().size(u(size)).text_color(color);
    let tip = gpui::Transformation::translate(gpui::point(px(0.), u(drop * size / 24.))).with_rotation(gpui::radians(tilt.to_radians()));
    div()
        .relative()
        .flex_none()
        .size(u(size))
        .child(layer("icons/spy-hat.svg").with_transformation(tip))
        .child(layer("icons/spy-glasses.svg"))
        .child(layer("icons/spy-lenses.svg").opacity(((t - 0.9) * 10.).max(0.)))
}

fn incognito(on: bool, narrow: bool) -> gpui::Stateful<gpui::Div> {
    let height = if narrow { 32. } else { 44. };
    let content = div().relative().size_full().flex().items_center().gap(u(10.)).map(|d| if narrow { d.justify_center() } else { d.px(u(10.)) });
    let content = content.with_spring("incognito-tip", SpringAnimation::new(TIP).to(AnimationPhase::from(on)), move |d, phase| {
        let t = phase.interpolate_clamped(0., 1.);
        let tint = |from, to| phase.interpolate_clamped(rgb(from), rgb(to));
        // The wash spreads out from the kanji, or the icon when collapsed
        let spread = (t * 1.25).min(1.);
        let (origin, ratio) = if narrow { (0.5, 1.25) } else { (0.11, 4.7) };
        let tall = (spread * ratio).min(1.);
        let wash = div()
            .absolute()
            .left(gpui::relative(origin * (1. - spread)))
            .top(gpui::relative((1. - tall) / 2.))
            .w(gpui::relative(spread))
            .h(gpui::relative(tall))
            .rounded(u(22. - 15. * spread))
            .bg(rgb(crate::theme::WASH));
        let caption = div().h(u(13.)).overflow_hidden().font_family(crate::fonts::mono()).text_size(u(10.5)).line_height(u(13.)).text_color(tint(FAINT, BODY)).child(
            div().relative().top(u(-13. * t)).child(div().h(u(13.)).child("saving history")).child(div().h(u(13.)).child("history paused")),
        );
        let color = tint(FAINT, ACCENT_TEXT);
        d.child(wash)
            .when(!narrow, |d| {
                d.child(div().relative().flex_none().w(u(26.)).font_family(CJK).text_size(u(11.)).text_color(color).child("秘密")).child(
                    div().relative().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().line_height(u(17.)).font_weight(FontWeight::MEDIUM).text_color(tint(BODY, TEXT)).child("Incognito").child(caption.font_weight(FontWeight::NORMAL)),
                )
            })
            .child(spy(on, t, color, 22.))
    });
    div()
        .id("side-incognito")
        .h(u(height))
        .rounded(u(7.))
        .overflow_hidden()
        .cursor_pointer()
        .bg(rgb(crate::theme::INSET))
        .hover(|s| s.bg(rgb(HOVER)))
        .child(content)
        .when(narrow, |d| d.tooltip(|_, cx| cx.new(|_| Tip("Incognito".into())).into()))
}

fn label(text: &'static str) -> impl IntoElement {
    div().flex_none().px(u(10.)).pb(u(6.)).font_family(crate::fonts::mono()).text_size(u(10.5)).text_color(rgb(FAINT)).child(text)
}

impl Root {
    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let on = !self.store.read(cx).prefs().sidebar_collapsed;
        self.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.sidebar_collapsed = on));
        self.sidebar_slide = crate::flow::start();
        cx.notify();
    }

    fn pin_menu(&self, id: String, pkg: String, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let prefs = self.store.read(cx).prefs();
        let pin = if prefs.pinned.contains(&pkg) { "Unpin" } else { "Pin to top" };
        let pause = if prefs.paused_sources.contains(&id) { "Resume update checks" } else { "Pause update checks" };
        let entry = |id: &'static str, text: &'static str| div().id(id).px(u(12.)).py(u(7.)).rounded(u(6.)).text_size(u(13.)).cursor_pointer().hover(|s| s.bg(rgb(HOVER))).child(text);
        let menu = div()
            .id("pin-menu")
            .occlude()
            .w(u(190.))
            .p(u(5.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .child(entry("pin-toggle", pin).on_click(cx.listener(move |this, _, _, cx| {
                this.pin_menu = None;
                this.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.toggle_pin(&pkg)));
                cx.notify();
            })))
            .child(entry("pause-toggle", pause).on_click(cx.listener(move |this, _, _, cx| {
                this.pin_menu = None;
                this.store.update(cx, |s, cx| s.edit_prefs(cx, |p| store::flip(&mut p.paused_sources, id.clone())));
                cx.notify();
            })))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.pin_menu = None;
                cx.notify();
            }));
        gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(u(8.)).child(menu)).with_priority(2).into_any_element()
    }

    pub(crate) fn sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = self.store.read(cx).prefs().sidebar_collapsed;
        let in_screen = self.migrate.is_none();
        let sources = self.registry.read(cx).browsable(self.store.read(cx));
        let registry = self.registry.read(cx);
        let mut icon_urls: std::collections::HashMap<String, String> = registry.index.iter().flat_map(|i| i.iter()).map(|e| (e.pkg.clone(), e.icon_url.clone())).collect();
        for (pkg, icon) in &registry.icons {
            icon_urls.entry(pkg.clone()).or_insert_with(|| icon.clone());
        }
        let icons: Vec<Option<std::sync::Arc<gpui::RenderImage>>> = sources
            .iter()
            .map(|s| {
                let url = icon_urls.get(&s.pkg).filter(|u| !u.is_empty());
                self.icons.get(&self.cache, Some(crate::covers::Fetch::Icon), url.map(String::as_str), |r: &mut Root| &mut r.icons, cx)
            })
            .collect();
        let nav = |tab: Tab, jp: &'static str, en: &'static str, cx: &mut Context<Self>| {
            let on = in_screen && self.tab == tab;
            item(en, ja(jp, on, narrow), en.into(), on, narrow).on_click(cx.listener(move |this, _, window, cx| this.show(tab, window, cx)))
        };

        let browsing = in_screen && self.tab == Tab::Browse;
        let current = self.browse.read(cx).source_id().map(str::to_string);
        let order: Vec<String> = sources.iter().map(|s| s.id.clone()).collect();
        let pins = self.store.read(cx).prefs().pinned.clone();
        let paused_sources = self.store.read(cx).prefs().paused_sources.clone();
        let pinned = sources.iter().filter(|s| pins.contains(&s.pkg)).count();
        let divided = pinned > 0 && pinned < sources.len();
        let divider_h = if narrow { 13. } else { 34. };
        let keys: Vec<(String, String)> = sources.iter().map(|s| (s.id.clone(), s.pkg.clone())).collect();
        let mut y = 0.;
        let mut at = vec![];
        for (i, (id, _)) in keys.iter().enumerate() {
            if divided && i == pinned {
                at.push((String::new(), y));
                y += divider_h + 2.;
            }
            at.push((id.clone(), y));
            y += 34.;
        }
        self.side_moves.step(&pins, at);
        let mut source_rows: Vec<AnyElement> = sources
            .into_iter()
            .zip(icons)
            .map(|(s, icon)| {
                let on = browsing && current.as_deref() == Some(s.id.as_str());
                let initial = s.name.chars().next().unwrap_or('?').to_uppercase().to_string();
                let short = match (narrow, icon) {
                    (true, icon) => div()
                        .flex_none()
                        .size(u(24.))
                        .rounded(u(12.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgb(if on { ACCENT } else { LINE }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(u(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if on { TEXT } else { MUTED }))
                        .map(|d| match icon {
                            Some(image) => d.child(gpui::img(image).size_full().object_fit(gpui::ObjectFit::Cover)),
                            None => d.child(initial),
                        })
                        .into_any_element(),
                    (false, Some(image)) => div()
                        .flex_none()
                        .size(u(18.))
                        .rounded(u(4.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgb(if on { ACCENT } else { LINE }))
                        .child(gpui::img(image).size_full().object_fit(gpui::ObjectFit::Cover))
                        .into_any_element(),
                    (false, None) => div().flex_none().size(u(6.)).rounded(u(3.)).bg(rgb(if on { ACCENT } else { LINE })).into_any_element(),
                };
                let (id, menu_id) = (s.id.clone(), s.id.clone());
                let name: SharedString = s.label().into();
                let paused = paused_sources.contains(&s.id);
                let (grab, target, ids) = (s.id.clone(), s.id.clone(), order.clone());
                let (here, line) = (s.id.clone(), order.clone());
                let (pin, pkg) = (pins.contains(&s.pkg), s.pkg.clone());
                item(SharedString::from(format!("side-{}", s.id)), short, name.clone(), on, narrow)
                    .group("source-row")
                    .when(paused && !on, |d| d.text_color(rgb(FAINT)))
                    .when(paused && narrow, |d| d.opacity(0.5))
                    .when(paused && !narrow, |d| d.child(gpui::svg().path("icons/pause.svg").flex_none().size(u(12.)).text_color(rgb(FAINT))))
                    .when(!narrow, |d| d.child(grip(0.35)))
                    .on_drag(Dragged(grab, pin), move |_, _, _, cx| cx.new(|_| Tip(name.clone())))
                    .drag_over::<Dragged>(move |d, from, _, _| {
                        let at = |id: &str| line.iter().position(|i| i == id);
                        if from.0 == here || from.1 != pin {
                            d
                        } else if at(&from.0) < at(&here) {
                            d.border_b_2().border_color(rgb(ACCENT))
                        } else {
                            d.border_t_2().border_color(rgb(ACCENT))
                        }
                    })
                    .on_drop(cx.listener(move |this, from: &Dragged, _, cx| {
                        if from.1 != pin {
                            return;
                        }
                        let mut ids = ids.clone();
                        let (Some(a), Some(b)) = (ids.iter().position(|i| *i == from.0), ids.iter().position(|i| *i == target)) else { return };
                        let moved = ids.remove(a);
                        ids.insert(b, moved);
                        this.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.source_order = ids));
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show(Tab::Browse, window, cx);
                        this.browse.update(cx, |b, cx| b.select(&id, cx));
                    }))
                    .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        this.pin_menu = Some((menu_id.clone(), pkg.clone(), ev.position));
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        source_rows = source_rows.into_iter().zip(&keys).map(|(row, (id, pkg))| self.side_moves.slide(id, pkg, crate::PANEL_BG, row)).collect();
        if divided {
            let divider = div().flex_none().h(u(divider_h)).map(|d| {
                if narrow {
                    d.flex().items_center().px(u(10.)).child(div().w_full().h(gpui::px(1.)).bg(rgb(RULE)))
                } else {
                    d.pt(u(12.)).child(label("SOURCES"))
                }
            });
            source_rows.insert(pinned, self.side_moves.slide("", "", crate::PANEL_BG, divider.into_any_element()));
        }
        let pin_menu = self.pin_menu.clone().map(|(id, pkg, at)| self.pin_menu(id, pkg, at, cx));

        let sync = match &self.store.read(cx).sync_status {
            SyncStatus::Idle => None,
            SyncStatus::Syncing => Some((crate::theme::BUSY, "Syncing…".to_string())),
            SyncStatus::Done(ms) => Some((crate::theme::OK, format!("Synced {}", store::ago(*ms, store::now_ms())))),
            SyncStatus::Failed(_) => Some((crate::theme::BAD_DOT, "Sync failed".to_string())),
        };

        let search = div()
            .id("side-search")
            .flex_none()
            .h(u(34.))
            .px(u(10.))
            .rounded(u(8.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(crate::theme::INSET))
            .flex()
            .items_center()
            .gap(u(8.))
            .when(narrow, |d| d.justify_center().px_0())
            .text_color(rgb(MUTED))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(HOVER)))
            .child(search_icon())
            .when(!narrow, |d| {
                d.child(div().flex_1().child("Search")).child(
                    div().font_family(crate::fonts::mono()).text_size(u(11.)).text_color(rgb(FAINT)).px(u(5.)).border_1().border_color(rgb(LINE)).rounded(u(4.)).child(if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl K" }),
                )
            })
            .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx)));

        let brand = div()
            .flex()
            .items_center()
            .justify_between()
            .when(narrow, |d| d.flex_col().gap(u(10.)))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .when(!narrow, |d| d.px(u(8.)))
                    .child(div().font_family(CJK).font_weight(FontWeight::BLACK).text_size(u(22.)).text_color(rgb(crate::theme::BAR)).child("読"))
                    .when(!narrow, |d| d.child(div().font_family(crate::fonts::display()).font_weight(FontWeight::BLACK).text_size(u(24.)).child("NANO"))),
            )
            .child(
                div()
                    .id("collapse")
                    .size(u(28.))
                    .rounded(u(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .child(gpui::svg().path("icons/sidebar.svg").size(u(16.)).text_color(rgb(FAINT)))
                    .tooltip(move |_, cx| {
                        let key = if cfg!(target_os = "macos") { "⌘\\" } else { "Ctrl \\" };
                        cx.new(|_| Tip(format!("{} sidebar ({key})", if narrow { "Expand" } else { "Collapse" }).into())).into()
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
            );

        let incognito_on = self.store.read(cx).prefs().incognito;
        let incognito = incognito(incognito_on, narrow).on_click(cx.listener(|this, _, _, cx| {
            this.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.incognito = !p.incognito));
            cx.notify();
        }));
        let (from, to) = if narrow { (WIDE, NARROW) } else { (NARROW, WIDE) };
        let w = from + (to - from) * crate::flow::progress_of(self.sidebar_slide);
        set_sidebar_width(to);
        crate::theme::side(div(), false)
            .flex_none()
            .overflow_hidden()
            .when(crate::theme::floating(), |d| d.ml(u(crate::theme::MARGIN)))
            .flex()
            .flex_col()
            .gap(u(18.))
            .px(u(12.))
            .pt(u(18.))
            .pb(u(14.))
            .child(brand)
            .child(search)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(2.))
                    .when(!narrow, |d| d.child(label("READING")))
                    .child(nav(Tab::Library, "書庫", "Library", cx))
                    .child(nav(Tab::Updates, "新着", "Updates", cx))
                    .child(nav(Tab::History, "履歴", "History", cx))
                    .child(nav(Tab::Saved, "取得", "Downloaded", cx)),
            )
            .when(source_rows.is_empty(), |d| d.child(div().flex_1()))
            .when(!source_rows.is_empty(), |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .when(!narrow, |d| d.child(label(if pinned > 0 { "PINNED" } else { "SOURCES" })))
                        .child(div().id("side-sources").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.side_scroll).flex().flex_col().gap(u(2.)).children(source_rows))
                        .child(crate::scrollbar::scrollbar_beside(self.side_scroll.clone())),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(2.))
                    .child(nav(Tab::Downloads, "保存", "Downloads", cx))
                    .child(nav(Tab::Extensions, "拡張", "Extensions", cx))
                    .child(nav(Tab::Settings, "設定", "Settings", cx)),
            )
            .child(
                div()
                    .pt(u(8.))
                    .border_t_1()
                    .border_color(rgb(RULE))
                    .child(incognito),
            )
            .children(sync.map(|(color, text)| {
                div()
                    .mt(u(-12.))
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .pt(u(8.))
                    .px(u(10.))
                    .when(narrow, |d| d.justify_center().px_0())
                    .border_t_1()
                    .border_color(rgb(RULE))
                    .font_family(crate::fonts::mono())
                    .text_size(u(11.))
                    .text_color(rgb(FAINT))
                    .child(div().flex_none().size(u(6.)).rounded(u(3.)).bg(rgb(color)))
                    .when(!narrow, |d| d.child(text))
            }))
            .children(pin_menu)
            .w(u(w))
    }
}

#[cfg(test)]
mod tests {
    use super::{Reflow, hat};

    #[test]
    fn rows_slide_from_where_they_were_only_on_a_pin_change() {
        let rows = |a: &str, b: &str| [(a.to_string(), 0.), (b.to_string(), 34.)];
        let mut r = Reflow::default();
        r.step(&[], rows("one", "two"));
        r.step(&[], rows("two", "one"));
        assert!(r.from.is_empty(), "dragging a row doesn't slide");
        r.step(&["one".into()], rows("one", "two"));
        assert_eq!((r.from["one"], r.from["two"]), (34., -34.));
        assert_eq!(r.changed, ["one"]);
    }

    #[test]
    fn the_hat_rests_in_the_same_place_either_way() {
        for on in [true, false] {
            assert_eq!(hat(on, 0.), (-1., 0.));
            assert_eq!(hat(on, 1.), (3., -8.));
        }
        assert!(hat(true, 0.79).1 > 6.9, "it lifts before it dips");
    }
}
