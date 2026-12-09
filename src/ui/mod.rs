//! The window: a thin view over `Session`, which holds all state and logic.

mod detach;
mod dictionary;
mod filter_window;
mod job_dialog;
mod network;
mod pdo;
mod plot;
mod prefs;
mod sdo;
#[cfg(test)]
mod tests;
mod trace;
mod updater;
mod widgets;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canopen_analyzer::bus::{BITRATES, default_channel, has_bitrate, interfaces};
use canopen_analyzer::protocol::*;
use canopen_analyzer::session::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme, Disableable, IconName, Sizable, Theme, ThemeRegistry, WindowExt, h_flex, resizable_panel, v_flex,
    v_resizable,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use detach::{CardDrag, Section};
use filter_window::{FilterTarget, FilterView};
use plot::{PlotField, PlotView};
#[cfg(feature = "screenshot")]
use prefs::PrefsWindow;
use prefs::{Prefs, apply_theme, open_preferences};
use widgets::*;

gpui_kit::actions!(
    canopen,
    [
        NewWorkspace,
        OpenWorkspace,
        SaveWorkspace,
        StartLogging,
        StopLogging,
        OpenPreferences,
        Quit
    ]
);

const EXT: &str = "canworkspace";

pub fn init(cx: &mut App) {
    let [n, o, s, p, q] = if cfg!(target_os = "macos") {
        ["cmd-n", "cmd-o", "cmd-s", "cmd-,", "cmd-q"]
    } else {
        ["ctrl-n", "ctrl-o", "ctrl-s", "ctrl-,", "ctrl-q"]
    };
    cx.bind_keys([
        KeyBinding::new(n, NewWorkspace, None),
        KeyBinding::new(o, OpenWorkspace, None),
        KeyBinding::new(s, SaveWorkspace, None),
        KeyBinding::new(p, OpenPreferences, None),
        KeyBinding::new(q, Quit, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &OpenPreferences, cx| open_preferences(cx));
    cx.set_menus([
        Menu::new("CANopen Analyzer").items([
            MenuItem::action("Preferences…", OpenPreferences),
            MenuItem::separator(),
            MenuItem::action("Quit", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Workspace", NewWorkspace),
            MenuItem::action("Open Workspace…", OpenWorkspace),
            MenuItem::action("Save Workspace As…", SaveWorkspace),
            MenuItem::separator(),
            MenuItem::action("Start Logging Session…", StartLogging),
            MenuItem::action("Stop Logging Session", StopLogging),
        ]),
    ]);
    ThemeRegistry::global_mut(cx)
        .load_themes_from_str(include_str!("../../assets/themes.json"))
        .expect("bundled themes");
    migrate_config();
    let prefs = config_path("preferences.json")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    cx.set_global::<Prefs>(prefs);
    apply_theme(cx);
}

/// A file in the app's config dir (none under tests, so they never touch the user's files).
fn config_path(name: &str) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(dirs::config_dir()?.join("CANopenAnalyzer").join(name))
}

/// Moves the config dir of versions before the rename (CANopen Transceiver), so preferences and the autosave stay.
fn migrate_config() {
    if let Some(dir) = dirs::config_dir().filter(|_| !cfg!(test)) {
        let (old, new) = (dir.join("CanOpenTransceiver"), dir.join("CANopenAnalyzer"));
        if old.is_dir() && !new.exists() {
            let _ = std::fs::rename(old, new);
        }
    }
}

fn autosave_path() -> Option<PathBuf> {
    config_path(&format!("autosave.{EXT}"))
}

/// Wall-clock time of a frame timestamp, "12:34:56.789".
pub fn clock(ts: f64) -> String {
    let Ok(t) = jiff::Timestamp::from_nanosecond((ts * 1e9) as i128) else {
        return String::new();
    };
    let z = t.to_zoned_datetime(jiff::tz::TimeZone::system());
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        z.hour(),
        z.minute(),
        z.second(),
        z.millisecond()
    )
}

/// Integer in lo..=hi, or None.
fn num<T: TryFrom<i128>>(text: &str, lo: i128, hi: i128) -> Option<T> {
    parse_int(text)
        .ok()
        .filter(|v| (lo..=hi).contains(v))
        .and_then(|v| T::try_from(v).ok())
}

// ---------------------------------------------------------------- text fields bound to the session

#[derive(Clone, Copy)]
enum F {
    Channel,
    SlaveNode,
    EmuNode,
    SdoNode,
    SdoIndex,
    SdoSub,
    SdoValue,
    SdoTimeout,
    SdoPeriod,
    PdoNode,
    PdoCob,
    PdoData,
    PdoPeriod,
    PatMin,
    PatMax,
    PatPeriod,
    StepAt,
    StepData,
    NmtNode,
    SyncPeriod,
    OdValue,
    // The cyclic job dialog's inputs for the page's form fields (one input can't render in two places)
    JobSdoNode,
    JobSdoIndex,
    JobSdoSub,
    JobSdoValue,
    JobPdoNode,
    JobPdoCob,
    JobPdoData,
}

/// The fields the `Job*` inputs edit, in order.
const JOB_FIELDS: [F; 7] = [
    F::SdoNode,
    F::SdoIndex,
    F::SdoSub,
    F::SdoValue,
    F::PdoNode,
    F::PdoCob,
    F::PdoData,
];

type Get = fn(&Session) -> String;
type Set = fn(&mut Session, &str);

/// (placeholder, read from session, write to session), in `F` order.
fn bindings() -> Vec<(&'static str, Get, Set)> {
    let mut b: Vec<(&'static str, Get, Set)> = vec![
        ("Channel", |s| s.conn.channel.clone(), |s, v| s.conn.channel = v.into()),
        (
            "1",
            |s| s.conn.slave_node.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 127) {
                    s.conn.slave_node = n;
                    s.update_pdo_cob();
                }
            },
        ),
        (
            "1",
            |s| s.conn.emu_node.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 127) {
                    s.conn.emu_node = n
                }
            },
        ),
        (
            "1",
            |s| s.sdo.node.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 127) {
                    s.sdo.node = n
                }
            },
        ),
        ("0x1008", |s| s.sdo.index.clone(), |s, v| s.sdo.index = v.into()),
        ("0x00", |s| s.sdo.sub.clone(), |s, v| s.sdo.sub = v.into()),
        (
            "Number, 0x…, text or hex bytes",
            |s| s.sdo.value.clone(),
            |s, v| s.sdo.value = v.into(),
        ),
        (
            "1000",
            |s| s.sdo.timeout_ms.to_string(),
            |s, v| {
                if let Some(n) = num(v, 50, 10_000) {
                    s.set_sdo_timeout(n)
                }
            },
        ),
        (
            "1000",
            |s| s.sdo.period_ms.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 3_600_000) {
                    s.sdo.period_ms = n
                }
            },
        ),
        (
            "1",
            |s| s.pdo.node.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 127) {
                    s.pdo.node = n;
                    s.update_pdo_cob();
                }
            },
        ),
        (
            "0x201",
            |s| s.pdo.cob.clone(),
            |s, v| {
                s.pdo.cob = v.into();
                s.pdo_preset = None;
            },
        ),
        (
            "Up to 8 hex bytes",
            |s| s.pdo.data.clone(),
            |s, v| s.pdo.data = v.into(),
        ),
        (
            "100",
            |s| s.pdo.period_ms.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 60_000) {
                    s.pdo.period_ms = n
                }
            },
        ),
        ("0", |s| s.pdo.pattern.min.clone(), |s, v| s.pdo.pattern.min = v.into()),
        (
            "255",
            |s| s.pdo.pattern.max.clone(),
            |s, v| s.pdo.pattern.max = v.into(),
        ),
        (
            "1000",
            |s| s.pdo.pattern.period_ms.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 3_600_000) {
                    s.pdo.pattern.period_ms = n
                }
            },
        ),
        (
            "0",
            |s| s.step.at_ms.to_string(),
            |s, v| {
                if let Some(n) = num(v, 0, 3_600_000) {
                    s.step.at_ms = n
                }
            },
        ),
        ("Hex bytes", |s| s.step.data.clone(), |s, v| s.step.data = v.into()),
        (
            "1",
            |s| s.nmt.node.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 127) {
                    s.nmt.node = n
                }
            },
        ),
        (
            "1000",
            |s| s.nmt.sync_period_ms.to_string(),
            |s, v| {
                if let Some(n) = num(v, 1, 60_000) {
                    s.nmt.sync_period_ms = n
                }
            },
        ),
        ("New value", |s| s.od_value.clone(), |s, v| s.od_value = v.into()),
    ];
    let copies = JOB_FIELDS.map(|f| b[f as usize]);
    b.extend(copies);
    b
}

