use canopen_transceiver::protocol::*;
use canopen_transceiver::session::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::widgets::*;
use super::{F, Main, PlotTarget, clock};

impl Main {
    pub(super) fn sdo_page(&self, cx: &Context<Self>) -> impl IntoElement {
        let (view, s) = (cx.entity(), &self.s);
        let types = DataType::ALL.iter().map(|t| (t.name().into(), *t)).collect();
        let common = COMMON_OBJECTS
            .iter()
            .enumerate()
            .map(|(i, (name, index, sub, _))| (format!("{index:04X}:{sub:02X}  {name}").into(), i))
            .collect();
        let busy = s.sdo_busy;
        let form = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_end()
                    .child(labeled("Node", self.input(F::SdoNode).small().w(px(64.)), cx))
                    .child(labeled("Index", self.input(F::SdoIndex).small().w(px(90.)), cx))
                    .child(labeled("Sub", self.input(F::SdoSub).small().w(px(64.)), cx))
                    .child(labeled(
                        "Type",
                        picker(
                            Button::new("dtype").label(s.sdo.dtype.name()).outline(),
                            types,
                            Some(s.sdo.dtype),
                            &view,
                            |m, t, _, _| m.s.sdo.dtype = t,
                        ),
                        cx,
                    ))
                    .child(labeled(
                        "Object",
                        picker(
                            Button::new("common").label("Common").ghost(),
                            common,
                            None,
                            &view,
                            |m, i, window, cx| {
                                m.s.pick_common(i);
                                m.sync_fields(true, window, cx);
                            },
                        ),
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(labeled("Timeout ms", self.input(F::SdoTimeout).small().w(px(80.)), cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(labeled("Value", self.input(F::SdoValue).small(), cx).flex_1())
                    .child(
                        Button::new("read")
                            .small()
                            .primary()
                            .label("Read")
                            .loading(busy)
                            .disabled(busy)
                            .on_click(Self::run(cx, |s, _| s.sdo_transfer(Op::Read))),
                    )
                    .child(
                        Button::new("write")
                            .small()
                            .outline()
                            .label("Write")
                            .disabled(busy)
                            .on_click(Self::run(cx, |s, _| s.sdo_transfer(Op::Write))),
                    )
                    .child(div().w(px(12.)))
                    .child(labeled("Every ms", self.input(F::SdoPeriod).small().w(px(80.)), cx))
                    .child(
                        Button::new("cyc-read")
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .label("Cyclic read")
                            .on_click(Self::run(cx, |s, _| s.add_sdo_job(Op::Read))),
                    )
                    .child(
                        Button::new("cyc-write")
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .label("Cyclic write")
                            .on_click(Self::run(cx, |s, _| s.add_sdo_job(Op::Write))),
                    ),
            );

        const JOB_COLS: &[Col] = &[
            ("On", 52.),
            ("Node", 52.),
            ("Op", 56.),
            ("Object", 88.),
            ("Type", 150.),
            ("Period", 80.),
            ("Count", 64.),
            ("Updated", 112.),
            ("Result", 0.),
            ("", 80.),
        ];
        let jobs = table(
            "sdo-jobs",
            JOB_COLS,
            s.sdo_jobs.len(),
            None,
            cx,
            |m: &mut Main, i, _, cx| {
                let j = &m.s.sdo_jobs[i];
                let id = j.id;
                let cells = vec![
                    Switch::new(("sdo-on", id))
                        .checked(j.active)
                        .small()
                        .on_change(Self::run(cx, move |s, on: &bool| s.set_sdo_job(id, *on)))
                        .into_any_element(),
                    text(j.node.to_string()),
                    text(if j.op == Op::Read { "read" } else { "write" }),
                    mono(format!("{:04X}:{:02X}", j.index, j.sub), cx),
                    text(j.dtype.name()),
                    text(format!("{} ms", j.period_ms)),
                    text(j.count.to_string()),
                    text(j.updated.map(clock).unwrap_or_default()),
                    div()
                        .when(!j.ok, |d| d.text_color(cx.theme().danger))
                        .child(j.result.clone())
                        .into_any_element(),
                    h_flex()
                        .when(j.plottable(), |d| {
                            d.child(
                                Button::new(("sdo-plot", id))
                                    .xsmall()
                                    .ghost()
                                    .label("Plot")
                                    .on_click(cx.listener(move |m, _, _, cx| m.open_plot(PlotTarget::Sdo(id), cx))),
                            )
                        })
                        .child(
                            Button::new(("sdo-del", id))
                                .xsmall()
                                .ghost()
                                .icon(IconName::Close)
                                .tooltip("Remove")
                                .on_click(cx.listener(move |m, _, _, cx| {
                                    m.s.remove_sdo_job(id);
                                    cx.notify()
                                })),
                        )
                        .into_any_element(),
                ];
                (cells, Tone::Normal)
            },
        );

        const LOG_COLS: &[Col] = &[
            ("Time", 112.),
            ("Node", 52.),
            ("Op", 56.),
            ("Object", 88.),
            ("Type", 150.),
            ("Result", 0.),
        ];
        let log = table(
            "sdo-log",
            LOG_COLS,
            s.sdo_log.len(),
            None,
            cx,
            |m: &mut Main, i, _, cx| {
                let e = &m.s.sdo_log[i];
                let cells = vec![
                    text(clock(e.ts)),
                    text(e.node.to_string()),
                    text(if e.op == Op::Read { "read" } else { "write" }),
                    mono(format!("{:04X}:{:02X}", e.index, e.sub), cx),
                    text(e.dtype.name()),
                    div()
                        .id(("recall", i))
                        .cursor_pointer()
                        .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Use this object").build(w, cx))
                        .on_click(cx.listener(move |m, _, w, cx| {
                            m.s.recall_log(i);
                            m.sync_fields(true, w, cx);
                            cx.notify()
                        }))
                        .child(e.result.clone())
                        .into_any_element(),
                ];
                (cells, if e.ok { Tone::Normal } else { Tone::Error })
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
                    Self::start_stop_all(["sdo-all-on", "sdo-all-off"], Session::set_sdo_job, cx),
                    jobs,
                    cx,
                )
                .flex_1(),
            )
            .child(
                card(
                    "Log",
                    Button::new("sdo-log-clear")
                        .xsmall()
                        .ghost()
                        .label("Clear")
                        .on_click(cx.listener(|m, _, _, cx| {
                            m.s.sdo_log.clear();
                            cx.notify()
                        })),
                    log,
                    cx,
                )
                .flex_1(),
            )
    }
}
