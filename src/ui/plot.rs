//! Plot window: a cyclic SDO read, or a byte range of a received or sent PDO, over time.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use canopen_transceiver::protocol::*;
use canopen_transceiver::session::{Session, pdo_points};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::*;

use super::widgets::{Col, FieldEditor, Tone, card, field_pickers, labeled, mono, table};
use super::{Main, PlotTarget, clock};

pub struct PlotView {
    main: Entity<Main>,
    target: PlotTarget,
    // PDO plots: which bytes of the frame to decode, and how
    start: usize,
    len: usize,
    kind: FieldKind,
    big_endian: bool,
    /// Set while paused: the data shown, copied when Pause was pressed
    frozen: Option<Frozen>,
    /// Vertical scale; an empty field means automatic
    pub(super) y_min: Entity<InputState>,
    pub(super) y_max: Entity<InputState>,
    /// Time range picked with a drag selection; None = all data
    zoom: Option<(f64, f64)>,
    /// Value range picked with a drag selection; wins over the Y fields until Reset zoom
    y_zoom: Option<(f64, f64)>,
    /// Automatic value range of the last frame, for Auto range
    auto_y: (f64, f64),
    /// Ranges drawn in the last frame ([x0, x1, y0, y1]) and where the plot area was, to map a drag to data
    pub(super) ranges: [f64; 4],
    pub(super) area: Rc<Cell<Bounds<Pixels>>>,
    /// Drag selection in progress: start and current mouse position
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    /// Points drawn in the last frame: the cursor's point and the ranges to scroll in come from them
    points: Rc<Vec<(f64, f64)>>,
    /// Mouse position while it's over the plot area: the cursor shows the point at its time
    hover: Option<Point<Pixels>>,
    /// Timestamp of the cursor's point when the context menu was opened; the cursor stays there until it closes
    pub(super) menu_at: Option<f64>,
    /// Counts right-clicks, so a replaced menu closing doesn't release the new menu's point
    menu_gen: u64,
    /// Pinned points (timestamps), shown wherever the mouse is
    pub(super) pins: Vec<f64>,
    /// Measuring from this point (timestamp): the cursor shows its distance from it; a click fixes the measure
    pub(super) anchor: Option<f64>,
    /// Fixed measures, in color order
    pub(super) measures: Vec<Measure>,
    /// Scrollbar thumb being dragged
    bar_drag: Option<BarDrag>,
    _subs: Vec<Subscription>,
}

enum Frozen {
    Sdo(VecDeque<(f64, f64)>),
    Pdo(VecDeque<(f64, Vec<u8>)>),
}

/// A measure between two points (timestamps), drawn in its oscilloscope color while `shown`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Measure {
    pub a: f64,
    pub b: f64,
    /// Index into `MEASURE_COLORS`; also its name (M1..M4)
    pub color: usize,
    pub shown: bool,
}

/// Measure colors, like oscilloscope channels: yellow, magenta, cyan, green.
const MEASURE_COLORS: [u32; 4] = [0xE6B800, 0xD63AD6, 0x00ACC1, 0x43A047];

fn measure_color(slot: usize) -> Hsla {
    rgb(MEASURE_COLORS[slot % MEASURE_COLORS.len()]).into()
}

/// Time (s) and value from `a` to `b`, as shown in the measure tag and table.
pub(super) fn delta_text(a: (f64, f64), b: (f64, f64)) -> (String, String) {
    let (dt, dv) = (b.0 - a.0, b.1 - a.1);
    let sign = if dv >= 0.0 { "+" } else { "" };
    (format!("{dt:+.3}"), format!("{sign}{}", fmt_g(dv)))
}

/// A scrollbar thumb drag: which bar, where the mouse started along it, the range then,
/// the scroll extent and the track length.
struct BarDrag {
    vertical: bool,
    from: Pixels,
    range: (f64, f64),
    extent: (f64, f64),
    len: Pixels,
}

/// The PDO bytes a plot shows first.
#[derive(Clone, Copy)]
pub(super) struct PlotField {
    pub start: usize,
    pub len: usize,
    pub kind: FieldKind,
    pub big_endian: bool,
}

impl Default for PlotField {
    fn default() -> Self {
        Self {
            start: 0,
            len: 1,
            kind: FieldKind::Unsigned,
            big_endian: false,
        }
    }
}

/// Frames of a received PDO or sent by a cyclic PDO; None for SDO plots or if it's gone.
fn pdo_history(s: &Session, target: PlotTarget) -> Option<&VecDeque<(f64, Vec<u8>)>> {
    match target {
        PlotTarget::Pdo(cob) => s.pdos.get(&cob).map(|p| &p.history),
        PlotTarget::PdoJob(id) => s.pdo_jobs.iter().find(|j| j.id == id).map(|j| &j.history),
        PlotTarget::Sdo(_) => None,
    }
}

impl FieldEditor for PlotView {
    fn field_mut(&mut self) -> (&mut usize, &mut usize, &mut FieldKind, &mut bool) {
        (&mut self.start, &mut self.len, &mut self.kind, &mut self.big_endian)
    }
}