struct Field {
    state: Entity<InputState>,
    get: Get,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Sdo,
    Pdo,
    Network,
    Dictionary,
}

#[derive(Clone, Copy, PartialEq)]
pub enum PlotTarget {
    Sdo(u64),
    /// A received PDO, by COB-ID.
    Pdo(u16),
    /// The frames a cyclic PDO sent, by job id.
    PdoJob(u64),
}

/// Which cyclic jobs a card or the job dialog is for.
#[derive(Clone, Copy, PartialEq)]
enum JobKind {
    Sdo,
    Pdo,
}

pub struct Main {
    s: Session,
    fields: Vec<Field>,
    page: Page,
    /// Read or write, for the next cyclic SDO.
    job_op: Op,
    autoscroll: bool,
    /// Follow was turned off by scrolling away from the last row; reaching it again turns it back on.
    scrolled_away: bool,
    trace_rows: Vec<usize>, // indexes of the trace frames that pass the filter
    trace_scroll: UniformListScrollHandle,
    /// Trace scroll offset seen by the last render, to tell a scroll up from a resize.
    trace_offset: Pixels,
    plots: Vec<(PlotTarget, AnyWindowHandle)>,
    filters: Vec<(FilterTarget, AnyWindowHandle)>,
    /// Cards dragged out into their own window (the handle comes once the window is open).
    detached: Vec<(Section, Option<AnyWindowHandle>)>,
    drag: Option<CardDrag>,
    main_window: AnyWindowHandle,
    workspace_path: Option<PathBuf>,
    dirty: bool,
    last_notify: Instant,
    focus: FocusHandle,
    updater: updater::Updater,
    update_dialog: Option<gpui_kit::component::dialog::DialogId>,
    /// `Prefs::check_updates` as last seen, so turning it on checks right away.
    check_updates: bool,
    _subs: Vec<Subscription>,
}

