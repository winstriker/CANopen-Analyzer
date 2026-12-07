use canopen_transceiver::protocol::*;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::widgets::*;
use super::{F, Main, clock};

impl Main {
    pub(super) fn network_page(&self, cx: &Context<Self>) -> impl IntoElement {
        let s = &self.s;
        let nmt = card(
            "NMT",
            div(),
            v_flex()
                .p_3()
                .gap_3()
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            self.input(F::NmtNode)
                                .small()
                                .w(px(96.))
                                .disabled(s.nmt.all)
                                .prefix(caption("Node", cx)),
                        )
                        .child(
                            Checkbox::new("nmt-all")
                                .label("All nodes")
                                .checked(s.nmt.all)
                                .on_change(cx.listener(|m, on: &bool, _, cx| {
                                    m.s.nmt.all = *on;
                                    cx.notify()
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .children(NMT_COMMANDS.iter().map(|&(name, cmd)| {
                            Button::new(("nmt", cmd as u32))
                                .small()
                                .outline()
                                .label(name)
                                .on_click(Self::run(cx, move |s, _| s.send_nmt(cmd)))
                        })),
                ),
            cx,
        );
        let sync = card(
            "SYNC",
            div(),
            h_flex()
                .p_3()
                .gap_3()
                .child(
                    Button::new("sync")
                        .small()
                        .outline()
                        .label("Send")
                        .on_click(Self::run(cx, |s, _| s.send_sync())),
                )
                .child(
                    Switch::new("sync-on")
                        .label("Cyclic")
                        .checked(s.sync_on)
                        .on_change(Self::run(cx, |s, on: &bool| s.set_sync(*on))),
                )
                .child(self.input(F::SyncPeriod).small().w(px(110.)).suffix(caption("ms", cx))),
            cx,
        );

        const NODE_COLS: &[Col] = &[("Node", 64.), ("State", 160.), ("Heartbeat", 120.), ("Last EMCY", 0.)];
        let ids: Vec<u8> = s.nodes.keys().copied().collect();
        let nodes = table(
            "nodes",
            NODE_COLS,
            ids.len(),
            None,
            None,
            cx,
            move |m: &mut Main, i, _, cx| {
                let Some(n) = ids.get(i).and_then(|id| m.s.nodes.get(id)) else {
                    return (Vec::new(), Tone::Normal);
                };
                let state = n.state.map(nmt_state_name).unwrap_or_default();
                let color = match n.state {
                    Some(0x05) => cx.theme().success,
                    Some(0x04) => cx.theme().danger,
                    _ => cx.theme().warning,
                };
                let emcy = n
                    .emcy
                    .map(|(ts, code, reg)| format!("{}  code 0x{code:04X}  reg 0x{reg:02X}", clock(ts)));
                let cells = vec![
                    text(ids[i].to_string()),
                    h_flex()
                        .gap_2()
                        .when(n.state.is_some(), |d| {
                            d.child(div().size(px(8.)).rounded_full().bg(color))
                        })
                        .child(state)
                        .into_any_element(),
                    text(n.heartbeat.map(clock).unwrap_or_default()),
                    text(emcy.unwrap_or_default()),
                ];
                (cells, Tone::Normal)
            },
        );

        v_flex()
            .size_full()
            .gap_3()
            .p_3()
            .when(!s.is_slave(), |d| {
                d.child(h_flex().gap_3().items_start().child(nmt.flex_1()).child(sync))
            })
            .child(card("Nodes", div(), nodes, cx).flex_1())
    }
}