impl PlotView {
    pub(super) fn new(
        main: Entity<Main>,
        target: PlotTarget,
        field: PlotField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let y_min = cx.new(|cx| InputState::new(window, cx).placeholder("Auto"));
        let y_max = cx.new(|cx| InputState::new(window, cx).placeholder("Auto"));
        // Typing a bound drops a dragged value range so the typed one shows
        let typed = |p: &mut Self, _: Entity<InputState>, e: &InputEvent, cx: &mut Context<Self>| {
            if matches!(e, InputEvent::Change) {
                p.y_zoom = None;
            }
            cx.notify()
        };
        let _subs = vec![
            cx.observe(&main, |_, _, cx| cx.notify()),
            cx.subscribe(&y_min, typed),
            cx.subscribe(&y_max, typed),
        ];
        PlotView {
            main,
            target,
            start: field.start,
            len: field.len,
            kind: field.kind,
            big_endian: field.big_endian,
            frozen: None,
            y_min,
            y_max,
            zoom: None,
            y_zoom: None,
            auto_y: (0.0, 1.0),
            ranges: [0.0, 1.0, 0.0, 1.0],
            area: Rc::new(Cell::new(Bounds::default())),
            drag: None,
            points: Rc::default(),
            hover: None,
            menu_at: None,
            menu_gen: 0,
            pins: Vec::new(),
            anchor: None,
            measures: Vec::new(),
            bar_drag: None,
            _subs,
        }
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.frozen = match self.frozen {
            Some(_) => None,
            None => {
                let s = &self.main.read(cx).s;
                Some(match self.target {
                    PlotTarget::Sdo(id) => Frozen::Sdo(
                        s.sdo_jobs
                            .iter()
                            .find(|j| j.id == id)
                            .map(|j| j.samples.clone())
                            .unwrap_or_default(),
                    ),
                    t => Frozen::Pdo(pdo_history(s, t).cloned().unwrap_or_default()),
                })
            }
        };
        cx.notify();
    }

