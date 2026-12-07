use canopen_transceiver::protocol::*;
use canopen_transceiver::session::od_text;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::*;

use super::widgets::*;
use super::{F, Main};

impl Main {
    pub(super) fn dictionary_page(&self, cx: &Context<Self>) -> impl IntoElement {
        let od = self.s.od();
        let title = match &od {
            Some((state, _)) => format!("Node {} · {}", self.s.conn.slave_node, nmt_state_name(*state)),
            None => "Connect to run this node".into(),
        };
        let keys: Vec<(u16, u8)> = od
            .as_ref()
            .map(|(_, od)| od.keys().copied().collect())
            .unwrap_or_default();
        const COLS: &[Col] = &[
            ("Object", 88.),
            ("Type", 150.),
            ("Access", 64.),
            ("Raw", 240.),
            ("Value", 0.),
        ];
        let rows = table("od", COLS, keys.len(), None, None, cx, move |m: &mut Main, i, _, cx| {
            let key = keys[i];
            let Some((_, od)) = m.s.od() else {
                return (Vec::new(), Tone::Normal);
            };
            let Some(e) = od.get(&key) else {
                return (Vec::new(), Tone::Normal);
            };
            let cells = vec![
                div()
                    .id(("od", i))
                    .cursor_pointer()
                    .on_click(cx.listener(move |m, _, w, cx| {
                        m.s.od_select(key);
                        m.sync_fields(true, w, cx);
                        cx.notify()
                    }))
                    .child(mono(format!("{:04X}:{:02X}", key.0, key.1), cx))
                    .into_any_element(),
                text(e.dtype.name()),
                text(if e.writable { "rw" } else { "ro" }),
                mono(hex(&e.value), cx),
                text(od_text(e.dtype, &e.value)),
            ];
            (
                cells,
                if m.s.od_selected == Some(key) {
                    Tone::Selected
                } else {
                    Tone::Normal
                },
            )
        });
        let selected = match self.s.od_selected {
            Some((i, s)) => format!("{i:04X}:{s:02X}"),
            None => "Click an object".into(),
        };
        v_flex()
            .size_full()
            .gap_3()
            .p_3()
            .child(
                card(
                    "Object dictionary",
                    div().text_color(cx.theme().muted_foreground).child(title),
                    rows,
                    cx,
                )
                .flex_1(),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(110.))
                            .text_color(cx.theme().muted_foreground)
                            .child(selected),
                    )
                    .child(self.input(F::OdValue).small().flex_1())
                    .child(
                        Button::new("od-set")
                            .small()
                            .primary()
                            .label("Set")
                            .on_click(Self::run(cx, |s, _| s.od_set())),
                    ),
            )
    }
}
