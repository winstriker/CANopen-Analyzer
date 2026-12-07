use canopen_transceiver::protocol::*;
use canopen_transceiver::session::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::widgets::*;
use super::{F, Main, PlotTarget, clock};

impl Main {
    pub(super) fn pdo_page(&self, cx: &Context<Self>) -> impl IntoElement {
        let (view, s) = (cx.entity(), &self.s);
        let mut presets: Vec<(SharedString, Option<usize>)> = PDO_PRESETS
            .iter()
            .enumerate()
            .map(|(i, (n, _))| ((*n).into(), Some(i)))
            .collect();
        presets.push(("Custom".into(), None));
        let preset_label = s.pdo_preset.map_or("Custom", |p| PDO_PRESETS[p].0);
        let form = h_flex()
            .gap_3()
            .items_end()
            .child(labeled(
                "Preset",
                picker(
                    Button::new("preset").label(preset_label).outline(),
                    presets,
                    Some(s.pdo_preset),
                    &view,
                    |m, p, window, cx| {
                        m.s.pdo_preset = p;
                        m.s.update_pdo_cob();
                        m.sync_fields(true, window, cx);
                    },
                ),
                cx,
            ))
            .when(!s.is_slave(), |d| {
                d.child(labeled("Node", self.input(F::PdoNode).small().w(px(64.)), cx))
            })
            .child(labeled("COB-ID", self.input(F::PdoCob).small().w(px(80.)), cx))
            .child(labeled("Data", self.input(F::PdoData).small(), cx).flex_1())
            .child(
                Button::new("pdo-send")
                    .small()
                    .primary()
                    .label("Send")
                    .on_click(Self::run(cx, |s, _| s.send_pdo())),
            )
            .child(div().w(px(12.)))
            .child(labeled("Every ms", self.input(F::PdoPeriod).small().w(px(80.)), cx))
            .child(
                Button::new("pdo-add")
                    .small()
                    .ghost()
                    .icon(IconName::Plus)
                    .label("Cyclic")
                    .on_click(Self::run(cx, |s, _| s.add_pdo_job())),
            );

        const JOB_COLS: &[Col] = &[
            ("On", 48.),
            ("COB-ID", 72.),
            ("Name", 96.),
            ("Period", 72.),
            ("Sent", 72.),
            ("Data", 0.),
            ("", 40.),
        ];
        let jobs = table(
            "pdo-jobs",
            JOB_COLS,
            s.pdo_jobs.len(),
            None,
            cx,
            |m: &mut Main, i, _, cx| {
                let j = &m.s.pdo_jobs[i];
                let id = j.id;
                let cells = vec![
                    Switch::new(("pdo-on", id))
                        .checked(j.active)
                        .small()
                        .on_change(Self::run(cx, move |s, on: &bool| s.set_pdo_job(id, *on)))
                        .into_any_element(),
                    mono(format!("0x{:03X}", j.cob), cx),
                    text(describe_cob_id(j.cob)),
                    text(format!("{} ms", j.period_ms)),
                    text(j.count.to_string()),
                    mono(hex(&j.data), cx),
                    Button::new(("pdo-del", id))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("Remove")
                        .on_click(cx.listener(move |m, _, _, cx| {
                            m.s.remove_pdo_job(id);
                            cx.notify()
                        }))
                        .into_any_element(),
                ];
                (cells, Tone::Normal)
            },
        );

        const RX_COLS: &[Col] = &[
            ("COB-ID", 72.),
            ("Name", 96.),
            ("Data", 0.),
            ("Count", 72.),
            ("Period", 80.),
            ("Last", 112.),
            ("", 60.),
        ];
        let cobs: Vec<u16> = s.pdos.keys().copied().collect();
        let received = table(
            "pdo-rx",
            RX_COLS,
            cobs.len(),
            None,
            cx,
            move |m: &mut Main, i, _, cx| {
                let Some(&cob) = cobs.get(i) else {
                    return (Vec::new(), Tone::Normal);
                };
                let Some(p) = m.s.pdos.get(&cob) else {
                    return (Vec::new(), Tone::Normal);
                };
                let cells = vec![
                    mono(format!("0x{cob:03X}"), cx),
                    text(describe_cob_id(cob)),
                    mono(hex(&p.data), cx),
                    text(p.count.to_string()),
                    text(p.period_ms.map(|ms| format!("{ms:.0} ms")).unwrap_or_default()),
                    text(clock(p.last)),
                    Button::new(("pdo-plot", cob as usize))
                        .xsmall()
                        .ghost()
                        .label("Plot")
                        .on_click(cx.listener(move |m, _, _, cx| m.open_plot(PlotTarget::Pdo(cob), cx)))
                        .into_any_element(),
                ];
                (cells, Tone::Normal)
            },
        );

        v_flex()
            .size_full()
            .gap_3()
            .p_3()
            .child(form)
            .child(
                card(
                    "Cyclic",
                    Self::start_stop_all(["pdo-all-on", "pdo-all-off"], Session::set_pdo_job, cx),
                    jobs,
                    cx,
                )
                .flex_1(),
            )
            .child(
                card(
                    "Received",
                    Button::new("pdo-clear")
                        .xsmall()
                        .ghost()
                        .label("Clear")
                        .on_click(cx.listener(|m, _, _, cx| {
                            m.s.clear_pdos();
                            cx.notify()
                        })),
                    received,
                    cx,
                )
                .flex_1(),
            )
    }
}
