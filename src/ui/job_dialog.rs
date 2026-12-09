//! The dialog that sets up a new cyclic SDO or PDO, or edits one. Its inputs edit the page's form (the same
//! session fields); to edit a job, the job is loaded into the form and the form is put back when the dialog
//! closes (`Main::tick`).

use canopen_transceiver::protocol::hex;
use canopen_transceiver::session::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::dialog::{Dialog, DialogFooter};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::widgets::*;
use super::{F, JobKind, Main};

impl Main {
    /// Opens the dialog for a new job, or for job `edit`.
    pub(super) fn open_job_dialog(
        &mut self,
        kind: JobKind,
        edit: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // From a dragged-out card: the dialog opens in the main window, where its inputs and `tick` live
        if window.window_handle() != self.main_window {
            let (main, handle) = (cx.entity(), self.main_window);
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    main.update(cx, |m, cx| m.open_job_dialog(kind, edit, window, cx))
                });
            });
            return;
        }
        if let Some(id) = edit {
            let found = match kind {
                JobKind::Sdo => self.s.edit_sdo_job(id).map(|op| self.job_op = op).is_some(),
                JobKind::Pdo => self.s.edit_pdo_job(id),
            };
            if !found {
                return;
            }
            self.sync_fields(true, window, cx);
        }
        let main = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            main.update(cx, |m, cx| m.job_dialog(kind, edit, dialog, cx))
        });
    }

    fn job_dialog(&self, kind: JobKind, edit: Option<u64>, dialog: Dialog, cx: &mut Context<Self>) -> Dialog {
        let (title, body, add_id) = match (kind, edit) {
            (JobKind::Sdo, None) => ("New cyclic SDO", self.sdo_job_form(cx), "sdo-job-add"),
            (JobKind::Sdo, Some(_)) => ("Edit cyclic SDO", self.sdo_job_form(cx), "sdo-job-save"),
            (JobKind::Pdo, None) => ("New cyclic PDO", self.pdo_job_form(cx), "pdo-job-add"),
            (JobKind::Pdo, Some(_)) => ("Edit cyclic PDO", self.pdo_job_form(cx), "pdo-job-save"),
        };
        let add = Button::new(add_id)
            .small()
            .primary()
            .label(if edit.is_some() { "Save" } else { "Add" })
            .on_click(cx.listener(move |m, _, window, cx| {
                if m.add_job(kind, edit, window, cx) {
                    window.close_dialog(cx);
                }
            }));
        let cancel = Button::new("job-cancel")
            .small()
            .outline()
            .label("Cancel")
            .on_click(|_, window, cx| window.close_dialog(cx));
        let main = cx.entity();
        dialog
            .title(title)
            .w(px(720.))
            .child(body)
            .footer(DialogFooter::new().child(cancel).child(add))
            // Enter adds (saves) the job and closes, except in the step fields, where it adds the step
            .on_ok(move |_, window, cx| {
                main.update(cx, |m, cx| {
                    let in_step = [F::StepAt, F::StepData]
                        .iter()
                        .any(|&f| m.field(f).read(cx).focus_handle(cx).is_focused(window));
                    !in_step && m.add_job(kind, edit, window, cx)
                })
            })
    }

    /// Adds the job set up in the dialog, or replaces job `edit` with it; false (and an error shown) if the
    /// form is invalid.
    fn add_job(&mut self, kind: JobKind, edit: Option<u64>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let r = match (kind, edit) {
            (JobKind::Sdo, None) => self.s.add_sdo_job(self.job_op),
            (JobKind::Sdo, Some(id)) => self.s.replace_sdo_job(id, self.job_op),
            (JobKind::Pdo, None) => self.s.add_pdo_job(),
            (JobKind::Pdo, Some(id)) => self.s.replace_pdo_job(id),
        };
        let ok = r.is_ok();
        if ok && edit.is_none() {
            // A newly committed job is saved: start the next "+" from a cleared form.
            self.s.clear_job_form();
            self.job_op = Op::Read;
        }
        self.report(r, window, cx);
        self.sync_fields(true, window, cx);
        ok
    }

    fn sdo_job_form(&self, cx: &Context<Self>) -> Div {
        let view = cx.entity();
        let write = self.job_op == Op::Write;
        v_flex().gap_3().child(self.sdo_object_fields(true, cx)).child(
            h_flex()
                .gap_3()
                .items_end()
                .child(labeled(
                    "Operation",
                    picker(
                        Button::new("job-op")
                            .label(if write { "Write" } else { "Read" })
                            .outline(),
                        vec![("Read".into(), Op::Read), ("Write".into(), Op::Write)],
                        Some(self.job_op),
                        &view,
                        |m, op, _, _| m.job_op = op,
                    ),
                    cx,
                ))
                .child(labeled("Every ms", self.input(F::SdoPeriod).small().w(px(80.)), cx))
                .when(write, |d| {
                    d.child(labeled("Value", self.input(F::JobSdoValue).small(), cx).flex_1())
                }),
        )
    }

    /// Frame, period and pattern: the data as is, a wave written into one field, or a sequence of byte edits.
    fn pdo_job_form(&self, cx: &Context<Self>) -> Div {
        let view = cx.entity();
        let pat = &self.s.pdo.pattern;
        let wave = !matches!(pat.wave, Wave::Fixed | Wave::Sequence);
        let sequence = pat.wave == Wave::Sequence;
        v_flex()
            .gap_3()
            .child(self.pdo_frame_fields(true, cx))
            .child(
                h_flex()
                    .gap_3()
                    .items_end()
                    .child(labeled("Every ms", self.input(F::PdoPeriod).small().w(px(80.)), cx))
                    .child(labeled(
                        "Pattern",
                        picker(
                            Button::new("wave").label(pat.wave.name()).outline(),
                            Wave::ALL.iter().map(|w| (w.name().into(), *w)).collect(),
                            Some(pat.wave),
                            &view,
                            |m, w, _, _| m.s.pdo.pattern.wave = w,
                        ),
                        cx,
                    ))
                    .when(wave || sequence, |d| {
                        let label = if wave { "Period ms" } else { "Cycle ms" };
                        d.child(labeled(label, self.input(F::PatPeriod).small().w(px(80.)), cx))
                    }),
            )
            .when(wave, |d| {
                d.child(
                    h_flex()
                        .gap_3()
                        .items_end()
                        .child(field_pickers((pat.start, pat.len, pat.kind, pat.big_endian), &view, cx))
                        .child(labeled("Min", self.input(F::PatMin).small().w(px(80.)), cx))
                        .child(labeled("Max", self.input(F::PatMax).small().w(px(80.)), cx)),
                )
            })
            .when(sequence, |d| d.child(self.sequence_editor(cx)))
    }

    /// The sequence's steps, one per row, and a row to add the next one.
    fn sequence_editor(&self, cx: &Context<Self>) -> Div {
        let (view, theme) = (cx.entity(), cx.theme());
        let steps = &self.s.pdo.pattern.sequence;
        let row = || {
            h_flex()
                .h(px(28.))
                .px_2()
                .gap_3()
                .border_t_1()
                .border_color(theme.border)
        };
        let cols = |time: AnyElement, byte: AnyElement, value: AnyElement| {
            row()
                .child(div().w(px(80.)).child(time))
                .child(div().w(px(48.)).child(byte))
                .child(div().flex_1().min_w_0().child(value))
        };
        let list = div()
            .id("steps")
            .max_h(px(168.))
            .overflow_y_scroll()
            .children(steps.iter().enumerate().map(|(i, st)| {
                cols(
                    text(format!("{} ms", st.at_ms)),
                    text(st.byte.to_string()),
                    mono(hex(&st.data), cx),
                )
                .child(
                    Button::new(("step-del", i))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("Remove")
                        .on_click(cx.listener(move |m, _, _, cx| {
                            m.s.remove_seq_step(i);
                            cx.notify()
                        })),
                )
            }))
            .when(steps.is_empty(), |d| {
                d.child(row().text_color(theme.muted_foreground).child("No steps"))
            });
        let byte = self.s.step.byte;
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .border_1()
                    .border_color(theme.border)
                    .rounded_md()
                    .overflow_hidden()
                    .child(
                        cols(text("Time"), text("Byte"), text("Value"))
                            .border_t_0()
                            .bg(theme.table_head)
                            .text_xs()
                            .text_color(theme.muted_foreground),
                    )
                    .child(list),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_end()
                    .child(labeled("At ms", self.input(F::StepAt).small().w(px(80.)), cx))
                    .child(labeled(
                        "Byte",
                        picker(
                            Button::new("step-byte").label(byte.to_string()).outline(),
                            (0..8).map(|i| (i.to_string().into(), i)).collect(),
                            Some(byte),
                            &view,
                            |m, b, _, _| m.s.step.byte = b,
                        ),
                        cx,
                    ))
                    .child(labeled("Value", self.input(F::StepData).small(), cx).flex_1())
                    .child(
                        Button::new("step-add")
                            .small()
                            .outline()
                            .icon(IconName::Plus)
                            .label("Add step")
                            .on_click(Self::run(cx, |s, _| s.add_seq_step())),
                    ),
            )
    }
}
