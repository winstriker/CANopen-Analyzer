//! The update check (on at startup if enabled in the preferences) and the dialog that downloads, installs and
//! restarts into a newer release. The work itself is in `canopen_transceiver::update`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use canopen_transceiver::update::{self, Release, VERSION};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::dialog::{Dialog, DialogFooter};
use gpui_kit::component::link::Link;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{Sizable, WindowExt, v_flex};
use gpui_kit::*;

use super::Main;
use super::prefs::Prefs;

#[derive(Default)]
pub(super) enum Updater {
    /// Not checked, up to date, or the check failed.
    #[default]
    Idle,
    Checking,
    Available(Release),
    /// Bytes received so far.
    Downloading(Release, Arc<AtomicU64>),
    /// What `update::restart` launches.
    Installed(Release, PathBuf),
}

impl Main {
    /// Looks for a newer release, if enabled in the preferences. `loud`: also reports "up to date" and errors
    /// (the user just turned it on); at startup a failed check (offline) only goes to stderr.
    pub(super) fn check_updates(&mut self, loud: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.global::<Prefs>().check_updates || !matches!(self.updater, Updater::Idle) {
            return;
        }
        self.updater = Updater::Checking;
        let task = cx.background_executor().spawn(async { update::check() });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            Self::in_window(&this, cx, |m, window, cx| {
                m.updater = Updater::Idle;
                match r {
                    Ok(Some(release)) => {
                        m.updater = Updater::Available(release);
                        m.open_update_dialog(window, cx);
                    }
                    Ok(None) if loud => {
                        window.push_notification(Notification::info(format!("v{VERSION} is the latest version")), cx)
                    }
                    Err(e) if loud => window.push_notification(Notification::error(e), cx),
                    Ok(None) => {}
                    Err(e) => eprintln!("{e}"),
                }
            });
        })
        .detach();
    }

    /// Shows the update dialog for the current state, replacing the one already open.
    pub(super) fn open_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.update_dialog.take() {
            window.close_dialog_by_id(id, cx);
        }
        let main = cx.entity();
        let id = window.open_dialog(cx, move |dialog, _, cx| {
            main.update(cx, |m, cx| m.update_dialog(dialog, cx))
        });
        self.update_dialog = Some(id);
    }

    fn update_dialog(&self, dialog: Dialog, cx: &mut Context<Self>) -> Dialog {
        let button = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
        let primary = |id, label, f: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            button(id, label)
                .primary()
                .on_click(cx.listener(move |m, _, window, cx| f(m, window, cx)))
        };
        let (body, action, close) = match &self.updater {
            Updater::Available(r) => (
                v_flex()
                    .gap_2()
                    .child(format!("Version {} is available. You have {VERSION}.", r.version))
                    .child(Link::new("update-notes").href(r.page.clone()).child("Release notes")),
                Some(primary("update-install", "Download and install", Self::download_update)),
                "Later",
            ),
            Updater::Downloading(r, done) => {
                let mb = |b: u64| b as f64 / 1e6;
                let done = done.load(Ordering::Relaxed);
                (
                    v_flex()
                        .gap_2()
                        .child(format!(
                            "Downloading version {}: {:.1} of {:.1} MB",
                            r.version,
                            mb(done),
                            mb(r.size)
                        ))
                        .child(Progress::new("update-progress").value(done as f32 * 100. / r.size.max(1) as f32)),
                    None,
                    "Hide",
                )
            }
            Updater::Installed(r, _) => (
                v_flex().child(format!("Version {} is installed. Restart to use it.", r.version)),
                Some(primary("update-restart", "Restart", Self::restart)),
                "Later",
            ),
            Updater::Idle | Updater::Checking => (v_flex(), None, "Close"),
        };
        let close = button("update-close", close)
            .outline()
            .on_click(|_, window, cx| window.close_dialog(cx));
        dialog
            .title("Update")
            .w(px(420.))
            .child(body)
            .footer(DialogFooter::new().child(close).children(action))
    }

    fn download_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Updater::Available(release) = std::mem::take(&mut self.updater) else {
            return;
        };
        let done = Arc::new(AtomicU64::new(0));
        self.updater = Updater::Downloading(release.clone(), done.clone());
        let task = cx.background_executor().spawn({
            let release = release.clone();
            async move { update::download(&release, &done).and_then(|archive| update::install(&archive)) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            Self::in_window(&this, cx, |m, window, cx| match r {
                Ok(path) => {
                    m.updater = Updater::Installed(release, path);
                    m.open_update_dialog(window, cx);
                }
                Err(e) => {
                    m.updater = Updater::Available(release); // the dialog's button retries
                    window.push_notification(Notification::error(e), cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Updater::Installed(_, path) = &self.updater else {
            return;
        };
        // Saved before the new instance starts and loads it (quitting saves again)
        self.save_autosave();
        match update::restart(path) {
            Ok(()) => cx.quit(),
            Err(e) => window.push_notification(Notification::error(e), cx),
        }
    }

    /// True while a download should refresh the dialog's progress.
    pub(super) fn update_downloading(&self) -> bool {
        matches!(self.updater, Updater::Downloading(..))
    }
}
