use canopen_transceiver::filter::{FILTER_HELP, FrameFilter};
use canopen_transceiver::protocol::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollbarHandle;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::widgets::*;
use super::{F, Main, clock};

impl Main {
    pub(super) fn trace(&mut self, cx: &Context<Self>) -> impl IntoElement {
        let filter_error = match self.s.trace_rows() {
            Ok(rows) => {
                self.trace_rows = rows;
                None
            }
            Err(e) => {
                self.trace_rows.clear();
                Some(e)
            }
        };
        self.follow_scroll();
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
            None,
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
        let (s, theme) = (&self.s, cx.theme());
        let small = |color: Hsla, s: String| div().text_xs().text_color(color).whitespace_nowrap().child(s);
        let count = match filter_error {
            Some(e) => small(theme.danger, e),
            None => small(
                theme.muted_foreground,
                format!("{} / {}", self.trace_rows.len(), s.trace.len()),
            ),
        };
        let log = s.trace_log.as_ref().map(|l| {
            let name = l.path.file_name().unwrap_or_default().to_string_lossy();
            (format!("{name} · {} frames", l.frames), l.path.display().to_string())
        });
        card(
            "Trace",
            h_flex()
                .gap_3()
                .child(
                    self.input(F::TraceFilter)
                        .xsmall()
                        .w(px(240.))
                        .prefix(Icon::new(IconName::Search).xsmall())
                        .cleanable(true),
                )
                .child(
                    Button::new("filter-help")
                        .xsmall()
                        .ghost()
                        .icon(IconName::Info)
                        .tooltip(FILTER_HELP),
                )
                .child(count)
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
                            m.scrolled_away = false; // switched by hand: scrolling doesn't turn it back on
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
                )
                .child(div().w(px(1.)).h(px(20.)).bg(theme.border))
                .child(
                    self.input(F::LogFilter)
                        .xsmall()
                        .w(px(200.))
                        .prefix(Icon::new(IconName::FileText).xsmall())
                        .disabled(log.is_some()),
                )
                .when_some(log.as_ref(), |d, (status, _)| {
                    d.child(small(theme.muted_foreground, status.clone()))
                })
                .child(match log {
                    Some((_, path)) => Button::new("trace-log")
                        .xsmall()
                        .danger()
                        .label("Stop log")
                        .tooltip(path)
                        .on_click(cx.listener(|m, _, _, cx| {
                            m.s.stop_trace_log();
                            cx.notify()
                        })),
                    None => Button::new("trace-log")
                        .xsmall()
                        .outline()
                        .label("Log to file…")
                        .tooltip("Write the frames that pass the log filter to a file")
                        .on_click(cx.listener(|m, _, window, cx| m.start_trace_log(window, cx))),
                }),
            rows,
            cx,
        )
        .size_full()
    }

    /// Scrolling up (wheel or scrollbar) turns Follow off; getting back to the last row turns it on again.
    /// Reads the offset left by the last layout, before this frame scrolls to the end.
    fn follow_scroll(&mut self) {
        let h = &self.trace_scroll;
        let offset = ScrollbarHandle::offset(h).y; // 0 at the top, negative below
        let at_end = -offset + h.viewport_bounds().size.height >= h.content_size().height - px(1.);
        // Moved up, not just a shorter panel (same offset) or a filter/clear (clamped, still at the end)
        if self.autoscroll && offset > self.trace_offset && !at_end {
            self.autoscroll = false;
            self.scrolled_away = true;
        } else if self.scrolled_away && at_end {
            self.autoscroll = true;
            self.scrolled_away = false;
        }
        self.trace_offset = offset;
    }

    /// Asks where to save, then starts the trace log there.
    fn start_trace_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = FrameFilter::parse(&self.s.log_filter) {
            return self.report(Err(e), window, cx); // say so before asking for a file
        }
        let dir = dirs::document_dir().unwrap_or_default();
        let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::system());
        let name = format!("trace-{}.log", now.strftime("%Y%m%d-%H%M%S"));
        let path = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let _ = Self::in_window(&this, cx, |m, window, cx| {
                let r = m.s.start_trace_log(path);
                m.report(r, window, cx)
            });
        })
        .detach();
    }
}
