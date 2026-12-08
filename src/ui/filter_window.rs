//! Filter window: what the trace shows, or what a log session writes (then it also picks the file and starts it).

use std::collections::BTreeSet;
use std::path::PathBuf;

use canopen_transceiver::filter::{FILTER_HELP, FilterForm};
use canopen_transceiver::protocol::describe_cob_id;
use canopen_transceiver::session::Session;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::Main;
use super::widgets::caption;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum FilterTarget {
    Trace,
    Log,
}

impl FilterTarget {
    pub(super) fn title(self) -> &'static str {
        match self {
            FilterTarget::Trace => "Trace Filter",
            FilterTarget::Log => "Start Logging Session",
        }
    }
}

fn form(s: &Session, target: FilterTarget) -> &FilterForm {
    match target {
        FilterTarget::Trace => &s.trace_filter,
        FilterTarget::Log => &s.log_filter,
    }
}

fn form_mut(s: &mut Session, target: FilterTarget) -> &mut FilterForm {
    match target {
        FilterTarget::Trace => &mut s.trace_filter,
        FilterTarget::Log => &mut s.log_filter,
    }
}

/// `trace-20261208-153000.log` in the documents folder.
fn default_log_path() -> PathBuf {
    let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::system());
    let name = format!("trace-{}.log", now.strftime("%Y%m%d-%H%M%S"));
    dirs::document_dir().unwrap_or_default().join(name)
}

/// Edits `Session::trace_filter` or `log_filter` live, so the trace follows each click.
pub(super) struct FilterView {
    main: Entity<Main>,
    target: FilterTarget,
    data: Entity<InputState>,
    text: Entity<InputState>,
    /// Log only: the file to write.
    pub(super) path: PathBuf,
    /// Log only: why the last Start failed.
    error: Option<String>,
    /// Node groups folded in the ID list, by node-ID (0 = "No node").
    collapsed: BTreeSet<usize>,
    _subs: Vec<Subscription>,
}

impl FilterView {
    pub(super) fn new(main: Entity<Main>, target: FilterTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let f = form(&main.read(cx).s, target).clone();
        let data = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Hex bytes, e.g. 2B 17 10")
                .default_value(f.data)
        });
        let text = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. 180-1FF node:1-10 -sync")
                .default_value(f.text)
        });
        let on_input = |set: fn(&mut FilterForm, String)| {
            move |v: &mut Self, state: Entity<InputState>, ev: &InputEvent, cx: &mut Context<Self>| {
                if matches!(ev, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    v.edit(cx, |f| set(f, value));
                }
            }
        };
        let _subs = vec![
            cx.observe(&main, |_, _, cx| cx.notify()),
            cx.subscribe(&data, on_input(|f, v| f.data = v)),
            cx.subscribe(&text, on_input(|f, v| f.text = v)),
        ];
        Self {
            main,
            target,
            data,
            text,
            path: default_log_path(),
            error: None,
            collapsed: BTreeSet::new(),
            _subs,
        }
    }

    /// Changes the form in the session and redraws the trace.
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut FilterForm)) {
        let target = self.target;
        self.main.update(cx, |m, cx| {
            f(form_mut(&mut m.s, target));
            cx.notify()
        });
        self.error = None;
        cx.notify();
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.path.parent().map(PathBuf::from).unwrap_or_default();
        let name = self.path.file_name().map(|n| n.to_string_lossy().to_string());
        let path = cx.prompt_for_new_path(&dir, name.as_deref());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let _ = this.update(cx, |v, cx| {
                v.path = path;
                v.error = None;
                cx.notify()
            });
        })
        .detach();
    }

    /// Starts the log with the current filter and closes the window; on error says why and stays open.
    pub(super) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        match self.main.update(cx, |m, cx| {
            cx.notify();
            m.s.start_trace_log(path)
        }) {
            Ok(()) => window.remove_window(),
            Err(e) => {
                self.error = Some(e);
                cx.notify()
            }
        }
    }
}