    /// Drop the drag zoom: all data in time, values from the Y fields (automatic where empty).
    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = None;
        self.y_zoom = None;
        cx.notify();
    }

    /// Fill the Y fields with a range that shows every point in the visible time range.
    fn auto_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (lo, hi) = self.auto_y;
        self.y_zoom = None;
        let decimals = (-((hi - lo) / 1000.0).log10().floor()).max(0.0) as usize;
        for (f, v) in [(&self.y_min, lo), (&self.y_max, hi)] {
            f.update(cx, |f, cx| f.set_value(format!("{v:.decimals$}"), window, cx));
        }
        cx.notify();
    }

    /// Mouse released: zoom into the selected rectangle (time only if it's a flat horizontal strip) and pause.
    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        let Some((a, b)) = self.drag.take() else { return };
        cx.notify();
        let area = self.area.get();
        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
        let (ax, ay, bx, by) = (
            f32::from(a.x - area.left()),
            f32::from(a.y - area.top()),
            f32::from(b.x - area.left()),
            f32::from(b.y - area.top()),
        );
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        if (ax - bx).abs() < 4.0 && (ay - by).abs() < 4.0 {
            self.fix_measure(b);
            return;
        }
        if (ax - bx).abs() < 4.0 {
            return;
        }
        if self.frozen.is_none() {
            self.toggle_pause(cx);
        }
        let [x0, x1, y0, y1] = self.ranges;
        let fx = |px: f32| x0 + (x1 - x0) * (px / w) as f64;
        let fy = |py: f32| y1 - (y1 - y0) * (py / h) as f64;
        self.zoom = Some((fx(ax.min(bx)), fx(ax.max(bx))));
        if (ay - by).abs() >= 4.0 {
            self.y_zoom = Some((fy(ay.max(by)), fy(ay.min(by))));
        }
    }

    /// How far the zoomed ranges can scroll: all the data (time, padded values), widened to take them in.
    fn extents(&self) -> ((f64, f64), (f64, f64)) {
        let [x0, x1, y0, y1] = plot_ranges(&self.points, None, (None, None));
        let widen =
            |(a, b): (f64, f64), zoom: Option<(f64, f64)>| zoom.map_or((a, b), |(lo, hi)| (a.min(lo), b.max(hi)));
        (widen((x0, x1), self.zoom), widen((y0, y1), self.y_scroll()))
    }

    /// The value range that scrolls: the drag zoom, or the Y fields' range when it cuts off visible points.
    /// Scrolling the latter turns it into a drag zoom, so Reset zoom goes back to the fields.
    pub(super) fn y_scroll(&self) -> Option<(f64, f64)> {
        let [x0, x1, y0, y1] = self.ranges;
        self.y_zoom.or_else(|| {
            let cut = |&(x, y): &(f64, f64)| (x0..=x1).contains(&x) && !(y0..=y1).contains(&y);
            self.points.iter().any(cut).then_some((y0, y1))
        })
    }

    fn set_range(&mut self, vertical: bool, range: (f64, f64)) {
        match vertical {
            true => self.y_zoom = Some(range),
            false => self.zoom = Some(range),
        }
    }

    /// Wheel or trackpad: move the zoomed time range and the scrollable value range (`y_scroll`),
    /// inside `extents`. With no value range to scroll a vertical wheel moves time.
    fn scroll(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        let y_range = self.y_scroll();
        if self.zoom.is_none() && y_range.is_none() {
            return;
        }
        let area = self.area.get();
        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        let (dx, dy) = match y_range {
            None if dx.abs() < dy.abs() => (dy, 0.0),
            _ => (dx, dy),
        };
        let (ext_x, ext_y) = self.extents();
        if let Some(zoom) = self.zoom {
            self.zoom = Some(pan(zoom, -(dx / w) as f64 * (zoom.1 - zoom.0), ext_x));
        }
        if let Some(y) = y_range {
            self.y_zoom = Some(pan(y, (dy / h) as f64 * (y.1 - y.0), ext_y));
        }
        cx.notify();
    }

    /// Mouse pressed on a scrollbar: start dragging its thumb; a press beside the thumb centers it there first.
    fn bar_down(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let [h_track, v_track] = tracks(self.area.get());
        let (ext_x, ext_y) = self.extents();
        for (vertical, track, range, extent) in [
            (false, h_track, self.zoom, ext_x),
            (true, v_track, self.y_scroll(), ext_y),
        ] {
            let Some(mut range) = range else { continue };
            if !track.dilate(px(4.)).contains(&pos) {
                continue;
            }
            let t = thumb(track, vertical, range, extent);
            let (from, start, len, on_thumb) = match vertical {
                true => (
                    pos.y,
                    track.top(),
                    track.size.height,
                    (t.top()..=t.bottom()).contains(&pos.y),
                ),
                false => (
                    pos.x,
                    track.left(),
                    track.size.width,
                    (t.left()..=t.right()).contains(&pos.x),
                ),
            };
            if !on_thumb {
                let frac = f32::from(from - start) / f32::from(len);
                let span = extent.1 - extent.0;
                let at = match vertical {
                    true => extent.1 - frac as f64 * span,
                    false => extent.0 + frac as f64 * span,
                };
                range = pan(range, at - (range.0 + range.1) / 2.0, extent);
                self.set_range(vertical, range);
            }
            self.bar_drag = Some(BarDrag {
                vertical,
                from,
                range,
                extent,
                len,
            });
            cx.notify();
            return true;
        }
        false
    }

    /// Mouse moved while dragging a scrollbar thumb: the range follows it.
    // shortcut: maps the move over the whole track, so a thumb at its 20 px minimum runs a bit ahead of the mouse;
    // subtract the thumb's extra length from `len` if that ever matters.
    fn bar_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(d) = &self.bar_drag else { return };
        let moved = f32::from(if d.vertical { pos.y } else { pos.x } - d.from) / f32::from(d.len);
        let span = d.extent.1 - d.extent.0;
        let by = moved as f64 * if d.vertical { -span } else { span };
        let (vertical, range) = (d.vertical, pan(d.range, by, d.extent));
        self.set_range(vertical, range);
        cx.notify();
    }

    /// The visible point closest in time to the mouse at `pos`.
    pub(super) fn at_cursor(&self, pos: Point<Pixels>) -> Option<(f64, f64)> {
        let area = self.area.get();
        let w = f32::from(area.size.width);
        let [x0, x1, ..] = self.ranges;
        if w <= 0.0 {
            return None;
        }
        let t = x0 + (x1 - x0) * (f32::from(pos.x - area.left()) / w) as f64;
        closest_in_time(&self.points, t).filter(|(x, _)| (x0..=x1).contains(x))
    }

    /// The first measure color not in use; None once all four are.
    fn free_color(&self) -> Option<usize> {
        (0..MEASURE_COLORS.len()).find(|&c| self.measures.iter().all(|m| m.color != c))
    }

    /// Click while measuring: the measure ends at the cursor's point and stays.
    fn fix_measure(&mut self, at: Point<Pixels>) {
        let (Some(a), Some((b, _)), Some(color)) = (self.anchor, self.at_cursor(at), self.free_color()) else {
            return;
        };
        if a != b {
            self.measures.push(Measure {
                a,
                b,
                color,
                shown: true,
            });
            self.measures.sort_by_key(|m| m.color);
            self.anchor = None;
        }
    }

    /// The point at time `t`, if there is one.
    fn point_at(&self, t: f64) -> Option<(f64, f64)> {
        closest_in_time(&self.points, t).filter(|p| p.0 == t)
    }

    fn toggle_pin(&mut self, t: f64) {
        match self.pins.iter().position(|&p| p == t) {
            Some(i) => drop(self.pins.remove(i)),
            None => self.pins.push(t),
        }
    }
}

/// `range` moved by `by`, kept inside `limits`; it doesn't move if it's as wide as them or wider.
pub(super) fn pan((lo, hi): (f64, f64), by: f64, (min, max): (f64, f64)) -> (f64, f64) {
    let by = if hi - lo < max - min {
        by.clamp(min - lo, max - hi)
    } else {
        0.0
    };
    (lo + by, hi + by)
}

