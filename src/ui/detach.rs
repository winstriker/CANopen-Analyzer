//! Cards that can be dragged out of the main window by their title into a window of their own, and put back by
//! closing that window or, if enabled in the preferences, by dragging it (by its title bar) onto the main window.

use std::time::Duration;

use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::*;

use super::Main;
use super::prefs::Prefs;
use super::widgets::{card_frame, card_header};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Section {
    SdoJobs,
    SdoLog,
    PdoJobs,
    PdoRx,
    Trace,
}

impl Section {
    /// The card's title.
    fn label(self) -> &'static str {
        match self {
            Section::SdoJobs | Section::PdoJobs => "Cyclic",
            Section::SdoLog => "Log",
            Section::PdoRx => "Received",
            Section::Trace => "Trace",
        }
    }

    /// The title of its own window.
    fn title(self) -> &'static str {
        match self {
            Section::SdoJobs => "SDO Cyclic",
            Section::SdoLog => "SDO Log",
            Section::PdoJobs => "PDO Cyclic",
            Section::PdoRx => "PDO Received",
            Section::Trace => "Trace",
        }
    }

    fn size(self) -> Size<Pixels> {
        match self {
            Section::Trace => size(px(900.), px(420.)),
            _ => size(px(820.), px(360.)),
        }
    }
}

/// A card title being dragged: where the mouse went down and where it is now (main window px).
#[derive(Clone, Copy)]
pub struct CardDrag {
    section: Section,
    from: Point<Pixels>,
    at: Point<Pixels>,
}

impl CardDrag {
    /// Moved far enough to be a drag, not a click.
    fn moved(&self, to: Point<Pixels>) -> bool {
        (to.x - self.from.x).abs() + (to.y - self.from.y).abs() > px(6.)
    }
}

/// `p` (window px) is outside a window content of `size`.
pub(super) fn outside(p: Point<Pixels>, size: Size<Pixels>) -> bool {
    p.x < px(0.) || p.y < px(0.) || p.x > size.width || p.y > size.height
}

impl Main {
    pub(super) fn is_detached(&self, section: Section) -> bool {
        self.detached.iter().any(|(s, _)| *s == section)
    }

    /// The card of `section`, for the main window or its own.
    pub(super) fn section(&mut self, section: Section, cx: &Context<Self>) -> Div {
        match section {
            Section::SdoJobs => self.sdo_jobs(cx),
            Section::SdoLog => self.sdo_log(cx),
            Section::PdoJobs => self.pdo_jobs(cx),
            Section::PdoRx => self.pdo_rx(cx),
            Section::Trace => self.trace(cx),
        }
    }

    /// The card of `section` if it's in the main window.
    pub(super) fn attached(&mut self, section: Section, cx: &Context<Self>) -> Option<Div> {
        (!self.is_detached(section)).then(|| self.section(section, cx))
    }

