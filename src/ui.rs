//! The window: a thin view over `Session`, which holds all state and logic.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canopen_transceiver::bus::{BITRATES, default_channel, has_bitrate, interfaces};
use canopen_transceiver::protocol::*;
use canopen_transceiver::session::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme, Disableable, IconName, Sizable, Theme, ThemeRegistry, WindowExt, h_flex, resizable_panel, v_flex,
    v_resizable,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

gpui_kit::actions!(
    canopen,
    [NewWorkspace, OpenWorkspace, SaveWorkspace, OpenPreferences, Quit]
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
        Menu::new("CANopen Transceiver").items([
            MenuItem::action("Preferences…", OpenPreferences),
            MenuItem::separator(),
            MenuItem::action("Quit", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Workspace", NewWorkspace),
            MenuItem::action("Open Workspace…", OpenWorkspace),
            MenuItem::action("Save Workspace As…", SaveWorkspace),
        ]),
    ]);
    ThemeRegistry::global_mut(cx)
        .load_themes_from_str(include_str!("../assets/themes.json"))
        .expect("bundled themes");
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
    Some(dirs::config_dir()?.join("CanOpenTransceiver").join(name))
}

fn autosave_path() -> Option<PathBuf> {
    config_path(&format!("autosave.{EXT}"))
}

// ---------------------------------------------------------------- preferences

/// App preferences, saved apart from workspaces in `preferences.json`.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Prefs {
    /// Theme name from the registry; empty = follow the system's light/dark appearance.
    theme: String,
}

impl Global for Prefs {}

/// Applies the theme chosen in the preferences.
fn apply_theme(cx: &mut App) {
    let name = cx.global::<Prefs>().theme.clone();
    let registry = ThemeRegistry::global(cx);
    let light = registry.default_light_theme().clone();
    let dark = registry.default_dark_theme().clone();
    match registry.themes().get(name.as_str()).cloned() {
        Some(config) => Theme::update(cx, |t| t.apply_config(&config)),
        None => {
            Theme::update(cx, |t| {
                t.light_theme = light;
                t.dark_theme = dark;
            });
            Theme::sync_system_appearance(None, cx);
        }
    }
}

fn set_theme(name: String, cx: &mut App) {
    cx.global_mut::<Prefs>().theme = name;
    apply_theme(cx);
    if let Some(path) = config_path("preferences.json") {
        let json = serde_json::to_string_pretty(cx.global::<Prefs>()).unwrap_or_default();
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path)).and_then(|_| std::fs::write(&path, json));
    }
}

/// The open preferences window, so the menu item brings it to front instead of opening another.
struct PrefsWindow(AnyWindowHandle);

impl Global for PrefsWindow {}

fn open_preferences(cx: &mut App) {
    if let Some(&PrefsWindow(handle)) = cx.try_global::<PrefsWindow>()
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Preferences".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(460.), px(240.)),
            cx,
        ))),
        ..Default::default()
    };
    let task = gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| PrefsView));
    cx.spawn(async move |cx| {
        if let Ok((handle, _)) = task.await {
            cx.update(|cx| cx.set_global(PrefsWindow(handle)));
        }
    })
    .detach();
}

pub struct PrefsView;

impl Render for PrefsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = cx.global::<Prefs>().theme.clone();
        let mut themes = vec![(SharedString::from("System"), String::new())];
        themes.extend(ThemeRegistry::global(cx).sorted_themes().iter().map(|t| {
            let label = t.name.trim_start_matches("Default ").to_string();
            (label.into(), t.name.to_string())
        }));
        let label = themes
            .iter()
            .find(|(_, name)| *name == current)
            .map_or("System".into(), |(label, _)| label.clone());
        let theme = cx.theme();
        v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(div().text_xs().text_color(theme.muted_foreground).child("Appearance"))
            .child(
                h_flex()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .child("Theme")
                    .child(picker(
                        Button::new("theme").label(label).outline(),
                        themes,
                        Some(current),
                        &cx.entity(),
                        |_, name, _, cx| set_theme(name, cx),
                    )),
            )
    }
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
    NmtNode,
    SyncPeriod,
    TraceFilter,
    OdValue,
}

