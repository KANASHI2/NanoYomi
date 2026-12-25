//! The row above the covers: which series show, in what order, and how.

use super::{Filter, Library, PAD, Sort, select};
use crate::theme::rgb;
use crate::{ACCENT_TEXT, BODY, FAINT, HOVER, LINE, MUTED, SURFACE, TEXT, Tip, u};
use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext, Context, Div, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use std::time::{Duration, Instant};

/// More categories than this get a search field
const SEARCH_OVER: usize = 8;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Menu {
    Categories,
    Show,
    Sort,
}

/// The ticked categories. None ticked means every series.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Cats {
    pub ids: Vec<i64>,
    /// AND, so a series has to be in all of them
    pub all: bool,
}

impl Cats {
    pub fn fit(&self, categories: &[i64]) -> bool {
        let mut ids = self.ids.iter();
        match self.all {
            _ if self.ids.is_empty() => true,
            true => ids.all(|id| categories.contains(id)),
            false => ids.any(|id| categories.contains(id)),
        }
    }

    fn flip(&mut self, id: i64) {
        match self.ids.iter().position(|i| *i == id) {
            Some(i) => _ = self.ids.remove(i),
            None => self.ids.push(id),
        }
    }
}

/// "Manhwa or Weekly", or "Manhwa or 2 more" past two.
fn cats_label(names: &[&str], all: bool) -> String {
    let word = if all { "and" } else { "or" };
    match names {
        [] => "All categories".into(),
        [one] => one.to_string(),
        [a, b] => format!("{a} {word} {b}"),
        [first, rest @ ..] => format!("{first} {word} {} more", rest.len()),
    }
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::All, Filter::New, Filter::Done, Filter::Orphaned];

    fn label(self) -> &'static str {
        match self {
            Filter::All => "All series",
            Filter::New => "New chapters",
            Filter::Done => "Caught up",
            Filter::Orphaned => "Orphaned",
        }
    }
}

/// One outline around the parts of a group.
fn group() -> Div {
    div().h(u(40.)).max_w_full().p(u(3.)).rounded(u(20.)).border_1().border_color(rgb(LINE)).flex().items_center()
}

fn rule() -> Div {
    div().flex_none().w(px(1.)).h(u(16.)).mx(u(3.)).bg(rgb(LINE))
}

fn chevron(open: bool) -> impl IntoElement {
    gpui::svg()
        .path("icons/chevron.svg")
        .flex_none()
        .size(u(14.))
        .text_color(rgb(MUTED))
        .when(open, |d| d.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI))))
}