    /// A card whose title can be dragged out of the main window.
    pub(super) fn section_card(
        &self,
        section: Section,
        actions: impl IntoElement,
        body: impl IntoElement,
        cx: &Context<Self>,
    ) -> Div {
        let mut header = card_header(section.label(), actions, cx);
        if !self.is_detached(section) {
            header = header.cursor_grab().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |m, e: &MouseDownEvent, _, cx| {
                    m.drag = Some(CardDrag {
                        section,
                        from: e.position,
                        at: e.position,
                    });
                    cx.notify()
                }),
            );
        }
        card_frame(header, body, cx)
    }

    /// While a card title is dragged: the label under the mouse and window-level listeners that follow the mouse
    /// outside the window (the platform keeps sending a drag's events to the window it started in).
    pub(super) fn drag_layer(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let drag = self.drag?;
        let view = cx.entity();
        let listeners = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let v = view.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        v.update(cx, |m, cx| {
                            match (&mut m.drag, e.pressed_button) {
                                (Some(d), Some(MouseButton::Left)) => d.at = e.position,
                                _ => m.drag = None, // the button went up somewhere we didn't hear about
                            }
                            cx.notify()
                        });
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                        view.update(cx, |m, cx| m.drop_card(e.position, window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_0();
        let theme = cx.theme();
        let ghost = drag.moved(drag.at).then(|| {
            div()
                .absolute()
                .left(drag.at.x + px(12.))
                .top(drag.at.y + px(8.))
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_md()
                .text_xs()
                .child(drag.section.title())
        });
        Some(div().child(listeners).children(ghost).into_any_element())
    }

    /// The dragged title was let go at `at`: outside the window it opens the card in its own window there.
    pub(super) fn drop_card(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        cx.notify();
        if drag.moved(at) && outside(at, window.viewport_size()) {
            self.detach(drag.section, at, window, cx);
        }
    }

    /// Opens `section` in its own window, its title bar under `at` (main window px).
    // shortcut: positions use `Window::bounds`, which is per display on macOS: a drop on another display may place
    // the window off. Upgrade path: display-aware placement once gpui exposes global coordinates.
    pub(super) fn detach(&mut self, section: Section, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let b = window.bounds();
        let title_h = (b.size.height - window.viewport_size().height).max(px(0.));
        let pointer = b.origin + point(at.x, at.y + title_h);
        let size = section.size();
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(section.title().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                pointer - point(size.width / 2., title_h / 2.),
                size,
            ))),
            ..Default::default()
        };
        self.detached.push((section, None));
        let main = cx.entity();
        let task = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| SectionView::new(main, section, window, cx))
        });
        cx.spawn(async move |this, cx| {
            let handle = task.await.ok().map(|(h, _)| h);
            let _ = this.update(cx, |m, cx| {
                match handle {
                    Some(h) => m
                        .detached
                        .iter_mut()
                        .filter(|(s, _)| *s == section)
                        .for_each(|e| e.1 = Some(h)),
                    None => m.detached.retain(|(s, _)| *s != section),
                }
                cx.notify()
            });
        })
        .detach();
    }

    /// Puts `section` back in the main window and closes its own.
    pub(super) fn reattach(&mut self, section: Section, cx: &mut Context<Self>) {
        let Some(ix) = self.detached.iter().position(|(s, _)| *s == section) else {
            return;
        };
        let (_, handle) = self.detached.remove(ix);
        let main_window = self.main_window;
        cx.defer(move |cx| {
            if let Some(h) = handle {
                let _ = h.update(cx, |_, window, _| window.remove_window());
            }
            let _ = main_window.update(cx, |_, window, _| window.activate_window());
        });
        cx.notify();
    }

    /// The window of `section` was dragged with the mouse at `pointer` (screen px): over the main window, it goes back
    /// if the preferences allow it.
    pub(super) fn dropped_window(&mut self, section: Section, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        if !cx.global::<Prefs>().drag_reattach {
            return;
        }
        let over = self
            .main_window
            .update(cx, |_, window, _| window.bounds().contains(&pointer));
        if over.unwrap_or(false) {
            self.reattach(section, cx);
        }
    }

    /// A window was closed: a card's own window puts the card back.
    pub(super) fn window_closed(&mut self, id: WindowId, cx: &mut Context<Self>) {
        let n = self.detached.len();
        self.detached.retain(|(_, h)| h.is_none_or(|h| h.window_id() != id));
        if self.detached.len() != n {
            cx.notify();
        }
    }
}

/// The window of a dragged-out card: Main renders it, this only watches the window being moved.
pub struct SectionView {
    main: Entity<Main>,
    section: Section,
    bounds: Bounds<Pixels>,
    moves: u64,
    _subs: Vec<Subscription>,
}

impl SectionView {
    fn new(main: Entity<Main>, section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        SectionView {
            main: main.clone(),
            section,
            bounds: window.bounds(),
            moves: 0,
            _subs: vec![
                cx.observe(&main, |_, _, cx| cx.notify()),
                cx.observe_window_bounds(window, |v, window, cx| v.moved(window, cx)),
            ],
        }
    }

    /// Checks where the window was dropped once it has stopped moving (a move reports every step on some platforms;
    /// on macOS the UI thread is blocked until the drag ends).
    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let b = window.bounds();
        // Moved, not resized (a resize by the left or top edge moves the origin too)
        let moved = b.size == self.bounds.size && b.origin != self.bounds.origin;
        self.bounds = b;
        if !moved {
            return;
        }
        self.moves += 1;
        let n = self.moves;
        // The mouse is on the title bar, above the content (y < 0)
        let title_h = b.size.height - window.viewport_size().height;
        let mouse = window.mouse_position();
        let pointer = b.origin + point(mouse.x, mouse.y + title_h);
        let section = self.section;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let _ = this.update(cx, |v, cx| {
                if v.moves == n {
                    v.main.update(cx, |m, cx| m.dropped_window(section, pointer, cx));
                }
            });
        })
        .detach();
    }
}

impl Render for SectionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = self.section;
        let card = self.main.update(cx, |m, cx| m.section(section, cx).flex_1());
        let theme = cx.theme();
        v_flex()
            .size_full()
            .p_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(card)
    }
}