/// The point whose time is closest to `t` (points in time order).
pub(super) fn closest_in_time(points: &[(f64, f64)], t: f64) -> Option<(f64, f64)> {
    let i = points.partition_point(|p| p.0 < t);
    [i.checked_sub(1), Some(i)]
        .into_iter()
        .flatten()
        .filter_map(|i| points.get(i))
        .min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs()))
        .copied()
}

/// Right-click menu for the cursor's point: pin it, measure from it. The cursor stays on the point until
/// the menu closes.
fn cursor_menu(
    weak: WeakEntity<PlotView>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, window, cx| {
        let Some(view) = weak.upgrade() else { return menu };
        let p = view.read(cx);
        let Some(t) = p.menu_at else { return menu };
        let (pinned, measuring, any_pins) = (p.pins.contains(&t), p.anchor.is_some(), !p.pins.is_empty());
        let (gen_at_open, full) = (p.menu_gen, p.free_color().is_none());
        let weak = weak.clone();
        cx.subscribe_self(move |_, _: &DismissEvent, cx| {
            let _ = weak.update(cx, |p, cx| {
                if p.menu_gen == gen_at_open {
                    p.menu_at = None;
                    cx.notify()
                }
            });
        })
        .detach();
        let item = |label: &'static str, f: fn(&mut PlotView, f64)| {
            PopupMenuItem::new(label).on_click(window.listener_for(&view, move |p, _, _, cx| {
                f(p, t);
                cx.notify()
            }))
        };
        let mut menu = menu
            .item(item(if pinned { "Unpin" } else { "Pin" }, PlotView::toggle_pin))
            .item(item("Measure from here", |p, t| p.anchor = Some(t)).disabled(full));
        if measuring {
            menu = menu.item(item("Stop measuring", |p, _| p.anchor = None));
        }
        if any_pins {
            menu = menu.separator().item(item("Clear pins", |p, _| p.pins.clear()));
        }
        menu
    }
}