impl Main {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut s = Session::new();
        if let Some(json) = autosave_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            let _ = s.load_json(&json); // a corrupt autosave must not block startup
        }
        let mut subs = Vec::new();
        let fields = bindings()
            .into_iter()
            .map(|(placeholder, get, set)| {
                let value = get(&s);
                let state = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                });
                subs.push(cx.subscribe_in(
                    &state,
                    window,
                    move |m: &mut Main, state, ev: &InputEvent, window, cx| {
                        match ev {
                            InputEvent::Change => {
                                set(&mut m.s, &state.read(cx).value());
                                m.sync_fields(false, window, cx);
                            }
                            InputEvent::Blur => m.sync_fields(false, window, cx),
                            InputEvent::PressEnter { .. } => m.on_enter(state.entity_id(), window, cx),
                            _ => {}
                        }
                        cx.notify();
                    },
                ));
                Field { state, get }
            })
            .collect();
        subs.push(cx.observe_window_appearance(window, |_, window, cx| {
            if cx.global::<Prefs>().theme.is_empty() {
                Theme::sync_system_appearance(Some(window), cx);
            }
        }));
        subs.push(cx.observe_global_in::<Prefs>(window, |m, window, cx| {
            let on = cx.global::<Prefs>().check_updates;
            if on && !m.check_updates {
                m.check_updates(true, window, cx);
            }
            m.check_updates = on;
        }));
        subs.push(cx.on_app_quit(|m: &mut Main, _| {
            m.save_autosave();
            async {}
        }));
        let this = cx.weak_entity();
        subs.push(cx.on_window_closed(move |cx, id| {
            let _ = this.update(cx, |m, cx| m.window_closed(id, cx));
        }));
        // Drains frames and results into the view. Cyclic jobs don't depend on it: they're timed on the session's
        // ticker thread, so a blocked UI thread (window drag on macOS) only delays the display.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1)).await;
                if Self::in_window(&this, cx, |m, window, cx| m.tick(window, cx)).is_none() {
                    break;
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut main = Self {
            s,
            fields,
            page: Page::Sdo,
            job_op: Op::Read,
            autoscroll: true,
            scrolled_away: false,
            trace_rows: Vec::new(),
            trace_scroll: UniformListScrollHandle::new(),
            trace_offset: px(0.),
            plots: Vec::new(),
            filters: Vec::new(),
            detached: Vec::new(),
            drag: None,
            main_window: window.window_handle(),
            workspace_path: None,
            dirty: false,
            last_notify: Instant::now(),
            focus,
            updater: Default::default(),
            update_dialog: None,
            check_updates: cx.global::<Prefs>().check_updates,
            _subs: subs,
        };
        main.fix_page();
        main.check_updates(false, window, cx);
        main
    }

    /// Saves `<prefix>-<name>.png` of every page, a plot and the preferences (master, then slave mode), then quits.
    /// For checking the UI by eye, locally or from CI.
    #[cfg(feature = "screenshot")]
    pub fn screenshot_tour(&mut self, prefix: String, window: &mut Window, cx: &mut Context<Self>) {
        fn shot(window: &mut Window, path: String) {
            if let Err(e) = window
                .render_to_image()
                .map_err(|e| e.to_string())
                .and_then(|i| i.save(&path).map_err(|e| e.to_string()))
            {
                eprintln!("screenshot {path} failed: {e}");
            }
        }
        let r = self.s.connect();
        self.report(r, window, cx);
        let _ = self.s.send_nmt(0x01);
        let _ = self.s.sdo_transfer(Op::Read);
        let _ = self.s.add_sdo_job(Op::Read);
        self.s.pdo.pattern = PdoPattern {
            wave: Wave::Sine,
            period_ms: 2000,
            ..Default::default()
        };
        let _ = self.s.add_pdo_job();
        cx.spawn_in(window, async move |this, cx| {
            let executor = cx.background_executor().clone();
            let wait = |ms| executor.timer(Duration::from_millis(ms));
            for (page, name) in [(Page::Sdo, "sdo"), (Page::Pdo, "pdo"), (Page::Network, "network")] {
                let _ = this.update(cx, |m, cx| {
                    m.page = page;
                    cx.notify()
                });
                wait(1500).await;
                let _ = Self::in_window(&this, cx, |_, window, _| shot(window, format!("{prefix}-{name}.png")));
                // The job dialog of the page, the PDO one with a sequence
                let kind = match page {
                    Page::Sdo => JobKind::Sdo,
                    Page::Pdo => JobKind::Pdo,
                    _ => continue,
                };
                let _ = Self::in_window(&this, cx, |m, window, cx| {
                    if kind == JobKind::Pdo {
                        m.s.pdo.pattern.wave = Wave::Sequence;
                        for (at_ms, byte, data) in [(0, 0, "01"), (250, 0, "02"), (500, 4, "FF FF")] {
                            m.s.step = StepForm {
                                at_ms,
                                byte,
                                data: data.into(),
                            };
                            let _ = m.s.add_seq_step();
                        }
                        m.sync_fields(true, window, cx);
                    }
                    // SDO: the edit dialog of the job added above
                    let edit = (kind == JobKind::Sdo)
                        .then(|| m.s.sdo_jobs.first().map(|j| j.id))
                        .flatten();
                    m.open_job_dialog(kind, edit, window, cx)
                });
                wait(1000).await;
                let _ = Self::in_window(&this, cx, |_, window, cx| {
                    shot(window, format!("{prefix}-{name}-dialog.png"));
                    window.close_dialog(cx);
                });
            }
            let _ = this.update(cx, |m, cx| {
                let id = m.s.pdo_jobs[0].id;
                m.open_plot(PlotTarget::PdoJob(id), cx)
            });
            wait(2500).await;
            let _ = this.update(cx, |m, cx| {
                if let Some((_, handle)) = m.plots.first() {
                    let _ = handle.update(cx, |_, window, _| shot(window, format!("{prefix}-pdo-plot.png")));
                }
            });
            // The trace dragged out into its own window
            let _ = Self::in_window(&this, cx, |m, window, cx| {
                m.detach(Section::Trace, point(px(-300.), px(200.)), window, cx)
            });
            wait(1500).await;
            let _ = this.update(cx, |m, cx| {
                if let Some(&(_, Some(handle))) = m.detached.first() {
                    let _ = handle.update(cx, |_, window, _| shot(window, format!("{prefix}-detached.png")));
                }
                m.reattach(Section::Trace, cx);
            });
            for (target, name) in [(FilterTarget::Trace, "filter"), (FilterTarget::Log, "log")] {
                let _ = this.update(cx, |m, cx| {
                    m.s.trace_filter.set_id(0x080, false);
                    m.open_filter(target, cx)
                });
                wait(1500).await;
                let _ = this.update(cx, |m, cx| {
                    if let Some((_, handle)) = m.filters.iter().find(|(t, _)| *t == target) {
                        let _ = handle.update(cx, |_, window, _| shot(window, format!("{prefix}-{name}.png")));
                    }
                });
            }
            // The dictionary shot shows the status bar of a running log session
            let _ = this.update(cx, |m, _| m.s.start_trace_log(format!("{prefix}-tour.log").into()));
            let _ = Self::in_window(&this, cx, |m, window, cx| {
                m.s.disconnect();
                m.s.conn.mode = Mode::Slave;
                let r = m.s.connect();
                m.s.od_select((0x2001, 0));
                m.page = Page::Dictionary;
                m.sync_fields(true, window, cx);
                m.report(r, window, cx);
            });
            wait(1500).await;
            let _ = Self::in_window(&this, cx, |_, window, _| {
                shot(window, format!("{prefix}-dictionary.png"))
            });
            let _ = this.update(cx, |m, cx| m.open_plot(PlotTarget::Pdo(0x181), cx));
            wait(1500).await;
            let _ = this.update(cx, |m, cx| {
                if let Some((_, handle)) = m.plots.last() {
                    let _ = handle.update(cx, |_, window, _| shot(window, format!("{prefix}-plot.png")));
                }
            });
            let _ = cx.update(|_, cx| open_preferences(cx));
            wait(1500).await;
            let _ = cx.update(|_, cx| {
                if let Some(&PrefsWindow(handle)) = cx.try_global::<PrefsWindow>() {
                    let _ = handle.update(cx, |_, window, _| shot(window, format!("{prefix}-preferences.png")));
                }
            });
            let _ = cx.update(|_, cx| cx.quit());
        })
        .detach();
    }

    /// Runs `f` in the main window from a `spawn_in(window, ..)` task. Not `WeakEntity::update_in`: that uses
    /// the last window that rendered `Main`, which is a plot window while one is open, and none once it closes.
    fn in_window<R>(
        this: &WeakEntity<Self>,
        cx: &mut AsyncWindowContext,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> R,
    ) -> Option<R> {
        cx.update(|window, cx| this.update(cx, |m, cx| f(m, window, cx)).ok())
            .ok()
            .flatten()
    }

    fn field(&self, f: F) -> &Entity<InputState> {
        &self.fields[f as usize].state
    }

    fn input(&self, f: F) -> Input {
        Input::new(self.field(f)).id(("field", f as usize))
    }

    /// Writes session values into the inputs that differ (all of them if `force`, else the unfocused ones).
    fn sync_fields(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        for f in &self.fields {
            let want = (f.get)(&self.s);
            let input = f.state.read(cx);
            if input.value() != want && (force || !input.focus_handle(cx).is_focused(window)) {
                f.state.update(cx, |state, cx| state.set_value(want, window, cx));
            }
        }
    }

    fn on_enter(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let r = if id == self.field(F::SdoValue).entity_id() {
            self.s.sdo_transfer(Op::Write)
        } else if id == self.field(F::PdoData).entity_id() {
            self.s.send_pdo()
        } else if id == self.field(F::OdValue).entity_id() {
            self.s.od_set()
        } else if id == self.field(F::StepAt).entity_id() || id == self.field(F::StepData).entity_id() {
            self.s.add_seq_step()
        } else {
            Ok(())
        };
        self.report(r, window, cx);
    }

    fn report(&mut self, r: Result<(), String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = r {
            window.push_notification(Notification::error(e), cx);
        }
        cx.notify();
    }

    /// A click or change listener that runs `f` on the session and reports its error.
    fn run<E: ?Sized>(
        cx: &Context<Self>,
        f: impl Fn(&mut Session, &E) -> Result<(), String> + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        cx.listener(move |m, e, w, cx| {
            let r = f(&mut m.s, e);
            m.report(r, w, cx)
        })
    }

    /// "Add" (opens the job dialog), "Start all" and "Stop all" buttons for a list of cyclic jobs.
    fn cyclic_actions(kind: JobKind, cx: &Context<Self>) -> impl IntoElement {
        type SetJob = fn(&mut Session, u64, bool) -> Result<(), String>;
        let (ids, set): ([&'static str; 3], SetJob) = match kind {
            JobKind::Sdo => (["sdo-new", "sdo-all-on", "sdo-all-off"], Session::set_sdo_job),
            JobKind::Pdo => (["pdo-new", "pdo-all-on", "pdo-all-off"], Session::set_pdo_job),
        };
        let button = |id, icon, tooltip| Button::new(id).xsmall().ghost().icon(icon).tooltip(tooltip);
        h_flex()
            .child(
                button(ids[0], IconName::Plus, "Add")
                    .on_click(cx.listener(move |m, _, window, cx| m.open_job_dialog(kind, None, window, cx))),
            )
            .child(button(ids[1], IconName::Play, "Start all").on_click(Self::run(cx, move |s, _| set(s, 0, true))))
            .child(button(ids[2], IconName::Pause, "Stop all").on_click(Self::run(cx, move |s, _| set(s, 0, false))))
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dirty |= self.s.poll();
        // The edit dialog closed (saved, cancelled, Esc...): give the page its form back
        if self.s.is_editing_job() && !window.has_active_dialog(cx) {
            self.s.end_job_edit();
            self.sync_fields(true, window, cx);
            cx.notify();
        }
        for msg in std::mem::take(&mut self.s.messages) {
            window.push_notification(Notification::error(msg), cx);
        }
        let since = self.last_notify.elapsed();
        // the slave's dictionary changes without frames (0x2000 counts up): refresh it now and then
        if (self.dirty && since >= Duration::from_millis(33))
            || ((self.s.slave().is_some() || self.update_downloading()) && since >= Duration::from_millis(200))
        {
            self.dirty = false;
            self.last_notify = Instant::now();
            cx.notify();
        }
    }

    fn fix_page(&mut self) {
        if !self.pages().contains(&self.page) {
            self.page = Page::Pdo;
        }
    }

    fn pages(&self) -> [Page; 3] {
        if self.s.is_slave() {
            [Page::Pdo, Page::Network, Page::Dictionary]
        } else {
            [Page::Sdo, Page::Pdo, Page::Network]
        }
    }

    // ------------------------------------------------------------ actions

    fn toggle_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.s.is_connected() {
            self.s.disconnect();
            return cx.notify();
        }
        let r = self.s.connect();
        if r.is_ok() {
            self.save_autosave();
        }
        self.report(r, window, cx);
    }

    fn save_autosave(&self) {
        if let Some(path) = autosave_path() {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(path, self.s.to_json()); // best effort: must not block closing
        }
    }

    fn new_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.s.new_workspace();
        self.workspace_path = None;
        self.after_load(window, cx);
    }

    fn after_load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_fields(true, window, cx);
        self.fix_page();
        cx.notify();
    }

    fn open_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = Self::in_window(&this, cx, |m, window, cx| {
                let r = std::fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|json| m.s.load_json(&json));
                if r.is_ok() {
                    m.workspace_path = Some(path);
                }
                m.after_load(window, cx);
                m.report(r, window, cx);
            });
        })
        .detach();
    }

    fn save_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self
            .workspace_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .or_else(dirs::document_dir)
            .unwrap_or_default();
        let name = self
            .workspace_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("workspace.canworkspace")
            .to_string();
        let path = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut path))) = path.await else { return };
            if path.extension().is_none_or(|e| e != EXT) {
                path.as_mut_os_string().push(format!(".{EXT}"));
            }
            let _ = Self::in_window(&this, cx, |m, window, cx| {
                let r = std::fs::write(&path, m.s.to_json()).map_err(|e| e.to_string());
                if r.is_ok() {
                    window.push_notification(Notification::new().message(format!("Saved {}", path.display())), cx);
                    m.workspace_path = Some(path);
                }
                m.report(r, window, cx);
            });
        })
        .detach();
    }

    fn open_plot(&mut self, target: PlotTarget, cx: &mut Context<Self>) {
        // Forget closed windows; bring an open one for this target to the front
        self.plots
            .retain(|(t, handle)| *t != target || handle.update(cx, |_, window, _| window.activate_window()).is_ok());
        if self.plots.iter().any(|(t, _)| *t == target) {
            return;
        }
        let main = cx.entity();
        let title = match target {
            PlotTarget::Sdo(id) => match self.s.sdo_jobs.iter().find(|j| j.id == id) {
                Some(j) => format!("SDO {:04X}:{:02X} {}", j.index, j.sub, j.dtype.name()),
                None => return,
            },
            PlotTarget::Pdo(cob) => format!("PDO 0x{cob:03X} {}", describe_cob_id(cob)),
            PlotTarget::PdoJob(id) => match self.s.pdo_jobs.iter().find(|j| j.id == id) {
                Some(j) => format!("Sent PDO 0x{:03X} {}", j.cob, describe_cob_id(j.cob)),
                None => return,
            },
        };
        // Bytes to plot first: the wave's field, else up to 4 bytes from byte 0
        let whole = |len: usize| PlotField {
            len: len.clamp(1, 4),
            ..Default::default()
        };
        let field = match target {
            PlotTarget::Pdo(cob) => whole(self.s.pdos.get(&cob).map_or(0, |p| p.data.len())),
            PlotTarget::PdoJob(id) => match self.s.pdo_jobs.iter().find(|j| j.id == id) {
                Some(j) if !matches!(j.pattern.wave, Wave::Fixed | Wave::Sequence) => PlotField {
                    start: j.pattern.start,
                    len: j.pattern.len,
                    kind: j.pattern.kind,
                    big_endian: j.pattern.big_endian,
                },
                j => whole(j.map_or(0, |j| j.data.len())),
            },
            PlotTarget::Sdo(_) => PlotField::default(),
        };
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(760.), px(460.)),
                cx,
            ))),
            ..Default::default()
        };
        let task = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| PlotView::new(main, target, field, window, cx))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((handle, _)) = task.await {
                let _ = this.update(cx, |m, _| m.plots.push((target, handle)));
            }
        })
        .detach();
    }
}

