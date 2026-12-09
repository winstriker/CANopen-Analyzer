//! Preferences: theme choice and window behavior, saved apart from workspaces.

use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Theme, ThemeRegistry, h_flex, v_flex};
use gpui_kit::*;

use super::config_path;
use super::widgets::{caption, picker};

/// App preferences, saved apart from workspaces in `preferences.json`.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Prefs {
    /// Theme name from the registry; empty = follow the system's light/dark appearance.
    pub(super) theme: String,
    /// A dragged-out card goes back when its window is dropped on the main window (else only by closing it).
    pub(super) drag_reattach: bool,
    /// Look for a newer release on GitHub at startup (and right away when turned on).
    pub(super) check_updates: bool,
}

impl Global for Prefs {}

/// Applies the theme chosen in the preferences.
pub(super) fn apply_theme(cx: &mut App) {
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

pub(super) fn set_theme(name: String, cx: &mut App) {
    cx.global_mut::<Prefs>().theme = name;
    apply_theme(cx);
    save(cx);
}

fn save(cx: &App) {
    if let Some(path) = config_path("preferences.json") {
        let json = serde_json::to_string_pretty(cx.global::<Prefs>()).unwrap_or_default();
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path)).and_then(|_| std::fs::write(&path, json));
    }
}

/// The open preferences window, so the menu item brings it to front instead of opening another.
pub(super) struct PrefsWindow(pub(super) AnyWindowHandle);

impl Global for PrefsWindow {}

pub(super) fn open_preferences(cx: &mut App) {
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
            size(px(460.), px(380.)),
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

pub(super) struct PrefsView;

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
        let drag_reattach = cx.global::<Prefs>().drag_reattach;
        let check_updates = cx.global::<Prefs>().check_updates;
        let theme = cx.theme();
        let row = || {
            h_flex()
                .justify_between()
                .px_3()
                .py_2()
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
        };
        v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(caption("Appearance", cx))
            .child(row().child("Theme").child(picker(
                Button::new("theme").label(label).outline(),
                themes,
                Some(current),
                &cx.entity(),
                |_, name, _, cx| set_theme(name, cx),
            )))
            .child(div().h_2())
            .child(caption("Windows", cx))
            .child(
                row().child("Reattach by dropping on the main window").child(
                    Switch::new("drag-reattach")
                        .checked(drag_reattach)
                        .on_change(|on: &bool, _, cx| {
                            cx.global_mut::<Prefs>().drag_reattach = *on;
                            save(cx);
                            cx.refresh_windows();
                        }),
                ),
            )
            .child(div().h_2())
            .child(caption("Updates", cx))
            .child(
                row().child("Check for updates at startup").child(
                    Switch::new("check-updates")
                        .checked(check_updates)
                        .on_change(|on: &bool, _, cx| {
                            cx.global_mut::<Prefs>().check_updates = *on; // the main window checks now (observer)
                            save(cx);
                            cx.refresh_windows();
                        }),
                ),
            )
    }
}