impl Render for PlotView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let s = &self.main.read(cx).s;
        let mut info = String::new();
        let mut error = None;
        let points: Vec<(f64, f64)> = match self.target {
            PlotTarget::Sdo(id) => {
                let job = s.sdo_jobs.iter().find(|j| j.id == id);
                if let Some(j) = job {
                    info = j.result.clone();
                }
                match (&self.frozen, job) {
                    (Some(Frozen::Sdo(samples)), _) => samples.iter().copied().collect(),
                    (_, Some(j)) => j.samples.iter().copied().collect(),
                    _ => {
                        error = Some("This cyclic read was removed".to_string());
                        Vec::new()
                    }
                }
            }
            target => {
                let history = match &self.frozen {
                    Some(Frozen::Pdo(h)) => Some(h),
                    _ => pdo_history(s, target),
                };
                let decoded = match (history, target) {
                    (Some(h), _) => pdo_points(h, self.start, self.len, self.kind, self.big_endian),
                    (None, PlotTarget::PdoJob(_)) => Err("This cyclic PDO was removed".into()),
                    (None, _) => Ok(Default::default()),
                };
                match decoded {
                    Ok((points, text)) => {
                        info = text;
                        points
                    }
                    Err(e) => {
                        error = Some(e);
                        Vec::new()
                    }
                }
            }
        };
        let points = Rc::new(points);
        self.points = points.clone();
        let y_field = |f: &Entity<InputState>| f.read(cx).value().trim().parse::<f64>().ok().filter(|v| v.is_finite());
        let manual_y = match self.y_zoom {
            Some((lo, hi)) => (Some(lo), Some(hi)),
            None => (y_field(&self.y_min), y_field(&self.y_max)),
        };
        let auto = plot_ranges(&points, self.zoom, (None, None));
        self.auto_y = (auto[2], auto[3]);
        self.ranges = plot_ranges(&points, self.zoom, manual_y);
        // Cursors: the point at the mouse's time (or the right-clicked one while its menu is open), the pins,
        // the measure start and the measures. Each is dropped once its point is gone.
        let find = |t: f64| closest_in_time(&points, t).filter(|p| p.0 == t);
        self.pins.retain(|&t| find(t).is_some());
        self.anchor = self.anchor.filter(|&t| find(t).is_some());
        self.measures.retain(|m| find(m.a).is_some() && find(m.b).is_some());
        let cursors = Cursors {
            hover: match self.menu_at {
                Some(t) => find(t),
                None => self.hover.and_then(|at| self.at_cursor(at)),
            },
            pins: self.pins.iter().filter_map(|&t| find(t)).collect(),
            anchor: self.anchor.and_then(find).map(|a| (a, self.free_color().unwrap_or(0))),
            measures: self
                .measures
                .iter()
                .filter(|m| m.shown)
                .filter_map(|m| Some((m.color, find(m.a)?, find(m.b)?)))
                .collect(),
        };
        let (ext_x, ext_y) = self.extents();
        let bars = [self.zoom.map(|r| (r, ext_x)), self.y_scroll().map(|r| (r, ext_y))];
        let theme = cx.theme();
        let controls = match self.target {
            PlotTarget::Sdo(_) => None,
            PlotTarget::Pdo(_) | PlotTarget::PdoJob(_) => Some(field_pickers(
                (self.start, self.len, self.kind, self.big_endian),
                &view,
                cx,
            )),
        };
        let target = self.target;
        let zoomed = self.zoom.is_some() || self.y_zoom.is_some();
        let style = ChartStyle {
            line: theme.chart_1,
            grid: theme.border,
            label: theme.muted_foreground,
            text: theme.foreground,
            bg: theme.background,
        };
        let measures = (!self.measures.is_empty()).then(|| {
            let rows = self.measures.len();
            card(
                "Measures",
                div(),
                table("measures", MEASURE_COLS, rows, None, None, cx, measure_row),
                cx,
            )
            .w(px(280.))
            .h(px(36. + 28. + 26. * rows as f32 + 2.))
        });
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(
                h_flex()
                    .gap_3()
                    .items_end()
                    .children(controls)
                    .child(div().flex_1())
                    .child(labeled(
                        "Y min",
                        Input::new(&self.y_min).id("y-min").small().w(px(80.)),
                        cx,
                    ))
                    .child(labeled(
                        "Y max",
                        Input::new(&self.y_max).id("y-max").small().w(px(80.)),
                        cx,
                    ))
                    .child(
                        Button::new("auto-range")
                            .small()
                            .outline()
                            .label("Auto range")
                            .on_click(cx.listener(|p, _, window, cx| p.auto_range(window, cx))),
                    ),
            )
            .child(match error {
                Some(e) => div().text_color(theme.danger).child(e),
                None => div()
                    .text_color(theme.muted_foreground)
                    .font_family(theme.mono_font_family.clone())
                    .child(info),
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .items_start()
                    .child(
                        div()
                            .id("chart")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(chart(
                                points,
                                self.ranges,
                                self.drag,
                                cursors,
                                bars,
                                self.area.clone(),
                                view.downgrade(),
                                style,
                            ))
                            .context_menu(cursor_menu(view.downgrade())),
                    )
                    .children(measures),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("reset-zoom")
                            .small()
                            .outline()
                            .label("Reset zoom")
                            .disabled(!zoomed)
                            .on_click(cx.listener(|p, _, _, cx| p.reset_zoom(cx))),
                    )
                    .child(
                        Button::new("pause")
                            .small()
                            .outline()
                            .label(if self.frozen.is_some() { "Resume" } else { "Pause" })
                            .on_click(cx.listener(|p, _, _, cx| p.toggle_pause(cx))),
                    )
                    .child(
                        Button::new("clear")
                            .small()
                            .outline()
                            .label("Clear")
                            .on_click(cx.listener(move |p, _, _, cx| {
                                p.zoom = None;
                                p.y_zoom = None;
                                match &mut p.frozen {
                                    Some(Frozen::Sdo(v)) => v.clear(),
                                    Some(Frozen::Pdo(v)) => v.clear(),
                                    None => {}
                                }
                                p.main.update(cx, |m, cx| {
                                    match target {
                                        PlotTarget::Sdo(id) => m.s.clear_samples(id),
                                        PlotTarget::Pdo(cob) => m.s.clear_pdo_history(cob),
                                        PlotTarget::PdoJob(id) => m.s.clear_pdo_job_history(id),
                                    }
                                    cx.notify()
                                })
                            })),
                    ),
            )
    }
}

/// Axis ranges [x0, x1, y0, y1]: time from the zoom or the data, values from the manual
/// scale or the visible points (with a margin). A manual scale with min >= max is ignored.
pub(super) fn plot_ranges(
    points: &[(f64, f64)],
    zoom: Option<(f64, f64)>,
    manual_y: (Option<f64>, Option<f64>),
) -> [f64; 4] {
    let (mut x0, mut x1) = zoom.unwrap_or_else(|| {
        points
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), &(x, _)| (a.min(x), b.max(x)))
    });
    if x1 <= x0 {
        (x0, x1) = if points.is_empty() {
            (0.0, 1.0)
        } else {
            (x0 - 0.5, x0 + 0.5)
        };
    }
    let (mut y0, mut y1) = points
        .iter()
        .filter(|(x, _)| (x0..=x1).contains(x))
        .fold((f64::MAX, f64::MIN), |(a, b), &(_, y)| (a.min(y), b.max(y)));
    if y0 > y1 {
        (y0, y1) = (0.0, 1.0);
    }
    let pad = if y1 > y0 { (y1 - y0) * 0.05 } else { 1.0 };
    (y0, y1) = (y0 - pad, y1 + pad);
    let (lo, hi) = (manual_y.0.unwrap_or(y0), manual_y.1.unwrap_or(y1));
    if lo < hi {
        (y0, y1) = (lo, hi);
    }
    [x0, x1, y0, y1]
}