fn icon_button(id: &'static str, width: f32, tip: &'static str, icon: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .w(u(width))
        .h(u(32.))
        .rounded(u(16.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .tooltip(move |_, cx| cx.new(|_| Tip(tip.into())).into())
        .child(icon)
}

/// A row in a menu where one thing is chosen.
fn choice(label: &'static str, count: Option<usize>, on: bool) -> Stateful<Div> {
    select::row(label)
        .text_color(rgb(if on { ACCENT_TEXT } else { BODY }))
        .when(on, |d| d.bg(rgb(HOVER)))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .children(count.map(|n| select::note(n.to_string())))
}

impl Library {
    pub(super) fn passes(&self, i: usize, filter: Filter, cx: &App) -> bool {
        match filter {
            Filter::All => true,
            Filter::New => self.stats[i].unread > 0,
            Filter::Done => self.stats[i].caught_up,
            Filter::Orphaned => self.registry.read(cx).orphaned(&self.series[i].source),
        }
    }

    fn toggle_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        // The click that closes a menu also lands on its button
        let just_closed = self.menu_closed.is_some_and(|(m, t)| m == menu && t.elapsed() < Duration::from_millis(300));
        if self.menu == Some(menu) || just_closed {
            return self.close_menu(window, cx);
        }
        self.menu = Some(menu);
        if menu == Menu::Categories && self.shelves.len() > SEARCH_OVER {
            self.menu_prev = window.focused(cx);
            self.cat_search.update(cx, |t, cx| {
                t.clear(cx);
                t.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        self.menu_closed = Some((menu, Instant::now()));
        // Something else may have the keyboard by now
        let typing = self.cat_search.read(cx).is_focused(window);
        if let Some(prev) = self.menu_prev.take().filter(|_| typing) {
            window.focus(&prev, cx);
        }
        self.cat_search.update(cx, |t, cx| t.clear(cx));
        self.refill_shelf(cx);
        cx.notify();
    }

    /// Waits for the menu to close, so it stays put.
    fn refill_shelf(&mut self, cx: &mut Context<Self>) {
        if self.menu == Some(Menu::Categories) || self.shelf_cats == self.cats {
            return;
        }
        self.shelf_cats = self.cats.clone();
        self.data_gen += 1;
        self.shelf_anim = None;
        self.shelf_scroll.set_offset(Default::default());
        cx.notify();
    }

    fn edit_cats(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Cats)) {
        edit(&mut self.cats);
        self.relayout = true;
        self.refill_shelf(cx);
        cx.notify();
    }

    fn found_cats(&self, cx: &App) -> Vec<(i64, String)> {
        let query = self.cat_search.read(cx).text.trim().to_lowercase();
        self.shelves.iter().filter(|c| c.name.to_lowercase().contains(&query)).map(|c| (c.id, c.name.clone())).collect()
    }

    /// Enter ticks the first category found.
    pub(super) fn tick_first(&mut self, cx: &mut Context<Self>) {
        if self.cat_search.read(cx).text.trim().is_empty() {
            return;
        }
        if let Some((id, _)) = self.found_cats(cx).into_iter().next() {
            self.edit_cats(cx, |c| c.flip(id));
        }
    }

    /// A menu button, with a cross once something is set.
    fn part(&self, menu: Menu, id: &'static str, label: impl Into<SharedString>, clear: Option<AnyElement>, panel: Option<AnyElement>, cx: &mut Context<Self>) -> Div {
        let (open, set) = (self.menu == Some(menu), clear.is_some());
        let button = div()
            .id(id)
            .min_w_0()
            .max_w(u(230.))
            .h(u(32.))
            .pl(u(13.))
            .pr(u(if set { 2. } else { 11. }))
            .flex()
            .items_center()
            .gap(u(7.))
            .cursor_pointer()
            .text_size(u(13.))
            .text_color(rgb(if set { TEXT } else { BODY }))
            .when(set, |d| d.font_weight(FontWeight::SEMIBOLD))
            .when(!set, |d| d.hover(|s| s.text_color(rgb(TEXT))))
            .child(div().min_w_0().truncate().child(label.into()))
            .when(!set, |d| d.child(chevron(open)))
            .on_click(cx.listener(move |this, _, window, cx| this.toggle_menu(menu, window, cx)));
        div().relative().min_w_0().flex().rounded(u(16.)).when(set || open, |d| d.bg(rgb(HOVER))).child(button).children(clear).children(panel)
    }

    /// Opens under its button, over the covers.
    fn panel(&self, width: f32, cx: &mut Context<Self>, fill: impl FnOnce(Stateful<Div>) -> Stateful<Div>) -> AnyElement {
        let panel = div()
            .id("controls-menu")
            .occlude()
            .w(u(width))
            .p(u(5.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .map(fill)
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_menu(window, cx)));
        let panel = panel.relative().with_animation("controls-menu-in", Animation::new(Duration::from_millis(140)).with_easing(gpui::ease_out_quint()), |d, t| {
            d.opacity(t).top(u(-6. * (1. - t)))
        });
        let panel = gpui::anchored().snap_to_window_with_margin(u(8.)).child(panel);
        div().absolute().top(u(42.)).left(u(-4.)).child(gpui::deferred(panel).with_priority(1)).into_any_element()
    }

    fn categories_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let none = self.cats.ids.is_empty();
        let join = |label: &'static str, all: bool| {
            let on = self.cats.all == all;
            div()
                .id(label)
                .h(u(24.))
                .px(u(11.))
                .rounded(u(12.))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(u(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .map(|d| if on { d.bg(rgb(crate::theme::SEL)).text_color(rgb(crate::theme::ON_SEL)) } else { d.text_color(rgb(MUTED)).hover(|s| s.text_color(rgb(TEXT))) })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.edit_cats(cx, |c| c.all = all)))
        };
        let head = div()
            .flex()
            .items_center()
            .gap(u(8.))
            .child(choice("All categories", None, none).flex_1().on_click(cx.listener(|this, _, _, cx| this.edit_cats(cx, |c| c.ids.clear()))))
            .child(
                // It only matters with two ticked
                div().flex_none().mr(u(3.)).p(u(2.)).rounded(u(15.)).border_1().border_color(rgb(LINE)).flex().when(self.cats.ids.len() < 2, |d| d.opacity(0.5)).child(join("AND", true)).child(join("OR", false)),
            );
        let found = self.found_cats(cx);
        let nothing = found.is_empty();
        let rows: Vec<AnyElement> = found
            .into_iter()
            .map(|(id, name)| {
                let on = self.cats.ids.contains(&id);
                let count = self.series[..self.library_len].iter().filter(|s| s.categories.contains(&id)).count();
                select::row(("filter-category", id as usize))
                    .text_color(rgb(if count > 0 { TEXT } else { FAINT }))
                    .child(select::checkbox(on, false).when(!on, |d| d.border_color(rgb(FAINT))))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(select::note(count.to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_cats(cx, |c| c.flip(id))))
                    .into_any_element()
            })
            .collect();
        let search = (self.shelves.len() > SEARCH_OVER).then(|| div().px(u(5.)).pb(u(5.)).child(self.cat_search.clone()));
        // The first Escape clears the search
        let on_key = cx.listener(|this, ev: &KeyDownEvent, window, cx| {
            if ev.keystroke.key == "escape" && this.cat_search.read(cx).text.is_empty() {
                cx.stop_propagation();
                this.close_menu(window, cx);
            }
        });
        self.panel(264., cx, |d| {
            d.capture_key_down(on_key)
                .child(head)
                .child(div().h(px(1.)).my(u(5.)).bg(rgb(LINE)))
                .children(search)
                .child(
                    div()
                        .id("filter-categories")
                        .max_h(u(252.))
                        .overflow_y_scroll()
                        .children(rows)
                        .when(nothing, |d| d.child(div().px(u(12.)).py(u(7.)).text_size(u(13.)).text_color(rgb(MUTED)).child("No category by that name"))),
                )
        })
    }

    fn show_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mine: Vec<usize> = (0..self.library_len).filter(|&i| self.cats.fit(&self.series[i].categories)).collect();
        let rows = Filter::ALL.map(|filter| {
            let count = mine.iter().filter(|&&i| self.passes(i, filter, cx)).count();
            choice(filter.label(), Some(count), filter == self.filter).on_click(cx.listener(move |this, _, window, cx| {
                this.set_filter(filter, cx);
                this.close_menu(window, cx);
            }))
        });
        self.panel(200., cx, |d| d.children(rows))
    }

    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.relayout = true;
        cx.notify();
    }

    fn sort_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = Sort::ALL.map(|sort| {
            choice(sort.label(), None, sort == self.sort).on_click(cx.listener(move |this, _, window, cx| {
                // A different sort starts in its normal order
                this.reversed &= this.sort == sort;
                this.sort = sort;
                this.relayout = true;
                this.close_menu(window, cx);
            }))
        });
        self.panel(170., cx, |d| d.children(rows))
    }

    pub(super) fn controls(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let cross = || gpui::svg().path("icons/win-close.svg").size(u(10.)).text_color(rgb(MUTED));
        let names: Vec<&str> = self.shelves.iter().filter(|c| self.cats.ids.contains(&c.id)).map(|c| c.name.as_str()).collect();
        let label = cats_label(&names, self.cats.all);
        let categories = (!self.shelves.is_empty()).then(|| {
            let clear = (!self.cats.ids.is_empty()).then(|| {
                icon_button("clear-categories", 30., "Show all categories", cross()).on_click(cx.listener(|this, _, _, cx| this.edit_cats(cx, |c| c.ids.clear()))).into_any_element()
            });
            let panel = (self.menu == Some(Menu::Categories)).then(|| self.categories_menu(cx));
            self.part(Menu::Categories, "categories-filter", label, clear, panel, cx)
        });
        let clear = (self.filter != Filter::All).then(|| {
            icon_button("clear-filter", 30., "Show all series", cross()).on_click(cx.listener(|this, _, _, cx| this.set_filter(Filter::All, cx))).into_any_element()
        });
        let panel = (self.menu == Some(Menu::Show)).then(|| self.show_menu(cx));
        let show = self.part(Menu::Show, "show-filter", self.filter.label(), clear, panel, cx).flex_none();
        let filters = group().when_some(categories, |d, c| d.child(c).child(rule())).child(show);

        let panel = (self.menu == Some(Menu::Sort)).then(|| self.sort_menu(cx));
        let arrow = gpui::svg()
            .path("icons/arrow-down.svg")
            .size(u(14.))
            .text_color(rgb(MUTED))
            .when(self.reversed, |d| d.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI))));
        let sort = group()
            .flex_none()
            .child(self.part(Menu::Sort, "sort", self.sort.label(), None, panel, cx))
            .child(rule())
            .child(icon_button("sort-direction", 34., self.sort.directions()[usize::from(self.reversed)], arrow).on_click(cx.listener(|this, _, _, cx| {
                this.reversed = !this.reversed;
                this.relayout = true;
                cx.notify();
            })));
        let layout = self.layout_switch.render("layout", cx.listener(|this, i: &usize, _, cx| {
            this.layout_switch.pick(*i);
            this.as_list = *i == 1;
            this.relayout = true;
            cx.notify();
        }));
        div()
            .w_full()
            .px(u(PAD))
            .pt(u(36.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(10.))
            .child(filters)
            .child(self.flow.piece(crate::flow::PIECE, div().ml_auto().flex().gap(u(10.)).child(sort).child(layout)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Cats, cats_label};

    #[test]
    fn and_needs_every_ticked_category_and_or_needs_one() {
        let mut cats = Cats::default();
        assert!(cats.fit(&[]) && cats.fit(&[3]));
        cats.flip(1);
        cats.flip(2);
        assert!(cats.fit(&[2]) && cats.fit(&[1, 2]) && !cats.fit(&[3]) && !cats.fit(&[]));
        cats.all = true;
        assert!(cats.fit(&[2, 3, 1]) && !cats.fit(&[2]) && !cats.fit(&[]));
        cats.flip(1);
        assert!(cats.fit(&[2]));
    }

    #[test]
    fn the_button_names_what_is_ticked() {
        assert_eq!(cats_label(&[], false), "All categories");
        assert_eq!(cats_label(&["Manhwa"], true), "Manhwa");
        assert_eq!(cats_label(&["Manhwa", "Weekly"], false), "Manhwa or Weekly");
        assert_eq!(cats_label(&["Manhwa", "Weekly", "Josei"], true), "Manhwa and 2 more");
    }
}
