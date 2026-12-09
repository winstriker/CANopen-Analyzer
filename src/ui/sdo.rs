use canopen_transceiver::protocol::*;
use canopen_transceiver::session::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::widgets::*;
use super::{F, JobKind, Main, PlotTarget, Section, clock};

impl Main {
    /// Node, index, sub-index, type and common-object pickers of the SDO form, for the page or the job dialog.
    pub(super) fn sdo_object_fields(&self, dialog: bool, cx: &Context<Self>) -> Div {
        let (view, s) = (cx.entity(), &self.s);
        let types = DataType::ALL.iter().map(|t| (t.name().into(), *t)).collect();
        let common = COMMON_OBJECTS
            .iter()
            .enumerate()
            .map(|(i, (name, index, sub, _))| (format!("{index:04X}:{sub:02X}  {name}").into(), i))
            .collect();
        let [node, index, sub] = if dialog {
            [F::JobSdoNode, F::JobSdoIndex, F::JobSdoSub]
        } else {
            [F::SdoNode, F::SdoIndex, F::SdoSub]
        };
        h_flex()
            .gap_3()
            .items_end()
            .child(labeled("Node", self.input(node).small().w(px(64.)), cx))
            .child(labeled("Index", self.input(index).small().w(px(90.)), cx))
            .child(labeled("Sub", self.input(sub).small().w(px(64.)), cx))
            .child(labeled(
                "Type",
                picker(
                    Button::new(if dialog { "job-dtype" } else { "dtype" })
                        .label(s.sdo.dtype.name())
                        .outline(),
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
                    Button::new(if dialog { "job-common" } else { "common" })
                        .label("Common")
                        .ghost(),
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
    }

    pub(super) fn sdo_page(&mut self, cx: &Context<Self>) -> impl IntoElement {
        let busy = self.s.sdo_busy;
        let form = v_flex()
            .gap_3()
            .child(self.sdo_object_fields(false, cx).child(div().flex_1()).child(labeled(
                "Timeout ms",
                self.input(F::SdoTimeout).small().w(px(80.)),
                cx,
            )))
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
                    ),
            );
        v_flex()
            .size_full()
            .gap_3()
            .p_3()
            .child(form)
            .children(self.attached(Section::SdoJobs, cx))
            .children(self.attached(Section::SdoLog, cx))
    }

    pub(super) fn sdo_jobs(&self, cx: &Context<Self>) -> Div {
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
        let jobs =
            table(
                "sdo-jobs",
                JOB_COLS,
                self.s.sdo_jobs.len(),
                None,
                Some(|m: &mut Main, i, window, cx| {
                    if let Some(id) = m.s.sdo_jobs.get(i).map(|j| j.id) {
                        m.open_job_dialog(JobKind::Sdo, Some(id), window, cx)
                    }
                }),
                cx,
                |m: &mut Main, i, _, cx| {
                    let j = &m.s.sdo_jobs[i];
                    let id = j.id;
                    let cells =
                        vec![
                            stop_click(
                                ("sdo-on-cell", id),
                                Switch::new(("sdo-on", id))
                                    .checked(j.active)
                                    .small()
                                    .on_change(Self::run(cx, move |s, on: &bool| s.set_sdo_job(id, *on))),
                            ),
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
                            stop_click(
                                ("sdo-buttons", id),
                                h_flex()
                                    .when(j.plottable(), |d| {
                                        d.child(Button::new(("sdo-plot", id)).xsmall().ghost().label("Plot").on_click(
                                            cx.listener(move |m, _, _, cx| m.open_plot(PlotTarget::Sdo(id), cx)),
                                        ))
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
                                    ),
                            ),
                        ];
                    (cells, Tone::Normal)
                },
            );
        self.section_card(Section::SdoJobs, Self::cyclic_actions(JobKind::Sdo, cx), jobs, cx)
            .flex_1()
    }

    pub(super) fn sdo_log(&self, cx: &Context<Self>) -> Div {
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
            self.s.sdo_log.len(),
            None,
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

        self.section_card(
            Section::SdoLog,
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
        .flex_1()
    }
}