/// Tick values covering lo..=hi, about `n` of them, every 1, 2 or 5 × 10^k
/// (for `time` above 1 s: 1, 2, 5, 10, 15, 30 s, 1, 2, 5, 10, 15, 30 min, 1, 2, 3, 6, 12, 24 h). Returns the step too.
pub(super) fn ticks(lo: f64, hi: f64, n: usize, time: bool) -> (Vec<f64>, f64) {
    let raw = (hi - lo) / n.max(1) as f64;
    if !(raw > 0.0 && raw.is_finite()) {
        return (vec![lo], 1.0);
    }
    const TIME: [f64; 18] = [
        1., 2., 5., 10., 15., 30., 60., 120., 300., 600., 900., 1800., 3600., 7200., 10800., 21600., 43200., 86400.,
    ];
    let step = match TIME.iter().find(|&&s| s >= raw) {
        Some(&s) if time && raw > 0.5 => s,
        _ => {
            let mag = 10f64.powf(raw.log10().floor());
            [1.0, 2.0, 5.0, 10.0]
                .iter()
                .map(|m| m * mag)
                .find(|s| *s >= raw)
                .unwrap_or(10.0 * mag)
        }
    };
    let first = (lo / step).ceil() as i64;
    let last = (hi / step).floor() as i64;
    let values = (first..=last).map(|i| i as f64 * step).collect();
    (values, step)
}

const MEASURE_COLS: &[Col] = &[("", 34.), ("", 38.), ("Δt (s)", 0.), ("Δ", 72.), ("", 34.)];

/// A row of the measures table: shown, name in its color, time and value differences, remove.
fn measure_row(p: &mut PlotView, i: usize, _: &mut Window, cx: &mut Context<PlotView>) -> (Vec<AnyElement>, Tone) {
    let Some(m) = p.measures.get(i) else {
        return (Vec::new(), Tone::Normal);
    };
    let (dt, dv) = match (p.point_at(m.a), p.point_at(m.b)) {
        (Some(a), Some(b)) => delta_text(a, b),
        _ => Default::default(),
    };
    let cells = vec![
        Checkbox::new(("measure-shown", i))
            .checked(m.shown)
            .on_click(cx.listener(move |p, on: &bool, _, cx| {
                if let Some(m) = p.measures.get_mut(i) {
                    m.shown = *on;
                }
                cx.notify()
            }))
            .into_any_element(),
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(measure_color(m.color))
            .child(format!("M{}", m.color + 1))
            .into_any_element(),
        mono(dt, cx),
        mono(dv, cx),
        Button::new(("measure-remove", i))
            .xsmall()
            .ghost()
            .icon(IconName::Close)
            .tooltip("Remove")
            .on_click(cx.listener(move |p, _, _, cx| {
                if i < p.measures.len() {
                    p.measures.remove(i);
                }
                cx.notify()
            }))
            .into_any_element(),
    ];
    (cells, Tone::Normal)
}

struct ChartStyle {
    line: Hsla,
    grid: Hsla,
    label: Hsla,
    text: Hsla,
    bg: Hsla,
}

/// The cursors on the chart: the point at the mouse's time, the pinned ones, the measure start (with the
/// color the measure will get) and the shown measures (color, start, end).
struct Cursors {
    hover: Option<Pt>,
    pins: Vec<Pt>,
    anchor: Option<(Pt, usize)>,
    measures: Vec<(usize, Pt, Pt)>,
}

/// A point: (time, value).
type Pt = (f64, f64);

/// Scrollbars to draw, time then values: (range shown, scroll extent), when zoomed.
type Bars = [Option<((f64, f64), (f64, f64))>; 2];

/// Scrollbar tracks of a plot area: time under the time labels, values right of the area.
pub(super) fn tracks(area: Bounds<Pixels>) -> [Bounds<Pixels>; 2] {
    [
        Bounds::new(
            point(area.left(), area.bottom() + px(26.)),
            size(area.size.width, px(8.)),
        ),
        Bounds::new(
            point(area.right() + px(12.), area.top()),
            size(px(8.), area.size.height),
        ),
    ]
}

/// The thumb of a scrollbar `track` showing `range` out of `extent` (a vertical track has the top = max).
pub(super) fn thumb(track: Bounds<Pixels>, vertical: bool, (lo, hi): (f64, f64), (a, b): (f64, f64)) -> Bounds<Pixels> {
    let len = if vertical { track.size.height } else { track.size.width };
    let span = (b - a).max(f64::MIN_POSITIVE);
    let thumb_len = (len * ((hi - lo) / span) as f32).max(px(20.)).min(len);
    let from = if vertical { (b - hi) / span } else { (lo - a) / span };
    let start = (len * from as f32).min(len - thumb_len).max(px(0.));
    match vertical {
        true => Bounds::new(
            point(track.left(), track.top() + start),
            size(track.size.width, thumb_len),
        ),
        false => Bounds::new(
            point(track.left() + start, track.top()),
            size(thumb_len, track.size.height),
        ),
    }
}