impl Main {
    /// Opens the trace filter or the log session window, or brings it to the front.
    fn open_filter(&mut self, target: FilterTarget, cx: &mut Context<Self>) {
        self.filters
            .retain(|(t, handle)| *t != target || handle.update(cx, |_, window, _| window.activate_window()).is_ok());
        if self.filters.iter().any(|(t, _)| *t == target) {
            return;
        }
        let main = cx.entity();
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(target.title().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(460.), px(if target == FilterTarget::Log { 800. } else { 700. })),
                cx,
            ))),
            ..Default::default()
        };
        let task = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| FilterView::new(main, target, window, cx))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((handle, _)) = task.await {
                let _ = this.update(cx, |m, _| m.filters.push((target, handle)));
            }
        })
        .detach();
    }
}

// ---------------------------------------------------------------- rendering

impl Main {
    fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let (theme, view, s) = (cx.theme(), cx.entity(), &self.s);
        let on = s.is_connected();
        let logging = s.trace_log.is_some();
        let ifaces = interfaces()
            .into_iter()
            .map(|i| (SharedString::from(i), i.to_string()))
            .collect();
        let rates = BITRATES
            .iter()
            .map(|&b| (format!("{} kbit/s", b / 1000).into(), b))
            .collect();
        let modes = vec![("Master".into(), Mode::Master), ("Slave".into(), Mode::Slave)];
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(picker(
                Button::new("iface").label(s.conn.iface.clone()).outline().disabled(on),
                ifaces,
                Some(s.conn.iface.clone()),
                &view,
                |m, iface, window, cx| {
                    m.s.conn.channel = default_channel(&iface).into();
                    m.s.conn.iface = iface;
                    m.sync_fields(true, window, cx);
                },
            ))
            .child(
                self.input(F::Channel)
                    .small()
                    .w(px(170.))
                    .prefix(caption("Channel", cx))
                    .disabled(on),
            )
            .child(picker(
                Button::new("bitrate")
                    .label(format!("{} kbit/s", s.conn.bitrate / 1000))
                    .outline()
                    .disabled(on || !has_bitrate(&s.conn.iface)),
                rates,
                Some(s.conn.bitrate),
                &view,
                |m, b, _, _| m.s.conn.bitrate = b,
            ))
            .child(div().w(px(1.)).h(px(20.)).bg(theme.border))
            .child(picker(
                Button::new("mode")
                    .label(if s.is_slave() { "Slave" } else { "Master" })
                    .outline()
                    .disabled(on),
                modes,
                Some(s.conn.mode),
                &view,
                |m, mode, window, cx| {
                    m.s.conn.mode = mode;
                    m.s.update_pdo_cob();
                    m.fix_page();
                    m.sync_fields(true, window, cx);
                },
            ))
            .when(s.is_slave(), |d| {
                d.child(
                    self.input(F::SlaveNode)
                        .small()
                        .w(px(96.))
                        .prefix(caption("Node", cx))
                        .disabled(on),
                )
            })
            .when(!s.is_slave(), |d| {
                d.child(
                    Switch::new("emulator")
                        .label("Emulator")
                        .checked(s.conn.emulator)
                        .tooltip("Run an emulated node on the same bus")
                        .on_change(cx.listener(|m, on: &bool, _, cx| {
                            if !m.s.is_connected() {
                                m.s.conn.emulator = *on;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    self.input(F::EmuNode)
                        .small()
                        .w(px(96.))
                        .prefix(caption("Node", cx))
                        .disabled(on || !s.conn.emulator),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("workspace")
                    .ghost()
                    .small()
                    .icon(IconName::Menu)
                    .tooltip("Menu")
                    .dropdown_menu(move |menu, _, _| {
                        menu.menu("New Workspace", Box::new(NewWorkspace))
                            .menu("Open Workspace…", Box::new(OpenWorkspace))
                            .menu("Save Workspace As…", Box::new(SaveWorkspace))
                            .separator()
                            .map(|menu| match logging {
                                true => menu.menu("Stop Logging Session", Box::new(StopLogging)),
                                false => menu.menu("Start Logging Session…", Box::new(StartLogging)),
                            })
                            .separator()
                            .menu("Preferences…", Box::new(OpenPreferences))
                    }),
            )
            .child(
                Button::new("connect")
                    .small()
                    .label(if on { "Disconnect" } else { "Connect" })
                    .when(!on, |b| b.primary())
                    .when(on, |b| b.outline())
                    .on_click(cx.listener(|m, _, window, cx| m.toggle_connection(window, cx))),
            )
    }

    fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let (theme, s) = (cx.theme(), &self.s);
        let mut parts = vec![if s.is_connected() {
            "Connected".to_string()
        } else {
            "Disconnected".to_string()
        }];
        if s.is_connected() {
            parts.push(format!("{}:{}", s.conn.iface, s.conn.channel));
            parts.push(match s.slave() {
                Some(n) => format!("Slave, node {}", n.node_id),
                None => "Master".into(),
            });
            if let Some(e) = s.emulator() {
                parts.push(format!("Emulator, node {}", e.node_id));
            }
        }
        h_flex()
            .h(px(28.))
            .px_3()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.status_bar)
            .child(div().size(px(8.)).rounded_full().bg(if s.is_connected() {
                theme.success
            } else {
                theme.muted_foreground
            }))
            .child(parts.join("  ·  "))
            .child(div().flex_1())
            .when_some(s.trace_log.as_ref(), |d, log| {
                let name = log.path.file_name().unwrap_or_default().to_string_lossy();
                d.child(
                    h_flex()
                        .id("log-status")
                        .gap_2()
                        .text_color(theme.foreground)
                        .tooltip({
                            let path = log.path.display().to_string();
                            move |window, cx| gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                        })
                        .child(div().size(px(8.)).rounded_full().bg(theme.danger))
                        .child(format!("Logging to {name}  ·  {} frames", log.frames)),
                )
                .child(
                    Button::new("log-stop")
                        .xsmall()
                        .ghost()
                        .label("Stop")
                        .on_click(cx.listener(|m, _, _, cx| {
                            m.s.stop_trace_log();
                            cx.notify()
                        })),
                )
                .child(div().w(px(1.)).h(px(14.)).bg(theme.border))
            })
            .child(format!("Rx {}   Tx {}", s.rx_count, s.tx_count))
    }
}

impl Render for Main {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pages = self.pages();
        let page: AnyElement = match self.page {
            Page::Sdo => self.sdo_page(cx).into_any_element(),
            Page::Pdo => self.pdo_page(cx).into_any_element(),
            Page::Network => self.network_page(cx).into_any_element(),
            Page::Dictionary => self.dictionary_page(cx).into_any_element(),
        };
        let trace = self.attached(Section::Trace, cx);
        let drag_layer = self.drag_layer(cx);
        let theme = cx.theme();
        v_flex()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .key_context("Main")
            .track_focus(&self.focus)
            .on_action(cx.listener(|m, _: &NewWorkspace, w, cx| m.new_workspace(w, cx)))
            .on_action(cx.listener(|m, _: &OpenWorkspace, w, cx| m.open_workspace(w, cx)))
            .on_action(cx.listener(|m, _: &SaveWorkspace, w, cx| m.save_workspace(w, cx)))
            // Only one is available at a time; the menu bar greys out the other
            .when(self.s.trace_log.is_none(), |d| {
                d.on_action(cx.listener(|m, _: &StartLogging, _, cx| m.open_filter(FilterTarget::Log, cx)))
            })
            .when(self.s.trace_log.is_some(), |d| {
                d.on_action(cx.listener(|m, _: &StopLogging, _, cx| {
                    m.s.stop_trace_log();
                    cx.notify()
                }))
            })
            .child(self.toolbar(cx))
            .child(
                TabBar::new("pages")
                    .underline()
                    .px_3()
                    .selected_index(pages.iter().position(|p| *p == self.page).unwrap_or(0))
                    .children(pages.iter().map(|p| {
                        Tab::new().label(match p {
                            Page::Sdo => "SDO",
                            Page::Pdo => "PDO",
                            Page::Network => "Network",
                            Page::Dictionary => "Dictionary",
                        })
                    }))
                    .on_click(cx.listener(move |m, i: &usize, _, cx| {
                        m.page = pages[*i];
                        cx.notify()
                    })),
            )
            .child(div().flex_1().min_h_0().map(|d| {
                match trace {
                    Some(trace) => d.child(
                        v_resizable("split").child(resizable_panel().child(page)).child(
                            resizable_panel()
                                .size(px(280.))
                                .child(div().size_full().p_3().pt_0().child(trace)),
                        ),
                    ),
                    None => d.child(page),
                }
            }))
            .child(self.status_bar(cx))
            .when_some(drag_layer, |d, layer| d.cursor_grabbing().child(layer))
    }
}
