//! Plot window: a cyclic SDO read or a byte range of a received PDO over time.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use canopen_transceiver::protocol::*;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::*;

use super::widgets::{labeled, picker};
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
    y_max: Entity<InputState>,
    /// Time range picked with a drag selection; None = all data
    zoom: Option<(f64, f64)>,
    /// Ranges drawn in the last frame ([x0, x1, y0, y1]) and where the plot area was, to map a drag to data
    pub(super) ranges: [f64; 4],
    pub(super) area: Rc<Cell<Bounds<Pixels>>>,
    /// Drag selection in progress: start and current mouse position
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    _subs: Vec<Subscription>,
}

enum Frozen {
    Sdo(VecDeque<(f64, f64)>),
    Pdo(VecDeque<(f64, Vec<u8>)>),
}

impl PlotView {
    pub(super) fn new(
        main: Entity<Main>,
        target: PlotTarget,
        pdo_len: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let y_min = cx.new(|cx| InputState::new(window, cx).placeholder("Y min"));
        let y_max = cx.new(|cx| InputState::new(window, cx).placeholder("Y max"));
        let _subs = vec![
            cx.observe(&main, |_, _, cx| cx.notify()),
            cx.subscribe(&y_min, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&y_max, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        PlotView {
            main,
            target,
            start: 0,
            len: pdo_len.clamp(1, 4),
            kind: FieldKind::Unsigned,
            big_endian: false,
            frozen: None,
            y_min,
            y_max,
            zoom: None,
            ranges: [0.0, 1.0, 0.0, 1.0],
            area: Rc::new(Cell::new(Bounds::default())),
            drag: None,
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
                    PlotTarget::Pdo(cob) => {
                        Frozen::Pdo(s.pdos.get(&cob).map(|p| p.history.clone()).unwrap_or_default())
                    }
                })
            }
        };
        cx.notify();
    }

    /// Back to automatic scaling on both axes.
    fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom = None;
        for f in [&self.y_min, &self.y_max] {
            f.update(cx, |f, cx| f.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Mouse released: zoom into the selected rectangle (time only if it's a flat horizontal strip).
    fn finish_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        if (ax - bx).abs() < 4.0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let [x0, x1, y0, y1] = self.ranges;
        let fx = |px: f32| x0 + (x1 - x0) * (px / w) as f64;
        let fy = |py: f32| y1 - (y1 - y0) * (py / h) as f64;
        self.zoom = Some((fx(ax.min(bx)), fx(ax.max(bx))));
        if (ay - by).abs() >= 4.0 {
            let (lo, hi) = (fy(ay.max(by)), fy(ay.min(by)));
            let decimals = (-((hi - lo) / 1000.0).log10().floor()).max(0.0) as usize;
            for (f, v) in [(&self.y_min, lo), (&self.y_max, hi)] {
                f.update(cx, |f, cx| f.set_value(format!("{v:.decimals$}"), window, cx));
            }
        }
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
            PlotTarget::Pdo(cob) => {
                let history = match &self.frozen {
                    Some(Frozen::Pdo(h)) => Some(h),
                    _ => s.pdos.get(&cob).map(|p| &p.history),
                };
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
        let y_field = |f: &Entity<InputState>| f.read(cx).value().trim().parse::<f64>().ok().filter(|v| v.is_finite());
        let manual_y = (y_field(&self.y_min), y_field(&self.y_max));
        self.ranges = plot_ranges(&points, self.zoom, manual_y);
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
        let zoomed = self.zoom.is_some() || manual_y != (None, None);
        let style = ChartStyle {
            line: theme.chart_1,
            grid: theme.border,
            label: theme.muted_foreground,
        };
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
            .child(chart(
                points,
                self.ranges,
                self.drag,
                self.area.clone(),
                view.downgrade(),
                style,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(Input::new(&self.y_min).id("y-min").small().w(px(96.)))
                    .child(Input::new(&self.y_max).id("y-max").small().w(px(96.)))
                    .child(div().flex_1())
                    .child(
                        Button::new("reset-zoom")
                            .small()
                            .outline()
                            .label("Reset zoom")
                            .disabled(!zoomed)
                            .on_click(cx.listener(|p, _, window, cx| p.reset_zoom(window, cx))),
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
                                match &mut p.frozen {
                                    Some(Frozen::Sdo(v)) => v.clear(),
                                    Some(Frozen::Pdo(v)) => v.clear(),
                                    None => {}
                                }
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

struct ChartStyle {
    line: Hsla,
    grid: Hsla,
    label: Hsla,
}

/// Line chart of (timestamp, value) points over `ranges` ([x0, x1, y0, y1]), with value and time axes.
/// Dragging over it selects a rectangle to zoom into (`PlotView::finish_drag`).
fn chart(
    points: Vec<(f64, f64)>,
    [x0, x1, y0, y1]: [f64; 4],
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    area_out: Rc<Cell<Bounds<Pixels>>>,
    view: WeakEntity<PlotView>,
    ChartStyle { line, grid, label }: ChartStyle,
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
                    let shape = |text: String, window: &mut Window| {
                        let run = TextRun {
                            len: text.len(),
                            font: font.clone(),
                            color: label,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        window.text_system().shape_line(text.into(), px(11.), &[run], None)
                    };
                    let line_h = px(14.);
                    // Value labels decide the left margin
                    let rows = (f32::from(b.size.height) / 40.0).max(2.0) as usize;
                    let (y_ticks, y_step) = ticks(y0, y1, rows, false);
                    let y_labels: Vec<_> = y_ticks
                        .iter()
                        .map(|&v| (v, shape(fmt_g(if v.abs() < y_step * 1e-9 { 0.0 } else { v }), window)))
                        .collect();
                    let left = y_labels.iter().map(|(_, l)| l.width).fold(px(0.), |a, w| a.max(w)) + px(14.);
                    let area = Bounds::from_corners(
                        point(b.left() + left, b.top() + px(10.)),
                        point(b.right() - px(32.), b.bottom() - px(24.)),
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
                    // Drag to select. Window-level listeners so the drag keeps tracking outside the chart.
                    let clamp = move |p: Point<Pixels>| {
                        point(
                            p.x.max(area.left()).min(area.right()),
                            p.y.max(area.top()).min(area.bottom()),
                        )
                    };
                    let v = view.clone();
                    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble
                            && e.button == MouseButton::Left
                            && hitbox.is_hovered(window)
                            && area.contains(&e.position)
                        {
                            let _ = v.update(cx, |p, cx| {
                                p.drag = Some((e.position, e.position));
                                cx.notify()
                            });
                        }
                    });
                    let v = view.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = v.update(cx, |p, cx| {
                                if let Some((_, end)) = &mut p.drag {
                                    *end = clamp(e.position);
                                    cx.notify()
                                }
                            });
                        }
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                            let _ = view.update(cx, |p, cx| p.finish_drag(window, cx));
                        }
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}