/// Line chart of (timestamp, value) points over `ranges` ([x0, x1, y0, y1]), with value and time axes.
/// Dragging over it selects a rectangle to zoom into (`PlotView::finish_drag`); scrolling or the
/// scrollbars move a zoomed range. Each cursor is a crosshair through its point with its time and
/// value on the axes; while measuring, the mouse's cursor also shows its distance from the start.
#[allow(clippy::too_many_arguments)]
fn chart(
    points: Rc<Vec<(f64, f64)>>,
    [x0, x1, y0, y1]: [f64; 4],
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    cursors: Cursors,
    bars: Bars,
    area_out: Rc<Cell<Bounds<Pixels>>>,
    view: WeakEntity<PlotView>,
    ChartStyle {
        line,
        grid,
        label,
        text,
        bg,
    }: ChartStyle,
) -> AnyElement {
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
    div()
        .flex_1()
        .child(
            canvas(
                |b, window, _| window.insert_hitbox(b, HitboxBehavior::Normal),
                move |b, hitbox, window, cx| {
                    let font = window.text_style().font();
                    let shape_in = |text: String, color: Hsla, window: &mut Window| {
                        let run = TextRun {
                            len: text.len(),
                            font: font.clone(),
                            color,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        window.text_system().shape_line(text.into(), px(11.), &[run], None)
                    };
                    let shape = |text: String, window: &mut Window| shape_in(text, label, window);
                    let line_h = px(14.);
                    // Value labels decide the left margin
                    let rows = (f32::from(b.size.height) / 40.0).max(2.0) as usize;
                    let (y_ticks, y_step) = ticks(y0, y1, rows, false);
                    let y_labels: Vec<_> = y_ticks
                        .iter()
                        .map(|&v| (v, shape(fmt_g(if v.abs() < y_step * 1e-9 { 0.0 } else { v }), window)))
                        .collect();
                    let left = y_labels.iter().map(|(_, l)| l.width).fold(px(0.), |a, w| a.max(w)) + px(14.);
                    let bottom = if bars[0].is_some() { px(38.) } else { px(24.) };
                    let area = Bounds::from_corners(
                        point(b.left() + left, b.top() + px(10.)),
                        point(b.right() - px(32.), b.bottom() - bottom),
                    );
                    area_out.set(area);
                    let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
                    let map = |&(x, y): &(f64, f64)| {
                        point(
                            area.left() + px(((x - x0) / (x1 - x0)) as f32 * w),
                            area.top() + px(((y1 - y) / (y1 - y0)) as f32 * h),
                        )
                    };
                    for (v, l) in &y_labels {
                        let y = map(&(x0, *v)).y;
                        window.paint_quad(fill(
                            Bounds::new(point(area.left(), y), size(area.size.width, px(1.))),
                            grid.opacity(0.5),
                        ));
                        let origin = point(area.left() - px(8.) - l.width, y - line_h / 2.);
                        let _ = l.paint(origin, line_h, TextAlign::Left, None, window, cx);
                    }
                    let cols = (w / 110.0).max(2.0) as usize;
                    let (x_ticks, x_step) = ticks(x0, x1, cols, true);
                    for t in x_ticks {
                        let x = map(&(t, y0)).x;
                        window.paint_quad(fill(
                            Bounds::new(point(x, area.top()), size(px(1.), area.size.height)),
                            grid.opacity(0.5),
                        ));
                        let text = clock(t);
                        let text = match text.get(..8) {
                            Some(hms) if x_step >= 1.0 => hms.to_string(),
                            _ => text,
                        };
                        let l = shape(text, window);
                        let origin = point(x - l.width / 2., area.bottom() + px(5.));
                        let _ = l.paint(origin, line_h, TextAlign::Left, None, window, cx);
                    }
                    window.paint_quad(outline(area, grid, BorderStyle::Solid));
                    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                        if points.len() == 1 {
                            window.paint_quad(fill(Bounds::centered_at(map(&points[0]), size(px(5.), px(5.))), line));
                        } else {
                            let mut path = PathBuilder::stroke(px(1.5));
                            path.move_to(map(&points[0]));
                            for p in &points[1..] {
                                path.line_to(map(p));
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, line);
                            }
                        }
                        if let Some((a, b)) = drag {
                            let sel = Bounds::from_corners(
                                point(a.x.min(b.x), a.y.min(b.y)),
                                point(a.x.max(b.x), a.y.max(b.y)),
                            );
                            window.paint_quad(fill(sel, line.opacity(0.15)));
                            window.paint_quad(outline(sel, line.opacity(0.6), BorderStyle::Solid));
                        }
                    });
                    for (i, bar) in bars.iter().enumerate() {
                        let Some((range, extent)) = *bar else { continue };
                        let track = tracks(area)[i];
                        window.paint_quad(fill(track, grid.opacity(0.4)).corner_radii(px(4.)));
                        let t = thumb(track, i == 1, range, extent);
                        window.paint_quad(fill(t, label.opacity(0.7)).corner_radii(px(4.)));
                    }
                    // Text in a box with a colored border, kept inside the chart
                    let paint_tag =
                        |l: &ShapedLine, origin: Point<Pixels>, color: Hsla, window: &mut Window, cx: &mut App| {
                            let tag_size = size(l.width + px(10.), line_h + px(4.));
                            let origin = point(
                                origin.x.min(b.right() - tag_size.width).max(b.left()),
                                origin.y.min(b.bottom() - tag_size.height).max(b.top()),
                            );
                            let tag = Bounds::new(origin, tag_size);
                            window.paint_quad(fill(tag, bg).corner_radii(px(3.)));
                            window.paint_quad(outline(tag, color, BorderStyle::Solid).corner_radii(px(3.)));
                            let _ = l.paint(
                                origin + point(px(5.), px(2.)),
                                line_h,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        };
                    // A cursor: crosshair centered on the point, its value on the value axis, its time on the time axis
                    let cursor = |p: (f64, f64), color: Hsla, window: &mut Window, cx: &mut App| {
                        let at = map(&p);
                        window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                            let v_line = Bounds::new(point(at.x, area.top()), size(px(1.), area.size.height));
                            let h_line = Bounds::new(point(area.left(), at.y), size(area.size.width, px(1.)));
                            window.paint_quad(fill(v_line, color.opacity(0.6)));
                            window.paint_quad(fill(h_line, color.opacity(0.6)));
                            window.paint_quad(
                                fill(Bounds::centered_at(at, size(px(7.), px(7.))), color).corner_radii(px(3.5)),
                            );
                        });
                        let value = shape_in(fmt_g(p.1), text, window);
                        let y = at.y.max(area.top()).min(area.bottom());
                        let origin = point(area.left() - px(12.) - value.width, y - line_h / 2. - px(2.));
                        paint_tag(&value, origin, color, window, cx);
                        let time = shape_in(clock(p.0), text, window);
                        let origin = point(at.x - time.width / 2. - px(5.), area.bottom() + px(3.));
                        paint_tag(&time, origin, color, window, cx);
                    };
                    // A measure's time and value differences, beside its end point
                    let measure_tag = |slot: usize, a: (f64, f64), b: (f64, f64), window: &mut Window, cx: &mut App| {
                        let (dt, dv) = delta_text(a, b);
                        let l = shape_in(format!("M{}   Δt {dt} s   Δ {dv}", slot + 1), text, window);
                        let at = map(&b);
                        let tag_w = l.width + px(10.);
                        let mut origin = point(at.x + px(10.), at.y - px(28.));
                        if origin.x + tag_w > area.right() {
                            origin.x = at.x - px(10.) - tag_w;
                        }
                        if origin.y < area.top() {
                            origin.y = at.y + px(10.);
                        }
                        paint_tag(&l, origin, measure_color(slot), window, cx);
                    };
                    for &p in &cursors.pins {
                        cursor(p, label, window, cx);
                    }
                    for &(slot, a, b) in &cursors.measures {
                        cursor(a, measure_color(slot), window, cx);
                        cursor(b, measure_color(slot), window, cx);
                        measure_tag(slot, a, b, window, cx);
                    }
                    if let Some((a, slot)) = cursors.anchor {
                        cursor(a, measure_color(slot), window, cx);
                    }
                    if let Some(p) = cursors.hover {
                        cursor(p, text, window, cx);
                        // Measuring: the measure so far, ending at the cursor's point
                        if let Some((a, slot)) = cursors.anchor {
                            measure_tag(slot, a, p, window, cx);
                        }
                    }
                    // Mouse: drag to zoom, scrollbars, cursor, right-click point. Window-level listeners
                    // so drags keep tracking outside the chart.
                    let clamp = move |p: Point<Pixels>| {
                        point(
                            p.x.max(area.left()).min(area.right()),
                            p.y.max(area.top()).min(area.bottom()),
                        )
                    };
                    let (v, hovered) = (view.clone(), hitbox.clone());
                    window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble && hovered.is_hovered(window) && area.contains(&e.position) {
                            let d = e.delta.pixel_delta(px(20.));
                            let _ = v.update(cx, |p, cx| p.scroll(d, cx));
                        }
                    });
                    let (v, hovered) = (view.clone(), hitbox.clone());
                    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble || !hovered.is_hovered(window) {
                            return;
                        }
                        let inside = area.contains(&e.position);
                        let _ = v.update(cx, |p, cx| match e.button {
                            MouseButton::Left if p.bar_down(e.position, cx) => {}
                            MouseButton::Left if inside => {
                                p.drag = Some((e.position, e.position));
                                cx.notify()
                            }
                            // Runs before the context menu's own listener, which builds the menu a frame later
                            MouseButton::Right => {
                                p.menu_gen += 1;
                                p.menu_at = inside.then(|| p.at_cursor(e.position)).flatten().map(|p| p.0);
                                cx.notify()
                            }
                            _ => {}
                        });
                    });
                    let v = view.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let over = (hitbox.is_hovered(window) && area.contains(&e.position)).then_some(e.position);
                        let _ = v.update(cx, |p, cx| {
                            if let Some((_, end)) = &mut p.drag {
                                *end = clamp(e.position);
                                cx.notify()
                            }
                            p.bar_move(e.position, cx);
                            if p.hover != over {
                                p.hover = over;
                                cx.notify()
                            }
                        });
                    });
                    let v = view.clone();
                    window.on_mouse_event(move |_: &MouseExitEvent, _, _, cx| {
                        let _ = v.update(cx, |p, cx| {
                            p.hover = None;
                            cx.notify()
                        });
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                            let _ = view.update(cx, |p, cx| {
                                p.bar_drag = None;
                                p.finish_drag(cx)
                            });
                        }
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}
