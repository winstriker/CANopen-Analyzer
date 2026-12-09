//! Small building blocks shared by the pages and windows.

use std::ops::Range;

use canopen_transceiver::protocol::FieldKind;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// A dropdown that shows the current choice and calls `on_pick` with the chosen value.
pub(super) fn picker<V: 'static, T: Clone + PartialEq + 'static>(
    button: Button,
    options: Vec<(SharedString, T)>,
    current: Option<T>,
    view: &Entity<V>,
    on_pick: fn(&mut V, T, &mut Window, &mut Context<V>),
) -> impl IntoElement {
    let view = view.clone();
    button
        .small()
        .dropdown_caret(true)
        .dropdown_menu(move |menu, window, _| {
            options.iter().fold(menu, |menu, (name, value)| {
                let value = value.clone();
                menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(current.as_ref() == Some(&value))
                        .on_click(window.listener_for(&view, move |v, _, window, cx| {
                            on_pick(v, value.clone(), window, cx);
                            cx.notify();
                        })),
                )
            })
        })
}

/// A view with a PDO byte field to edit: (start byte, bytes, type, big-endian).
pub(super) trait FieldEditor: 'static {
    fn field_mut(&mut self) -> (&mut usize, &mut usize, &mut FieldKind, &mut bool);
}

/// Start byte, byte count, byte order and type pickers for `view`'s byte field, now `(start, len, kind, big_endian)`.
pub(super) fn field_pickers<V: FieldEditor>(
    (start, len, kind, big_endian): (usize, usize, FieldKind, bool),
    view: &Entity<V>,
    cx: &App,
) -> Div {
    h_flex()
        .gap_3()
        .child(labeled(
            "Start byte",
            picker(
                Button::new("start").label(start.to_string()).outline(),
                (0..8).map(|i| (i.to_string().into(), i)).collect(),
                Some(start),
                view,
                |v, x, _, _| {
                    let (start, len, _, _) = v.field_mut();
                    *start = x;
                    *len = (*len).min(8 - x);
                },
            ),
            cx,
        ))
        .child(labeled(
            "Bytes",
            picker(
                Button::new("len").label(len.to_string()).outline(),
                (1..=8 - start).map(|i| (i.to_string().into(), i)).collect(),
                Some(len),
                view,
                |v, x, _, _| *v.field_mut().1 = x,
            ),
            cx,
        ))
        .child(labeled(
            "Order",
            picker(
                Button::new("order")
                    .label(if big_endian { "Big-endian" } else { "Little-endian" })
                    .outline(),
                vec![("Little-endian".into(), false), ("Big-endian".into(), true)],
                Some(big_endian),
                view,
                |v, x, _, _| *v.field_mut().3 = x,
            ),
            cx,
        ))
        .child(labeled(
            "Type",
            picker(
                Button::new("kind").label(format!("{kind:?}")).outline(),
                vec![
                    ("Unsigned".into(), FieldKind::Unsigned),
                    ("Signed".into(), FieldKind::Signed),
                    ("Float".into(), FieldKind::Float),
                ],
                Some(kind),
                view,
                |v, x, _, _| {
                    let (start, len, kind, _) = v.field_mut();
                    *kind = x;
                    if x == FieldKind::Float && *len != 4 && *len != 8 {
                        *len = 4.min(8 - *start);
                    }
                },
            ),
            cx,
        ))
}

/// Small muted text: captions and input prefixes/suffixes.
pub(super) fn caption(text: &'static str, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text)
}

/// A control with a small caption above it.
pub(super) fn labeled(label: &'static str, control: impl IntoElement, cx: &App) -> Div {
    v_flex().gap_1().child(caption(label, cx)).child(control)
}

pub(super) fn card(title: &'static str, actions: impl IntoElement, body: impl IntoElement, cx: &App) -> Div {
    card_frame(card_header(title, actions, cx), body, cx)
}

