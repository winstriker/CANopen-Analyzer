use canopen_transceiver::protocol::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{IconName, Sizable, h_flex};
use gpui_kit::*;

use super::widgets::*;
use super::{F, Main, clock};

impl Main {
    pub(super) fn trace(&mut self, cx: &Context<Self>) -> impl IntoElement {
        self.trace_rows = (0..self.s.trace.len())
            .filter(|&i| self.s.trace_matches(&self.s.trace[i]))
            .collect();
        if self.autoscroll && !self.trace_rows.is_empty() {
            self.trace_scroll
                .scroll_to_item(self.trace_rows.len() - 1, ScrollStrategy::Top);
        }
        const COLS: &[Col] = &[
            ("Time", 112.),
            ("", 40.),
            ("COB-ID", 72.),
            ("Type", 120.),
            ("DLC", 48.),
            ("Data", 0.),
        ];
        let rows = table(
            "trace",
            COLS,
            self.trace_rows.len(),
            Some(&self.trace_scroll),
            cx,
            |m: &mut Main, i, _, cx| {
                let Some(f) = m.trace_rows.get(i).and_then(|&ix| m.s.trace.get(ix)) else {
                    return (Vec::new(), Tone::Normal);
                };
                let cells = vec![
                    text(clock(f.ts)),
                    text(if f.rx { "Rx" } else { "Tx" }),
                    mono(format!("{:03X}", f.cob_id), cx),
                    text(describe_cob_id(f.cob_id)),
                    text(f.data.len().to_string()),
                    mono(if f.rtr { "RTR".into() } else { hex(&f.data) }, cx),
                ];
                let tone = if is_error_frame(f.cob_id, &f.data) {
                    Tone::Error
                } else if !f.rx {
                    Tone::Tx
                } else {
                    Tone::Normal
                };
                (cells, tone)
            },
        );
        let s = &self.s;
        card(
            "Trace",
            h_flex()
                .gap_3()
                .child(
                    self.input(F::TraceFilter)
                        .xsmall()
                        .w(px(220.))
                        .prefix(gpui_kit::component::Icon::new(IconName::Search).xsmall())
                        .cleanable(true),
                )
                .child(
                    Switch::new("pause")
                        .small()
                        .label("Pause")
                        .checked(s.trace_paused)
                        .on_change(cx.listener(|m, on: &bool, _, cx| {
                            m.s.trace_paused = *on;
                            cx.notify()
                        })),
                )
                .child(
                    Switch::new("autoscroll")
                        .small()
                        .label("Follow")
                        .checked(self.autoscroll)
                        .on_change(cx.listener(|m, on: &bool, _, cx| {
                            m.autoscroll = *on;
                            cx.notify()
                        })),
                )
                .child(
                    Button::new("trace-clear")
                        .xsmall()
                        .ghost()
                        .label("Clear")
                        .on_click(cx.listener(|m, _, _, cx| {
                            m.s.trace.clear();
                            cx.notify()
                        })),
                ),
            rows,
            cx,
        )
        .size_full()
    }
}