/// A section title with a hint under it.
fn section(title: &'static str, hint: impl Into<SharedString>, cx: &App) -> Div {
    v_flex()
        .gap_0p5()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(hint.into()),
        )
}

/// Checked if every ID is on, mixed if some are.
fn tri_state(ids: &[u16], f: &FilterForm) -> (bool, bool) {
    let on = ids.iter().filter(|&&c| f.id_on(c)).count();
    (on == ids.len(), on > 0 && on < ids.len())
}

impl Render for FilterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target = self.target;
        let f = form(&self.main.read(cx).s, target).clone();
        // Changed elsewhere (Show all, the trace's reset, a workspace loaded): show it, unless being typed in
        for (input, value) in [(&self.data, &f.data), (&self.text, &f.text)] {
            let state = input.read(cx);
            if state.value() != value.as_str() && !state.focus_handle(cx).is_focused(window) {
                input.update(cx, |i, cx| i.set_value(value.clone(), window, cx));
            }
        }
        let s = &self.main.read(cx).s;
        let groups = s.filter_ids(&f);
        let logging = s.trace_log.is_some();
        let all: Vec<u16> = groups.iter().flat_map(|(_, ids)| ids.iter().copied()).collect();
        let error = f.compile().err().or(self.error.clone());
        let theme = cx.theme();

        // Header: all / none, then one group per node
        let (all_on, mixed) = match all.is_empty() {
            true => (f.all_ids && f.except.is_empty(), false),
            false => tri_state(&all, &f),
        };
        let checked = all.iter().filter(|&&c| f.id_on(c)).count();
        let header = h_flex()
            .justify_between()
            .child(
                Checkbox::new("all-ids")
                    .label("All / none")
                    .checked(all_on)
                    .indeterminate(mixed)
                    .on_click(cx.listener(|v, on: &bool, _, cx| v.edit(cx, |f| f.set_all_ids(*on)))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{checked} of {} checked", all.len())),
            );
        let mut list = v_flex().gap_1();
        for (node, ids) in &groups {
            let (on, mixed) = tri_state(ids, &f);
            let group = ids.clone();
            let key = node.map_or(0, |n| n as usize);
            let folded = self.collapsed.contains(&key);
            let checked = ids.iter().filter(|&&c| f.id_on(c)).count();
            list = list.child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new(("fold", key))
                            .xsmall()
                            .ghost()
                            .icon(if folded {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .tooltip(if folded { "Expand" } else { "Collapse" })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if !v.collapsed.remove(&key) {
                                    v.collapsed.insert(key);
                                }
                                cx.notify()
                            })),
                    )
                    .child(
                        Checkbox::new(("node", key))
                            .label(node.map_or("No node".into(), |n| format!("Node {n}")))
                            .checked(on)
                            .indeterminate(mixed)
                            .on_click(cx.listener(move |v, on: &bool, _, cx| {
                                v.edit(cx, |f| group.iter().for_each(|&c| f.set_id(c, *on)))
                            })),
                    )
                    .when(folded, |d| {
                        d.child(
                            div()
                                .ml_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{checked} of {}", ids.len())),
                        )
                    }),
            );
            if folded {
                continue;
            }
            for &cob in ids {
                let name = describe_cob_id(cob);
                let name = name.split(" (").next().unwrap_or_default();
                list = list.child(
                    // under the group's checkbox, past the fold button
                    div().pl(px(48.)).child(
                        Checkbox::new(("id", cob as usize))
                            .label(format!("{cob:03X}   {name}"))
                            .checked(f.id_on(cob))
                            .on_click(cx.listener(move |v, on: &bool, _, cx| v.edit(cx, |f| f.set_id(cob, *on)))),
                    ),
                );
            }
        }
        if groups.is_empty() {
            list = list.child(caption(
                "No frames yet. Message IDs show up here as they are sent or received.",
                cx,
            ));
        }
        let unseen = match f.all_ids {
            true => "IDs not seen yet are included.",
            false => "IDs not seen yet are left out.",
        };

        let row = |label: &'static str, el: AnyElement| {
            h_flex()
                .gap_3()
                .child(
                    div()
                        .w(px(72.))
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(el)
        };
        let check = |id: &'static str, label: &'static str, on: bool, set: fn(&mut FilterForm, bool)| {
            Checkbox::new(id)
                .label(label)
                .checked(on)
                .on_click(cx.listener(move |v, on: &bool, _, cx| v.edit(cx, |f| set(f, *on))))
        };
        let footer = match target {
            FilterTarget::Trace => h_flex()
                .gap_2()
                .child(
                    Button::new("filter-reset")
                        .ghost()
                        .label("Show all")
                        .disabled(!f.is_active())
                        .on_click(cx.listener(|v, _, _, cx| v.edit(cx, |f| *f = FilterForm::default()))),
                )
                .child(div().flex_1())
                .child(
                    Button::new("filter-done")
                        .primary()
                        .label("Done")
                        .on_click(|_, window, _| window.remove_window()),
                ),
            FilterTarget::Log => h_flex()
                .gap_2()
                .child(
                    Button::new("log-cancel")
                        .ghost()
                        .label("Cancel")
                        .on_click(|_, window, _| window.remove_window()),
                )
                .child(div().flex_1())
                .child(
                    Button::new("log-start")
                        .primary()
                        .label("Start logging")
                        .disabled(error.is_some() || logging)
                        .on_click(cx.listener(|v, _, window, cx| v.start(window, cx))),
                ),
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(caption(
                match target {
                    FilterTarget::Trace => "The trace shows the frames that pass every section. Changes apply at once.",
                    FilterTarget::Log => "The log file gets the frames that pass every section, as they arrive, until you stop the session.",
                },
                cx,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(section(
                        "Message IDs",
                        "IDs seen on the bus, by node. Check the ones to keep.",
                        cx,
                    ))
                    .child(header)
                    .child(
                        div()
                            .id("ids")
                            .flex_1()
                            .min_h(px(120.))
                            .p_2()
                            .border_1()
                            .border_color(theme.border)
                            .rounded(theme.radius)
                            .overflow_y_scrollbar()
                            .child(list),
                    )
                    .child(caption(unseen, cx)),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(section("Frames", "Leave as is to keep every frame.", cx))
                    .child(row(
                        "Direction",
                        h_flex()
                            .gap_4()
                            .child(check("rx", "Received (Rx)", f.rx, |f, on| f.rx = on))
                            .child(check("tx", "Sent (Tx)", f.tx, |f, on| f.tx = on))
                            .into_any_element(),
                    ))
                    .child(row(
                        "Errors",
                        check("errors", "Only EMCY errors and SDO aborts", f.errors, |f, on| {
                            f.errors = on
                        })
                        .into_any_element(),
                    ))
                    .child(row(
                        "Data",
                        Input::new(&self.data)
                            .small()
                            .flex_1()
                            .cleanable(true)
                            .into_any_element(),
                    ))
                    .child(row(
                        "Text",
                        h_flex()
                            .flex_1()
                            .gap_1()
                            .child(Input::new(&self.text).small().flex_1().cleanable(true))
                            .child(
                                Button::new("filter-help")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Info)
                                    .tooltip(FILTER_HELP),
                            )
                            .into_any_element(),
                    )),
            )
            .when(target == FilterTarget::Log, |d| {
                let path = self.path.display().to_string();
                d.child(
                    v_flex()
                        .gap_2()
                        .child(section("File", "Replaced if it exists. One line per frame.", cx))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .px_2()
                                        .py_1()
                                        .border_1()
                                        .border_color(theme.border)
                                        .rounded(theme.radius)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(path),
                                )
                                .child(
                                    Button::new("log-choose")
                                        .outline()
                                        .small()
                                        .label("Choose…")
                                        .on_click(cx.listener(|v, _, window, cx| v.choose_file(window, cx))),
                                ),
                        ),
                )
            })
            .when_some(error, |d, e| {
                d.child(div().text_xs().text_color(theme.danger).child(e))
            })
            .when(logging && target == FilterTarget::Log, |d| {
                d.child(caption("A logging session is already running. Stop it first.", cx))
            })
            .child(footer)
    }
}