/// A card's title row: title on the left, actions on the right.
pub(super) fn card_header(title: &'static str, actions: impl IntoElement, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .h(px(36.))
        .px_3()
        .gap_2()
        .justify_between()
        .bg(theme.table_head)
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.table_head_foreground)
                .child(title),
        )
        .child(h_flex().gap_1().child(actions))
}

pub(super) fn card_frame(header: Div, body: impl IntoElement, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .min_h_0()
        .border_1()
        .border_color(theme.border)
        .rounded_lg()
        .overflow_hidden()
        .child(header)
        .child(body)
}

/// Column: title and width in px (0 = take the remaining space).
pub(super) type Col = (&'static str, f32);

fn cell(width: f32) -> Div {
    let d = div().overflow_hidden().whitespace_nowrap().text_ellipsis().px_2();
    if width > 0.0 {
        d.w(px(width)).flex_none()
    } else {
        d.flex_1().min_w_0()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tone {
    Normal,
    Error,
    Tx,
    Selected,
}

/// Called with the index of a clicked table row.
pub(super) type RowClick<V> = fn(&mut V, usize, &mut Window, &mut Context<V>);

/// A virtualized table; `row` returns the cells and tone of row `i`. Rows are clickable with `on_click`;
/// wrap buttons and switches in rows with `stop_click`, or clicking them clicks the row too.
pub(super) fn table<V: 'static>(
    id: &'static str,
    cols: &'static [Col],
    count: usize,
    scroll: Option<&UniformListScrollHandle>,
    on_click: Option<RowClick<V>>,
    cx: &Context<V>,
    row: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) -> (Vec<AnyElement>, Tone) + 'static,
) -> Div {
    let theme = cx.theme();
    let header = h_flex()
        .h(px(28.))
        .flex_none()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .children(cols.iter().map(|&(title, w)| cell(w).child(title)));
    let list = uniform_list(
        id,
        count,
        cx.processor(move |v, range: Range<usize>, window, cx| {
            range
                .map(|i| {
                    let (cells, tone) = row(v, i, window, cx);
                    let theme = cx.theme();
                    let (bg, fg) = match tone {
                        Tone::Error => (theme.danger.opacity(0.18), theme.foreground),
                        Tone::Selected => (theme.table_active, theme.foreground),
                        Tone::Tx => (gpui_kit::transparent_black(), theme.info),
                        Tone::Normal => (gpui_kit::transparent_black(), theme.foreground),
                    };
                    h_flex()
                        .id(i)
                        .w_full()
                        .h(px(26.))
                        .bg(bg)
                        .text_color(fg)
                        .when(i % 2 == 1 && bg == gpui_kit::transparent_black(), |d| {
                            d.bg(theme.table_even)
                        })
                        .hover(|d| d.bg(theme.table_hover))
                        .when_some(on_click, |d, f| {
                            d.cursor_pointer()
                                .on_click(cx.listener(move |v, _, window, cx| f(v, i, window, cx)))
                        })
                        .children(cells.into_iter().zip(cols).map(|(c, &(_, w))| cell(w).child(c)))
                        .test_support() // rows can be clicked in UI tests; nothing without test-support
                })
                .collect::<Vec<_>>()
        }),
    )
    .flex_1()
    .when_some(scroll, |l, s| l.track_scroll(s));
    v_flex()
        .relative()
        .flex_1()
        .min_h_0()
        .child(header)
        .child(list)
        .when_some(scroll, |d, s| {
            d.child(Scrollbar::vertical(s).mode(ScrollbarMode::Always))
        })
}

/// `el` in a wrapper whose clicks don't reach a clickable row (gpui-kit buttons and switches let them through).
pub(super) fn stop_click(id: impl Into<ElementId>, el: impl IntoElement) -> AnyElement {
    div()
        .id(id)
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(el)
        .into_any_element()
}

pub(super) fn text(s: impl Into<SharedString>) -> AnyElement {
    s.into().into_any_element()
}

pub(super) fn mono(s: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .child(s.into())
        .into_any_element()
}