type Get = fn(&Session) -> String;
type Set = fn(&mut Session, &str);

/// (placeholder, read from session, write to session), in `F` order.
fn bindings() -> [(&'static str, Get, Set); 17] {
    [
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
        (
            "Filter: 185 705 SDO PDO…",
            |s| s.trace_filter.clone(),
            |s, v| s.trace_filter = v.into(),
        ),
        ("New value", |s| s.od_value.clone(), |s, v| s.od_value = v.into()),
    ]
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
    Pdo(u16),
}

pub struct Main {
    s: Session,
    fields: Vec<Field>,
    page: Page,
    autoscroll: bool,
    trace_rows: Vec<usize>, // indexes of the trace frames that pass the filter
    trace_scroll: UniformListScrollHandle,
    plots: Vec<(PlotTarget, AnyWindowHandle)>,
    workspace_path: Option<PathBuf>,
    dirty: bool,
    last_notify: Instant,
    focus: FocusHandle,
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
        subs.push(cx.on_app_quit(|m: &mut Main, _| {
            m.save_autosave();
            async {}
        }));
        // shortcut: cyclic frames are timed by this UI-thread timer (like the Python version's QTimers), so they
        // jitter while a frame renders; move `Session::poll` to its own thread if sub-ms periods must hold.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1)).await;
                if this.update_in(cx, |m, window, cx| m.tick(window, cx)).is_err() {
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
            autoscroll: true,
            trace_rows: Vec::new(),
            trace_scroll: UniformListScrollHandle::new(),
            plots: Vec::new(),
            workspace_path: None,
            dirty: false,
            last_notify: Instant::now(),
            focus,
            _subs: subs,
        };
        main.fix_page();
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
                let _ = this.update_in(cx, |_, window, _| shot(window, format!("{prefix}-{name}.png")));
            }
            let _ = this.update_in(cx, |m, window, cx| {
                m.s.disconnect();
                m.s.conn.mode = Mode::Slave;
                let r = m.s.connect();
                m.s.od_select((0x2001, 0));
                m.page = Page::Dictionary;
                m.sync_fields(true, window, cx);
                m.report(r, window, cx);
            });
            wait(1500).await;
            let _ = this.update_in(cx, |_, window, _| shot(window, format!("{prefix}-dictionary.png")));
            let _ = this.update(cx, |m, cx| m.open_plot(PlotTarget::Pdo(0x181), cx));
            wait(1500).await;
            let _ = this.update(cx, |m, cx| {
                if let Some((_, handle)) = m.plots.first() {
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

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dirty |= self.s.poll();
        for msg in std::mem::take(&mut self.s.messages) {
            window.push_notification(Notification::error(msg), cx);
        }
        let since = self.last_notify.elapsed();
        // the slave's dictionary changes without frames (0x2000 counts up): refresh it now and then
        if (self.dirty && since >= Duration::from_millis(33))
            || (self.s.slave().is_some() && since >= Duration::from_millis(200))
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
            let _ = this.update_in(cx, |m, window, cx| {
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
            let _ = this.update_in(cx, |m, window, cx| {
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
        self.plots
            .retain(|(t, handle)| *t != target || handle.update(cx, |_, window, _| window.activate_window()).is_err());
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
        };
        let pdo_len = match target {
            PlotTarget::Pdo(cob) => self.s.pdos.get(&cob).map_or(0, |p| p.data.len()),
            PlotTarget::Sdo(_) => 0,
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
        let task = gpui_kit::open_window(options, cx, move |_, cx| {
            cx.new(|cx| PlotView {
                _sub: cx.observe(&main, |_, _, cx| cx.notify()),
                main,
                target,
                start: 0,
                len: pdo_len.clamp(1, 4),
                kind: FieldKind::Unsigned,
                big_endian: false,
            })
        });
        cx.spawn(async move |this, cx| {
            if let Ok((handle, _)) = task.await {
                let _ = this.update(cx, |m, _| m.plots.push((target, handle)));
            }
        })
        .detach();
    }
}

// ---------------------------------------------------------------- small building blocks

/// A dropdown that shows the current choice and calls `on_pick` with the chosen value.
fn picker<V: 'static, T: Clone + PartialEq + 'static>(
    button: Button,
    options: Vec<(SharedString, T)>,
    current: Option<T>,
    view: &Entity<V>,
    on_pick: fn(&mut V, T, &mut Window, &mut Context<V>),
) -> impl IntoElement {
    let view = view.clone();
    button
        .small()
        .dropdown_caret(true)
        .dropdown_menu(move |menu, window, _| {
            options.iter().fold(menu, |menu, (name, value)| {
                let value = value.clone();
                menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(current.as_ref() == Some(&value))
                        .on_click(window.listener_for(&view, move |v, _, window, cx| {
                            on_pick(v, value.clone(), window, cx);
                            cx.notify();
                        })),
                )
            })
        })
}

/// A control with a small caption above it.
fn labeled(label: &'static str, control: impl IntoElement, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(label))
        .child(control)
}

fn card(title: &'static str, actions: impl IntoElement, body: impl IntoElement, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .min_h_0()
        .border_1()
        .border_color(theme.border)
        .rounded_lg()
        .overflow_hidden()
        .child(
            h_flex()
                .h(px(36.))
                .px_3()
                .gap_2()
                .justify_between()
                .bg(theme.table_head)
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.table_head_foreground)
                        .child(title),
                )
                .child(h_flex().gap_1().child(actions)),
        )
        .child(body)
}

/// Column: title and width in px (0 = take the remaining space).
type Col = (&'static str, f32);

fn cell(width: f32) -> Div {
    let d = div().overflow_hidden().whitespace_nowrap().text_ellipsis().px_2();
    if width > 0.0 {
        d.w(px(width)).flex_none()
    } else {
        d.flex_1().min_w_0()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Normal,
    Error,
    Tx,
    Selected,
}

/// A virtualized table; `row` returns the cells and tone of row `i`.
fn table<V: 'static>(
    id: &'static str,
    cols: &'static [Col],
    count: usize,
    scroll: Option<&UniformListScrollHandle>,
    cx: &Context<V>,
    row: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) -> (Vec<AnyElement>, Tone) + 'static,
) -> Div {
    let theme = cx.theme();
    let header = h_flex()
        .h(px(28.))
        .flex_none()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .children(cols.iter().map(|&(title, w)| cell(w).child(title)));
    let list = uniform_list(
        id,
        count,
        cx.processor(move |v, range: Range<usize>, window, cx| {
            range
                .map(|i| {
                    let (cells, tone) = row(v, i, window, cx);
                    let theme = cx.theme();
                    let (bg, fg) = match tone {
                        Tone::Error => (theme.danger.opacity(0.18), theme.foreground),
                        Tone::Selected => (theme.table_active, theme.foreground),
                        Tone::Tx => (gpui_kit::transparent_black(), theme.info),
                        Tone::Normal => (gpui_kit::transparent_black(), theme.foreground),
                    };
                    h_flex()
                        .id(i)
                        .w_full()
                        .h(px(26.))
                        .bg(bg)
                        .text_color(fg)
                        .when(i % 2 == 1 && bg == gpui_kit::transparent_black(), |d| {
                            d.bg(theme.table_even)
                        })
                        .hover(|d| d.bg(theme.table_hover))
                        .children(cells.into_iter().zip(cols).map(|(c, &(_, w))| cell(w).child(c)))
                })
                .collect::<Vec<_>>()
        }),
    )
    .flex_1()
    .when_some(scroll, |l, s| l.track_scroll(s));
    v_flex().flex_1().min_h_0().child(header).child(list)
}

fn text(s: impl Into<SharedString>) -> AnyElement {
    s.into().into_any_element()
}

fn mono(s: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .child(s.into())
        .into_any_element()
}

// ---------------------------------------------------------------- rendering

impl Main {
    fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let (theme, view, s) = (cx.theme(), cx.entity(), &self.s);
        let on = s.is_connected();
        let ifaces = interfaces()
            .into_iter()
            .map(|i| (SharedString::from(i), i.to_string()))
            .collect();
        let rates = BITRATES
            .iter()
            .map(|&b| (format!("{} kbit/s", b / 1000).into(), b))
            .collect();
        let modes = vec![("Master".into(), Mode::Master), ("Slave".into(), Mode::Slave)];
        let prefix = |t: &'static str| div().text_xs().text_color(theme.muted_foreground).child(t);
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
                    .prefix(prefix("Channel"))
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
                        .prefix(prefix("Node"))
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
                        .prefix(prefix("Node"))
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
                    .dropdown_menu(|menu, _, _| {
                        menu.menu("New Workspace", Box::new(NewWorkspace))
                            .menu("Open Workspace…", Box::new(OpenWorkspace))
                            .menu("Save Workspace As…", Box::new(SaveWorkspace))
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

    fn sdo_page(&self, cx: &Context<Self>) -> impl IntoElement {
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
                            .on_click(cx.listener(|m, _, w, cx| {
                                let r = m.s.sdo_transfer(Op::Read);
                                m.report(r, w, cx)
                            })),
                    )
                    .child(
                        Button::new("write")
                            .small()
                            .outline()
                            .label("Write")
                            .disabled(busy)
                            .on_click(cx.listener(|m, _, w, cx| {
                                let r = m.s.sdo_transfer(Op::Write);
                                m.report(r, w, cx)
                            })),
                    )
                    .child(div().w(px(12.)))
                    .child(labeled("Every ms", self.input(F::SdoPeriod).small().w(px(80.)), cx))
                    .child(
                        Button::new("cyc-read")
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .label("Cyclic read")
                            .on_click(cx.listener(|m, _, w, cx| {
                                let r = m.s.add_sdo_job(Op::Read);
                                m.report(r, w, cx)
                            })),
                    )
                    .child(
                        Button::new("cyc-write")
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .label("Cyclic write")
                            .on_click(cx.listener(|m, _, w, cx| {
                                let r = m.s.add_sdo_job(Op::Write);
                                m.report(r, w, cx)
                            })),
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
                        .on_change(cx.listener(move |m, on: &bool, w, cx| {
                            let r = m.s.set_sdo_job(id, *on);
                            m.report(r, w, cx)
                        }))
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
                    h_flex()
                        .child(
                            Button::new("sdo-all-on")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Play)
                                .tooltip("Start all")
                                .on_click(cx.listener(|m, _, w, cx| {
                                    let r = m.s.set_sdo_job(0, true);
                                    m.report(r, w, cx)
                                })),
                        )
                        .child(
                            Button::new("sdo-all-off")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Pause)
                                .tooltip("Stop all")
                                .on_click(cx.listener(|m, _, w, cx| {
                                    let r = m.s.set_sdo_job(0, false);
                                    m.report(r, w, cx)
                                })),
                        ),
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

    fn pdo_page(&self, cx: &Context<Self>) -> impl IntoElement {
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
                    .on_click(cx.listener(|m, _, w, cx| {
                        let r = m.s.send_pdo();
                        m.report(r, w, cx)
                    })),
            )
            .child(div().w(px(12.)))
            .child(labeled("Every ms", self.input(F::PdoPeriod).small().w(px(80.)), cx))
            .child(
                Button::new("pdo-add")
                    .small()
                    .ghost()
                    .icon(IconName::Plus)
                    .label("Cyclic")
                    .on_click(cx.listener(|m, _, w, cx| {
                        let r = m.s.add_pdo_job();
                        m.report(r, w, cx)
                    })),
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
                        .on_change(cx.listener(move |m, on: &bool, w, cx| {
                            let r = m.s.set_pdo_job(id, *on);
                            m.report(r, w, cx)
                        }))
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
                    h_flex()
                        .child(
                            Button::new("pdo-all-on")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Play)
                                .tooltip("Start all")
                                .on_click(cx.listener(|m, _, w, cx| {
                                    let r = m.s.set_pdo_job(0, true);
                                    m.report(r, w, cx)
                                })),
                        )
                        .child(
                            Button::new("pdo-all-off")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Pause)
                                .tooltip("Stop all")
                                .on_click(cx.listener(|m, _, w, cx| {
                                    let r = m.s.set_pdo_job(0, false);
                                    m.report(r, w, cx)
                                })),
                        ),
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

    fn network_page(&self, cx: &Context<Self>) -> impl IntoElement {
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
                                .prefix(div().text_xs().text_color(cx.theme().muted_foreground).child("Node")),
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
                                .on_click(cx.listener(move |m, _, w, cx| {
                                    let r = m.s.send_nmt(cmd);
                                    m.report(r, w, cx)
                                }))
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
                        .on_click(cx.listener(|m, _, w, cx| {
                            let r = m.s.send_sync();
                            m.report(r, w, cx)
                        })),
                )
                .child(
                    Switch::new("sync-on")
                        .label("Cyclic")
                        .checked(s.sync_on)
                        .on_change(cx.listener(|m, on: &bool, w, cx| {
                            let r = m.s.set_sync(*on);
                            m.report(r, w, cx)
                        })),
                )
                .child(
                    self.input(F::SyncPeriod)
                        .small()
                        .w(px(110.))
                        .suffix(div().text_xs().text_color(cx.theme().muted_foreground).child("ms")),
                ),
            cx,
        );

        const NODE_COLS: &[Col] = &[("Node", 64.), ("State", 160.), ("Heartbeat", 120.), ("Last EMCY", 0.)];
        let ids: Vec<u8> = s.nodes.keys().copied().collect();
        let nodes = table(
            "nodes",
            NODE_COLS,
            ids.len(),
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

    fn dictionary_page(&self, cx: &Context<Self>) -> impl IntoElement {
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
        let rows = table("od", COLS, keys.len(), None, cx, move |m: &mut Main, i, _, cx| {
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
                            .on_click(cx.listener(|m, _, w, cx| {
                                let r = m.s.od_set();
                                m.report(r, w, cx)
                            })),
                    ),
            )
    }

    fn trace(&mut self, cx: &Context<Self>) -> impl IntoElement {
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
        let trace = self.trace(cx).into_any_element();
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .key_context("Main")
            .track_focus(&self.focus)
            .on_action(cx.listener(|m, _: &NewWorkspace, w, cx| m.new_workspace(w, cx)))
            .on_action(cx.listener(|m, _: &OpenWorkspace, w, cx| m.open_workspace(w, cx)))
            .on_action(cx.listener(|m, _: &SaveWorkspace, w, cx| m.save_workspace(w, cx)))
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
            .child(
                div().flex_1().min_h_0().child(
                    v_resizable("split").child(resizable_panel().child(page)).child(
                        resizable_panel()
                            .size(px(280.))
                            .child(div().size_full().p_3().pt_0().child(trace)),
                    ),
                ),
            )
            .child(self.status_bar(cx))
    }
}

// ---------------------------------------------------------------- plot window

pub struct PlotView {
    main: Entity<Main>,
    target: PlotTarget,
    // PDO plots: which bytes of the frame to decode, and how
    start: usize,
    len: usize,
    kind: FieldKind,
    big_endian: bool,
    _sub: Subscription,
}

impl Render for PlotView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let s = &self.main.read(cx).s;
        let mut info = String::new();
        let mut error = None;
        let points: Vec<(f64, f64)> = match self.target {
            PlotTarget::Sdo(id) => match s.sdo_jobs.iter().find(|j| j.id == id) {
                Some(j) => {
                    info = j.result.clone();
                    j.samples.iter().copied().collect()
                }
                None => {
                    error = Some("This cyclic read was removed".to_string());
                    Vec::new()
                }
            },
            PlotTarget::Pdo(cob) => {
                let history = s.pdos.get(&cob).map(|p| &p.history);
                let decode = |d: &[u8]| decode_field(d, self.start, self.len, self.kind, self.big_endian);
                match history
                    .into_iter()
                    .flatten()
                    .map(|(ts, d)| decode(d).map(|v| v.map(|v| (*ts, v))))
                    .collect::<Result<Vec<_>, _>>()
                {
                    Ok(points) => {
                        if let Some((_, last)) = history.and_then(|h| h.back()) {
                            let end = (self.start + self.len).min(last.len());
                            let value = decode(last).ok().flatten().map_or("frame too short".into(), fmt_g);
                            info = format!(
                                "[{}]   bytes {}..{} = [{}]   {value}",
                                hex(last),
                                self.start,
                                self.start + self.len - 1,
                                hex(&last[self.start.min(end)..end])
                            );
                        }
                        points.into_iter().flatten().collect()
                    }
                    Err(e) => {
                        error = Some(e);
                        Vec::new()
                    }
                }
            }
        };
        let theme = cx.theme();
        let controls = match self.target {
            PlotTarget::Sdo(_) => None,
            PlotTarget::Pdo(_) => Some(
                h_flex()
                    .gap_3()
                    .child(labeled(
                        "Start byte",
                        picker(
                            Button::new("start").label(self.start.to_string()).outline(),
                            (0..8).map(|i| (i.to_string().into(), i)).collect(),
                            Some(self.start),
                            &view,
                            |p, v, _, _| {
                                p.start = v;
                                p.len = p.len.min(8 - v);
                            },
                        ),
                        cx,
                    ))
                    .child(labeled(
                        "Bytes",
                        picker(
                            Button::new("len").label(self.len.to_string()).outline(),
                            (1..=8 - self.start).map(|i| (i.to_string().into(), i)).collect(),
                            Some(self.len),
                            &view,
                            |p, v, _, _| p.len = v,
                        ),
                        cx,
                    ))
                    .child(labeled(
                        "Order",
                        picker(
                            Button::new("order")
                                .label(if self.big_endian { "Big-endian" } else { "Little-endian" })
                                .outline(),
                            vec![("Little-endian".into(), false), ("Big-endian".into(), true)],
                            Some(self.big_endian),
                            &view,
                            |p, v, _, _| p.big_endian = v,
                        ),
                        cx,
                    ))
                    .child(labeled(
                        "Type",
                        picker(
                            Button::new("kind").label(format!("{:?}", self.kind)).outline(),
                            vec![
                                ("Unsigned".into(), FieldKind::Unsigned),
                                ("Signed".into(), FieldKind::Signed),
                                ("Float".into(), FieldKind::Float),
                            ],
                            Some(self.kind),
                            &view,
                            |p, v, _, _| {
                                p.kind = v;
                                if v == FieldKind::Float && p.len != 4 && p.len != 8 {
                                    p.len = 4.min(8 - p.start);
                                }
                            },
                        ),
                        cx,
                    )),
            ),
        };
        let target = self.target;
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .children(controls)
            .child(match error {
                Some(e) => div().text_color(theme.danger).child(e),
                None => div()
                    .text_color(theme.muted_foreground)
                    .font_family(theme.mono_font_family.clone())
                    .child(info),
            })
            .child(chart(points, theme.chart_1, theme.border, theme.muted_foreground))
            .child(
                h_flex()
                    .justify_end()
                    .child(
                        Button::new("clear")
                            .small()
                            .outline()
                            .label("Clear")
                            .on_click(cx.listener(move |p, _, _, cx| {
                                p.main.update(cx, |m, cx| {
                                    match target {
                                        PlotTarget::Sdo(id) => m.s.clear_samples(id),
                                        PlotTarget::Pdo(cob) => {
                                            if let Some(p) = m.s.pdos.get_mut(&cob) {
                                                p.history.clear()
                                            }
                                        }
                                    }
                                    cx.notify()
                                })
                            })),
                    ),
            )
    }
}

/// Line chart of (timestamp, value) points with min/max and time labels.
fn chart(points: Vec<(f64, f64)>, line: Hsla, grid: Hsla, label: Hsla) -> AnyElement {
    if points.is_empty() {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_color(label)
            .child("No data yet")
            .into_any_element();
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &(x, y) in &points {
        (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
    }
    let pad = if y1 > y0 { (y1 - y0) * 0.1 } else { 1.0 };
    (y0, y1) = (y0 - pad, y1 + pad);
    let corner = |top: bool, left: bool, s: String| {
        div()
            .absolute()
            .when(top, |d| d.top_1())
            .when(!top, |d| d.bottom_1())
            .when(left, |d| d.left_2())
            .when(!left, |d| d.right_2())
            .text_xs()
            .text_color(label)
            .child(s)
    };
    div()
        .flex_1()
        .relative()
        .border_1()
        .border_color(grid)
        .rounded_md()
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                    for i in 1..4 {
                        let y = b.origin.y + px(h * i as f32 / 4.0);
                        window.paint_quad(fill(
                            Bounds::new(point(b.origin.x, y), size(b.size.width, px(1.))),
                            grid.opacity(0.5),
                        ));
                    }
                    let map = |&(x, y): &(f64, f64)| {
                        let fx = if x1 > x0 { (x - x0) / (x1 - x0) } else { 0.5 };
                        point(
                            b.origin.x + px(fx as f32 * w),
                            b.origin.y + px(((y1 - y) / (y1 - y0)) as f32 * h),
                        )
                    };
                    if points.len() == 1 {
                        let p = map(&points[0]);
                        window.paint_quad(fill(Bounds::centered_at(p, size(px(5.), px(5.))), line));
                        return;
                    }
                    let mut path = PathBuilder::stroke(px(1.5));
                    path.move_to(map(&points[0]));
                    for p in &points[1..] {
                        path.line_to(map(p));
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, line);
                    }
                },
            )
            .size_full(),
        )
        .child(corner(true, true, fmt_g(y1 - pad)))
        .child(corner(false, true, format!("{}   {}", fmt_g(y0 + pad), clock(x0))))
        .child(corner(false, false, clock(x1)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    //! UI integration test: real clicks and typing in a headless window, checked against the session.
    use std::time::{Duration, Instant};

    use canopen_transceiver::session::Op;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions, px, size,
    };

    use super::{F, Main};

    fn field(f: F) -> (&'static str, usize) {
        ("field", f as usize)
    }

    /// Polls the session until `done` (the 1 ms UI timer doesn't run on the test clock; the bus threads do).
    fn wait(cx: &mut TestAppContext, main: &Entity<Main>, done: impl Fn(&Main) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if cx.update(|cx| {
                main.update(cx, |m, _| {
                    m.s.poll();
                    done(m)
                })
            }) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }

    fn type_into(handle: AnyWindowHandle, cx: &mut TestAppContext, f: F, text: &str) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(field(f), cx);
            window.press("secondary-a", cx);
            window.input(text, cx);
        })
        .unwrap();
    }

    fn click(handle: AnyWindowHandle, cx: &mut TestAppContext, id: &'static str) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn drives_the_session_through_the_window(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(super::init);
        let bounds = Bounds::new(Default::default(), size(px(1280.), px(900.)));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let (handle, main) = cx
            .update(|cx| gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Main::new(window, cx))))
            .await
            .expect("open window");

        // Connect on a channel of our own, with the emulator (default node 1)
        let channel = format!("ui-test-{}", std::process::id());
        type_into(handle, cx, F::Channel, &channel);
        click(handle, cx, "connect");
        cx.update(|cx| {
            let s = &main.read(cx).s;
            assert!(s.is_connected() && s.emulator().is_some());
            assert_eq!(s.conn.channel, channel);
        });

        // Read the device name (segmented upload)
        click(handle, cx, "read");
        assert!(wait(cx, &main, |m| m.s.sdo_log.len() == 1));
        cx.update(|cx| assert!(main.read(cx).s.sdo_log[0].result.starts_with("CANopen Emulator")));

        // Write a string with Enter in the value field, then read it back
        type_into(handle, cx, F::SdoIndex, "0x2002");
        type_into(handle, cx, F::SdoValue, "from the UI");
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .unwrap();
        assert!(wait(cx, &main, |m| m.s.sdo_log.len() == 2));
        click(handle, cx, "read");
        assert!(wait(cx, &main, |m| m.s.sdo_log.len() == 3));
        cx.update(|cx| {
            let log = &main.read(cx).s.sdo_log;
            assert!(log[1].result.starts_with("OK") && log[0].result.starts_with("from the UI"));
        });

        // An invalid index is rejected: nothing is sent or scheduled
        type_into(handle, cx, F::SdoIndex, "zz");
        click(handle, cx, "read");
        click(handle, cx, "cyc-read");
        cx.update(|cx| {
            let s = &main.read(cx).s;
            assert!(s.sdo_log.len() == 3 && !s.sdo_busy && s.sdo_jobs.is_empty());
        });

        // A cyclic read from the form
        type_into(handle, cx, F::SdoIndex, "0x1017");
        type_into(handle, cx, F::SdoPeriod, "20");
        click(handle, cx, "cyc-read");
        assert!(wait(cx, &main, |m| m.s.sdo_jobs.first().is_some_and(|j| j.count >= 3)));
        cx.update(|cx| {
            let j = &main.read(cx).s.sdo_jobs[0];
            assert_eq!((j.op, j.index, j.period_ms, j.active), (Op::Read, 0x1017, 20, true));
        });

        // Network tab: NMT start, then the emulator's TPDO1 shows up
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("pages").click(2usize, cx);
            window.render_frame(cx);
            window.click(("nmt", 1u32), cx);
        })
        .unwrap();
        assert!(wait(cx, &main, |m| m.s.pdos.contains_key(&0x181)));

        // PDO tab: send an RPDO1 built from the preset and node
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("pages").click(1usize, cx);
        })
        .unwrap();
        type_into(handle, cx, F::PdoData, "01 02 03");
        click(handle, cx, "pdo-send");
        assert!(wait(cx, &main, |m| m
            .s
            .trace
            .iter()
            .any(|f| !f.rx && f.cob_id == 0x201 && f.data == [1, 2, 3])));

        // Disconnect stops everything
        click(handle, cx, "connect");
        cx.update(|cx| {
            let s = &main.read(cx).s;
            assert!(!s.is_connected() && s.sdo_jobs.iter().all(|j| !j.active));
        });
    }

    #[gpui_kit::test]
    async fn preferences_switch_themes(cx: &mut TestAppContext) {
        use gpui_kit::component::{ActiveTheme as _, ThemeRegistry};
        cx.update(gpui_kit::init);
        cx.update(super::init);
        cx.update(|cx| {
            let names: Vec<String> = ThemeRegistry::global(cx)
                .sorted_themes()
                .iter()
                .map(|t| t.name.to_string())
                .collect();
            for name in ["Default Light", "Default Dark", "Paper", "Mint", "Graphite", "Ocean"] {
                assert!(names.iter().any(|n| n == name), "missing theme {name}");
            }
            // Every theme applies, with its own mode and colors
            let mut backgrounds = Vec::new();
            for name in &names {
                super::set_theme(name.clone(), cx);
                let theme = cx.theme();
                assert_eq!(theme.theme_name().as_ref(), name.as_str());
                assert_eq!(
                    theme.is_dark(),
                    name == "Default Dark" || name == "Graphite" || name == "Ocean"
                );
                backgrounds.push(theme.background);
            }
            backgrounds.dedup();
            assert_eq!(backgrounds.len(), names.len());
            // System: back to the default theme for the system's appearance
            super::set_theme(String::new(), cx);
            assert!(cx.theme().theme_name().starts_with("Default "));
        });

        // The menu action opens one preferences window, a second one only focuses it
        let count = |cx: &mut TestAppContext| cx.update(|cx| cx.windows().len());
        cx.update(|cx| cx.dispatch_action(&super::OpenPreferences));
        cx.run_until_parked();
        assert_eq!(count(cx), 1);
        cx.update(|cx| cx.dispatch_action(&super::OpenPreferences));
        cx.run_until_parked();
        assert_eq!(count(cx), 1);
    }
}
