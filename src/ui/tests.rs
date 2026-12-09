//! UI integration test: real clicks and typing in a headless window, checked against the session.
use std::time::{Duration, Instant};

use canopen_transceiver::session::{Op, Wave};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, TestAppContext, WindowBounds, WindowOptions, px, size,
};

use super::{F, Main, PlotTarget};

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

fn click(handle: AnyWindowHandle, cx: &mut TestAppContext, id: impl Into<ElementId>) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
}

fn dialog_open(handle: AnyWindowHandle, cx: &mut TestAppContext) -> bool {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.has_active_dialog(cx)
    })
    .unwrap()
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

    // An invalid index is rejected: nothing is sent or scheduled, the job dialog stays open
    type_into(handle, cx, F::SdoIndex, "zz");
    click(handle, cx, "read");
    click(handle, cx, "sdo-new");
    click(handle, cx, "sdo-job-add");
    assert!(dialog_open(handle, cx));
    cx.update(|cx| {
        let s = &main.read(cx).s;
        assert!(s.sdo_log.len() == 3 && !s.sdo_busy && s.sdo_jobs.is_empty());
    });

    // A cyclic read set up in the dialog, which edits the page's form
    type_into(handle, cx, F::JobSdoIndex, "0x1017");
    type_into(handle, cx, F::SdoPeriod, "20");
    cx.update(|cx| assert_eq!(main.read(cx).field(F::SdoIndex).read(cx).value(), "0x1017"));
    click(handle, cx, "sdo-job-add");
    assert!(!dialog_open(handle, cx));
    assert!(wait(cx, &main, |m| m.s.sdo_jobs.first().is_some_and(|j| j.count >= 3)));
    cx.update(|cx| {
        let j = &main.read(cx).s.sdo_jobs[0];
        assert_eq!((j.op, j.index, j.period_ms, j.active), (Op::Read, 0x1017, 20, true));
    });

    // Its switch doesn't open the dialog; clicking the row opens it filled in, Save replaces the job, and the
    // page's form comes back when the dialog closes
    let id = cx.update(|cx| main.read(cx).s.sdo_jobs[0].id);
    click(handle, cx, ("sdo-on", id));
    assert!(!dialog_open(handle, cx));
    click(handle, cx, ("sdo-on", id));
    type_into(handle, cx, F::SdoIndex, "0x1008");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("sdo-jobs").click(0usize, cx);
    })
    .unwrap();
    assert!(dialog_open(handle, cx));
    cx.update(|cx| assert_eq!(main.read(cx).field(F::JobSdoIndex).read(cx).value(), "0x1017"));
    type_into(handle, cx, F::SdoPeriod, "30");
    click(handle, cx, "sdo-job-save");
    assert!(!dialog_open(handle, cx));
    cx.executor().advance_clock(Duration::from_millis(5));
    cx.run_until_parked();
    cx.update(|cx| {
        let m = main.read(cx);
        let j = &m.s.sdo_jobs[0];
        assert_eq!(
            (m.s.sdo_jobs.len(), j.id, j.index, j.period_ms, j.active),
            (1, id, 0x1017, 30, true)
        );
        assert!(!m.s.is_editing_job());
        assert_eq!((m.s.sdo.index.as_str(), m.s.sdo.period_ms), ("0x1008", 1000));
        assert_eq!(m.field(F::SdoIndex).read(cx).value(), "0x1008");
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

    // A cyclic sequence built step by step in the dialog (Add step button, then Enter), then its plot
    click(handle, cx, "pdo-new");
    main.update(cx, |m, cx| {
        m.s.pdo.pattern.wave = Wave::Sequence;
        m.s.step.byte = 2;
        cx.notify()
    });
    type_into(handle, cx, F::PdoPeriod, "10");
    type_into(handle, cx, F::PatPeriod, "40");
    type_into(handle, cx, F::StepAt, "20");
    type_into(handle, cx, F::StepData, "0B");
    click(handle, cx, "step-add");
    main.update(cx, |m, cx| {
        m.s.step.byte = 0;
        cx.notify()
    });
    type_into(handle, cx, F::StepAt, "0");
    type_into(handle, cx, F::StepData, "AA");
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .unwrap();
    click(handle, cx, ("step-del", 0usize)); // the 0 ms step sorts first: remove it, add it again
    cx.update(|cx| assert_eq!(main.read(cx).s.pdo.pattern.sequence.len(), 1));
    click(handle, cx, "step-add");
    assert!(dialog_open(handle, cx));
    type_into(handle, cx, F::PdoPeriod, "10");
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .unwrap(); // Enter outside the step fields adds the job
    assert!(!dialog_open(handle, cx));
    assert!(wait(cx, &main, |m| m
        .s
        .pdo_jobs
        .first()
        .is_some_and(|j| j.history.len() >= 4)));
    let id = cx.update(|cx| {
        let j = &main.read(cx).s.pdo_jobs[0];
        let sent: Vec<_> = j.history.iter().take(4).map(|(_, d)| d.clone()).collect();
        assert_eq!(sent, [[0xAA, 2, 3], [0xAA, 2, 3], [0xAA, 2, 0x0B], [0xAA, 2, 0x0B]]);
        assert_eq!(j.pattern.period_ms, 40);
        j.id
    });
    click(handle, cx, ("pdo-job-plot", id));
    assert!(!dialog_open(handle, cx)); // a button in the row doesn't open the job
    cx.run_until_parked();
    cx.update(|cx| assert!(main.read(cx).plots.iter().any(|(t, _)| *t == PlotTarget::PdoJob(id))));

    // Disconnect stops everything
    click(handle, cx, "connect");
    cx.update(|cx| {
        let s = &main.read(cx).s;
        assert!(!s.is_connected() && s.sdo_jobs.iter().all(|j| !j.active));
    });
}

#[gpui_kit::test]
async fn cyclic_job_form_is_cleared_when_reopened(cx: &mut TestAppContext) {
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

    let channel = format!("ui-test-clear-{}", std::process::id());
    type_into(handle, cx, F::Channel, &channel);
    click(handle, cx, "connect");
    cx.update(|cx| {
        let s = &main.read(cx).s;
        assert!(s.is_connected() && s.emulator().is_some());
    });

    // SDO: add a job, then reopen "+" — the form must be cleared.
    click(handle, cx, "sdo-new");
    type_into(handle, cx, F::JobSdoIndex, "0x1017");
    type_into(handle, cx, F::SdoPeriod, "20");
    click(handle, cx, "sdo-job-add");
    assert!(!dialog_open(handle, cx));
    assert!(wait(cx, &main, |m| !m.s.sdo_jobs.is_empty()));

    click(handle, cx, "sdo-new");
    assert!(dialog_open(handle, cx));
    cx.update(|cx| {
        let m = main.read(cx);
        assert_eq!(m.job_op, Op::Read);
        assert_eq!(m.field(F::JobSdoIndex).read(cx).value(), "0x1008");
        assert_eq!(m.field(F::SdoPeriod).read(cx).value(), "1000");
        assert_eq!(m.field(F::JobSdoValue).read(cx).value(), "");
    });
    click(handle, cx, "job-cancel");

    // PDO: add a job, then reopen "+" — form (data, pattern, sequence) cleared.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("pages").click(1usize, cx);
    })
    .unwrap();

    click(handle, cx, "pdo-new");
    type_into(handle, cx, F::JobPdoData, "AA BB");
    click(handle, cx, "pdo-job-add");
    assert!(!dialog_open(handle, cx));
    assert!(wait(cx, &main, |m| !m.s.pdo_jobs.is_empty()));

    click(handle, cx, "pdo-new");
    assert!(dialog_open(handle, cx));
    cx.update(|cx| {
        let m = main.read(cx);
        assert_eq!(m.field(F::JobPdoData).read(cx).value(), "00 00 00 00 00 00 00 00");
        assert_eq!(m.s.pdo.pattern.wave, Wave::Fixed);
        assert!(m.s.pdo.pattern.sequence.is_empty());
    });
    click(handle, cx, "job-cancel");
}

#[test]
fn axis_ticks_and_ranges() {
    use super::plot::{closest_in_time, delta_text, pan, plot_ranges, thumb, ticks};
    assert_eq!(ticks(0.0, 10.0, 5, false), (vec![0.0, 2.0, 4.0, 6.0, 8.0, 10.0], 2.0));
    assert_eq!(ticks(100.3, 160.0, 4, true), (vec![105.0, 120.0, 135.0, 150.0], 15.0));
    assert_eq!(ticks(0.0, 0.9, 3, true).1, 0.5); // sub-second: decimal steps
    assert_eq!(ticks(5.0, 5.0, 3, false).0, vec![5.0]);
    let pts = [(10.0, 0.0), (20.0, 100.0), (30.0, 50.0)];
    assert_eq!(plot_ranges(&pts, None, (None, None)), [10.0, 30.0, -5.0, 105.0]);
    // Zoom limits the auto scale to the visible points
    assert_eq!(
        plot_ranges(&pts, Some((25.0, 35.0)), (None, None)),
        [25.0, 35.0, 49.0, 51.0]
    );
    assert_eq!(plot_ranges(&pts, None, (Some(-1.0), None)), [10.0, 30.0, -1.0, 105.0]);
    assert_eq!(plot_ranges(&pts, None, (Some(200.0), None))[2..], [-5.0, 105.0]); // min >= max: ignored
    assert_eq!(plot_ranges(&[(7.0, 3.0)], None, (None, None)), [6.5, 7.5, 2.0, 4.0]);
    // Scrolling a zoom stays inside the data; a zoom as wide as the data doesn't move
    assert_eq!(pan((12.0, 14.0), 1.0, (10.0, 30.0)), (13.0, 15.0));
    assert_eq!(pan((12.0, 14.0), -5.0, (10.0, 30.0)), (10.0, 12.0));
    assert_eq!(pan((12.0, 14.0), 50.0, (10.0, 30.0)), (28.0, 30.0));
    assert_eq!(pan((5.0, 35.0), 1.0, (10.0, 30.0)), (5.0, 35.0));
    // Cursor: the point closest in time
    assert_eq!(closest_in_time(&pts, 24.0), Some((20.0, 100.0)));
    assert_eq!(closest_in_time(&pts, 26.0), Some((30.0, 50.0)));
    assert_eq!(closest_in_time(&pts, -5.0), Some((10.0, 0.0)));
    assert_eq!(closest_in_time(&pts, 99.0), Some((30.0, 50.0)));
    assert_eq!(closest_in_time(&[], 1.0), None);
    assert_eq!(delta_text((1.0, 10.0), (1.7, 5.0)), ("+0.700".into(), "-5".into()));
    assert_eq!(delta_text((2.0, 0.0), (1.5, 104.0)), ("-0.500".into(), "+104".into()));
    // Scrollbar thumb: a quarter of the track where the range is (a vertical track has the top = max)
    let at = |x: f32, y: f32, w: f32, h: f32| Bounds::new(gpui_kit::point(px(x), px(y)), size(px(w), px(h)));
    assert_eq!(
        thumb(at(0., 0., 200., 8.), false, (15.0, 20.0), (10.0, 30.0)),
        at(50., 0., 50., 8.)
    );
    assert_eq!(
        thumb(at(0., 0., 8., 200.), true, (15.0, 20.0), (10.0, 30.0)),
        at(0., 100., 8., 50.)
    );
    assert_eq!(
        thumb(at(0., 0., 200., 8.), false, (29.9, 30.0), (10.0, 30.0))
            .size
            .width,
        px(20.)
    ); // minimum
}

#[gpui_kit::test]
async fn plot_pause_scale_and_zoom(cx: &mut TestAppContext) {
    use canopen_transceiver::session::RxPdo;

    use super::PlotView;
    use super::plot::PlotField;
    cx.update(gpui_kit::init);
    cx.update(super::init);
    let options = || WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            size(px(760.), px(460.)),
        ))),
        ..Default::default()
    };
    let (_, main) = cx
        .update(|cx| gpui_kit::open_window(options(), cx, |window, cx| cx.new(|cx| Main::new(window, cx))))
        .await
        .unwrap();
    let history = (0..=10).map(|i| (1000.0 + i as f64, vec![i * 10, 0, 0, 0])).collect();
    cx.update(|cx| {
        main.update(cx, |m, _| {
            let pdo = RxPdo {
                data: vec![0; 4],
                count: 11,
                period_ms: None,
                last: 1010.0,
                history,
            };
            m.s.pdos.insert(0x181, pdo);
        })
    });
    let m = main.clone();
    let (handle, plot) = cx
        .update(|cx| {
            gpui_kit::open_window(options(), cx, move |window, cx| {
                cx.new(|cx| {
                    PlotView::new(
                        m,
                        PlotTarget::Pdo(0x181),
                        PlotField {
                            len: 4,
                            ..Default::default()
                        },
                        window,
                        cx,
                    )
                })
            })
        })
        .await
        .unwrap();
    let ranges = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update(|cx| plot.read(cx).ranges)
    };
    let push = |cx: &mut TestAppContext, ts: f64, v: u8| {
        cx.update(|cx| {
            main.update(cx, |m, _| {
                m.s.pdos
                    .get_mut(&0x181)
                    .unwrap()
                    .history
                    .push_back((ts, vec![v, 0, 0, 0]))
            })
        })
    };
    assert_eq!(ranges(cx), [1000.0, 1010.0, -5.0, 105.0]);

    // Paused: new frames don't show until Resume
    click(handle, cx, "pause");
    push(cx, 1011.0, 200);
    assert_eq!(ranges(cx)[1], 1010.0);
    click(handle, cx, "pause");
    assert_eq!(ranges(cx), [1000.0, 1011.0, -10.0, 210.0]);

    // Manual vertical scale
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("y-min", cx);
        window.input("-20", cx);
    })
    .unwrap();
    assert_eq!(ranges(cx)[2..], [-20.0, 210.0]);

    // Drag a rectangle over the middle half: zoom into it on both axes
    let area = cx.update(|cx| plot.read(cx).area.get());
    let at = |fx: f32, fy: f32| gpui_kit::point(area.left() + area.size.width * fx, area.top() + area.size.height * fy);
    cx.update_window(handle, |_, window, cx| window.drag(at(0.25, 0.25), at(0.75, 0.75), cx))
        .unwrap();
    let [x0, x1, y0, y1] = ranges(cx);
    let near = |a: f64, b: f64| (a - b).abs() < 0.05;
    assert!(near(x0, 1002.75) && near(x1, 1008.25), "{x0} {x1}");
    assert!(near(y0, 37.5) && near(y1, 152.5), "{y0} {y1}");
    let fields = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let p = plot.read(cx);
            (
                p.y_min.read(cx).value().to_string(),
                p.y_max.read(cx).value().to_string(),
            )
        })
    };
    assert_eq!(fields(cx), ("-20".into(), "".into())); // drag leaves the Y fields alone

    // Scrolling moves the zoomed ranges: right in time, up in value, then stops at the end of the data
    use gpui_kit::InputEvent as _;
    let scroll = |cx: &mut TestAppContext, dx: f32, dy: f32| {
        cx.update_window(handle, |_, window, cx| {
            // A wheel turns with the mouse over the chart
            let moved = gpui_kit::MouseMoveEvent {
                position: at(0.5, 0.5),
                ..Default::default()
            };
            window.dispatch_event(moved.to_platform_input(), cx);
            window.dispatch_event(
                gpui_kit::ScrollEvent {
                    position: at(0.5, 0.5),
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(dy))),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
    };
    let area = cx.update(|cx| plot.read(cx).area.get()); // the time scrollbar took some height
    let w = f32::from(area.size.width);
    let h = f32::from(area.size.height);
    scroll(cx, -0.1 * w, 0.0);
    let [sx0, sx1, sy0, sy1] = ranges(cx);
    assert!(near(sx0, x0 + 0.55) && near(sx1, x1 + 0.55), "{sx0} {sx1}");
    assert!(near(sy0, y0) && near(sy1, y1), "{sy0} {sy1}");
    scroll(cx, 0.0, 0.1 * h);
    let [_, _, sy0, sy1] = ranges(cx);
    assert!(near(sy0, y0 + 11.5) && near(sy1, y1 + 11.5), "{sy0} {sy1}");
    scroll(cx, -10.0 * w, 0.0);
    let [sx0, sx1, ..] = ranges(cx);
    assert!(near(sx0, 1005.5) && sx1 == 1011.0, "{sx0} {sx1}");

    // Scrollbars: drag the time thumb left a tenth of its track (all data: 11 s), then the value thumb
    // down a tenth (all data with margins: -10..210)
    use super::plot::{thumb, tracks};
    let [h_track, v_track] = tracks(area);
    let drag = |cx: &mut TestAppContext, from: gpui_kit::Point<gpui_kit::Pixels>, to| {
        cx.update_window(handle, |_, window, cx| window.drag(from, to, cx))
            .unwrap()
    };
    let c = thumb(h_track, false, (sx0, sx1), (1000.0, 1011.0)).center();
    drag(cx, c, gpui_kit::point(c.x - h_track.size.width * 0.1, c.y));
    let [bx0, bx1, by0, by1] = ranges(cx);
    assert!(near(bx0, sx0 - 1.1) && near(bx1, sx1 - 1.1), "{bx0} {bx1}");
    let c = thumb(v_track, true, (by0, by1), (-10.0, 210.0)).center();
    drag(cx, c, gpui_kit::point(c.x, c.y + v_track.size.height * 0.1));
    let [_, _, vy0, vy1] = ranges(cx);
    assert!(near(vy0, by0 - 22.0) && near(vy1, by1 - 22.0), "{vy0} {vy1}");

    // Zooming paused the plot: a new frame doesn't show after Reset zoom
    push(cx, 1012.0, 0);

    // Reset zoom: all data in time, values back to the Y fields (automatic where empty)
    click(handle, cx, "reset-zoom");
    assert_eq!(ranges(cx), [1000.0, 1011.0, -20.0, 210.0]);
    assert_eq!(fields(cx), ("-20".into(), "".into()));

    // Auto range: fills both fields with the automatic range
    click(handle, cx, "auto-range");
    assert_eq!(fields(cx), ("-10.0".into(), "210.0".into()));
    assert_eq!(ranges(cx), [1000.0, 1011.0, -10.0, 210.0]);

    // Right-click: menu for the point at the mouse's time, wherever the mouse is vertically.
    // Pin it, then measure from another one.
    let area = cx.update(|cx| plot.read(cx).area.get());
    let at = |fx: f32, fy: f32| gpui_kit::point(area.left() + area.size.width * fx, area.top() + area.size.height * fy);
    let right_click = |cx: &mut TestAppContext, position| {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent};
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let moved = MouseMoveEvent {
                position,
                ..Default::default()
            };
            window.dispatch_event(moved.to_platform_input(), cx);
            let (button, click_count) = (MouseButton::Right, 1);
            let down = MouseDownEvent {
                button,
                position,
                click_count,
                ..Default::default()
            };
            window.dispatch_event(down.to_platform_input(), cx);
            let up = MouseUpEvent {
                button,
                position,
                click_count,
                ..Default::default()
            };
            window.dispatch_event(up.to_platform_input(), cx);
        })
        .unwrap();
    };
    let menu_item = |cx: &mut TestAppContext, ix: usize| {
        cx.update_window(handle, |_, window, cx| window.within("popup-menu").click(ix, cx))
            .unwrap()
    };
    let state = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let p = plot.read(cx);
            (p.menu_at, p.pins.clone(), p.anchor)
        })
    };
    let mouse_to = |cx: &mut TestAppContext, position| {
        cx.update_window(handle, |_, window, cx| {
            let moved = gpui_kit::MouseMoveEvent {
                position,
                ..Default::default()
            };
            window.dispatch_event(moved.to_platform_input(), cx);
        })
        .unwrap();
    };
    let left_click = |cx: &mut TestAppContext, position| {
        cx.update_window(handle, |_, window, cx| window.drag(position, position, cx))
            .unwrap();
    };
    right_click(cx, at(5.2 / 11.0, 0.05)); // time 1005.2, far above the line
    assert_eq!(state(cx), (Some(1005.0), Vec::new(), None));
    mouse_to(cx, at(0.9, 0.5)); // the cursor stays on the right-clicked point while the menu is open
    assert_eq!(state(cx).0, Some(1005.0));
    menu_item(cx, 0); // Pin; closing the menu releases the cursor
    assert_eq!(state(cx), (None, vec![1005.0], None));
    right_click(cx, at(5.0 / 11.0, 0.5));
    cx.update_window(handle, |_, window, cx| window.press("escape", cx))
        .unwrap();
    assert_eq!(state(cx).0, None);

    // Measures: start from a point, a left click fixes the end; colors in order, freed by Remove
    use super::plot::Measure;
    let measures = |cx: &mut TestAppContext| cx.update(|cx| plot.read(cx).measures.clone());
    let m = |a: f64, b: f64, color: usize, shown: bool| Measure { a, b, color, shown };
    right_click(cx, at(7.9 / 11.0, 0.5));
    menu_item(cx, 1); // Measure from here
    assert_eq!(state(cx), (None, vec![1005.0], Some(1008.0)));
    left_click(cx, at(10.1 / 11.0, 0.3));
    assert_eq!(state(cx).2, None);
    assert_eq!(measures(cx), vec![m(1008.0, 1010.0, 0, true)]);
    click(handle, cx, ("measure-shown", 0usize)); // hide it in the table
    assert_eq!(measures(cx), vec![m(1008.0, 1010.0, 0, false)]);
    let area = cx.update(|cx| plot.read(cx).area.get()); // the measures table took some width
    let at = |fx: f32, fy: f32| gpui_kit::point(area.left() + area.size.width * fx, area.top() + area.size.height * fy);
    right_click(cx, at(2.0 / 11.0, 0.5));
    menu_item(cx, 1);
    left_click(cx, at(4.0 / 11.0, 0.5));
    assert_eq!(
        measures(cx),
        vec![m(1008.0, 1010.0, 0, false), m(1002.0, 1004.0, 1, true)]
    );
    click(handle, cx, ("measure-remove", 0usize));
    right_click(cx, at(1.0 / 11.0, 0.5));
    menu_item(cx, 1);
    left_click(cx, at(3.0 / 11.0, 0.5));
    assert_eq!(
        measures(cx),
        vec![m(1001.0, 1003.0, 0, true), m(1002.0, 1004.0, 1, true)]
    ); // yellow again, first in the table

    right_click(cx, at(5.0 / 11.0, 0.5));
    menu_item(cx, 0); // Unpin
    assert!(state(cx).1.is_empty());
    assert_eq!(ranges(cx), [1000.0, 1011.0, -10.0, 210.0]); // right-clicks don't zoom

    // Y fields that cut off points: the value range scrolls (no time zoom needed); Auto range ends it
    let y_scroll = |cx: &mut TestAppContext| cx.update(|cx| plot.read(cx).y_scroll());
    assert_eq!(y_scroll(cx), None);
    cx.update_window(handle, |_, window, cx| {
        window.click("y-max", cx);
        window.press("secondary-a", cx);
        window.input("100", cx);
    })
    .unwrap();
    assert_eq!(ranges(cx), [1000.0, 1011.0, -10.0, 100.0]);
    assert_eq!(y_scroll(cx), Some((-10.0, 100.0)));
    let h = f32::from(cx.update(|cx| plot.read(cx).area.get()).size.height);
    scroll(cx, 0.0, 0.1 * h);
    let [_, _, sy0, sy1] = ranges(cx);
    assert!(near(sy0, 1.0) && near(sy1, 111.0), "{sy0} {sy1}");
    click(handle, cx, "auto-range");
    assert_eq!(ranges(cx), [1000.0, 1011.0, -10.0, 210.0]);
    assert_eq!(y_scroll(cx), None);
}

#[gpui_kit::test]
async fn plot_reopens_after_close(cx: &mut TestAppContext) {
    use canopen_transceiver::session::RxPdo;

    cx.update(gpui_kit::init);
    cx.update(super::init);
    let (_, main) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Main::new(window, cx))
            })
        })
        .await
        .unwrap();
    let open = |cx: &mut TestAppContext| {
        main.update(cx, |m, cx| m.open_plot(PlotTarget::Pdo(0x181), cx));
        cx.run_until_parked();
        cx.update(|cx| main.read(cx).plots.iter().map(|(_, h)| *h).collect::<Vec<_>>())
    };
    cx.update(|cx| {
        main.update(cx, |m, _| {
            let pdo = RxPdo {
                data: vec![0; 4],
                count: 0,
                period_ms: None,
                last: 0.0,
                history: Default::default(),
            };
            m.s.pdos.insert(0x181, pdo);
        })
    });
    let first = open(cx);
    assert_eq!(first.len(), 1);
    assert_eq!(open(cx), first); // already open: just brought to front
    // Draw the plot (it reads Main), then close it: the main window's 1 ms timer must keep polling
    cx.update_window(first[0], |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.update_window(first[0], |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    main.update(cx, |m, _| m.s.messages.push("after close".into()));
    cx.executor().advance_clock(Duration::from_millis(10));
    cx.run_until_parked();
    cx.update(|cx| assert!(main.read(cx).s.messages.is_empty(), "tick stopped"));
    let second = open(cx);
    assert_eq!(second.len(), 1);
    assert_ne!(second, first);
    assert!(cx.update_window(second[0], |_, _, _| ()).is_ok());
}

#[gpui_kit::test]
async fn trace_follow_stops_on_scroll_up(cx: &mut TestAppContext) {
    use canopen_transceiver::bus::Frame;
    use gpui_kit::component::scroll::ScrollbarHandle;
    use gpui_kit::{ScrollDelta, point};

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
        .unwrap();
    let push = |cx: &mut TestAppContext, n: usize| {
        main.update(cx, |m, cx| {
            m.s.trace.extend((0..n).map(|i| Frame {
                ts: i as f64,
                cob_id: 0x181,
                data: vec![1],
                rx: true,
                rtr: false,
            }));
            cx.notify()
        })
    };
    let scroll = |cx: &mut TestAppContext, dy: f32| {
        // wheel over the first fully visible row (26 px each)
        let top = cx.update(|cx| -ScrollbarHandle::offset(&main.read(cx).trace_scroll).y);
        let row = (top / px(26.)).ceil() as usize;
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let delta = ScrollDelta::Pixels(point(px(0.), px(dy)));
            window.within("trace").scroll(row, delta, cx);
            window.render_frame(cx);
        })
        .unwrap()
    };
    let render = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap()
    };
    let follow = |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).autoscroll);
    let at_end = |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).trace_scroll.is_scrolled_to_end());

    push(cx, 200);
    render(cx);
    render(cx);
    assert_eq!(at_end(cx), Some(true));

    scroll(cx, 300.); // up
    assert!(!follow(cx));
    push(cx, 50); // new frames don't pull the view down
    render(cx);
    assert_eq!(at_end(cx), Some(false));
    assert!(!follow(cx));

    scroll(cx, -100_000.); // back to the last row
    assert!(follow(cx));
    push(cx, 50);
    render(cx);
    render(cx);
    assert_eq!(at_end(cx), Some(true));

    // Turned off by hand: reaching the end doesn't turn it on
    click(handle, cx, "autoscroll");
    assert!(!follow(cx));
    scroll(cx, 300.);
    scroll(cx, -100_000.);
    assert!(!follow(cx));
    // On by hand while scrolled up: jumps to the end and stays on
    scroll(cx, 300.);
    click(handle, cx, "autoscroll");
    render(cx);
    render(cx);
    assert!(follow(cx));
    assert_eq!(at_end(cx), Some(true));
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
            super::prefs::set_theme(name.clone(), cx);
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
        super::prefs::set_theme(String::new(), cx);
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

    // Reattaching by drop is off until switched on
    let prefs = cx.update(|cx| cx.windows()[0]);
    let drag_reattach = |cx: &mut TestAppContext| cx.update(|cx| cx.global::<super::prefs::Prefs>().drag_reattach);
    assert!(!drag_reattach(cx));
    click(prefs, cx, "drag-reattach");
    assert!(drag_reattach(cx));
}

#[gpui_kit::test]
async fn trace_filter_and_log_windows(cx: &mut TestAppContext) {
    use canopen_transceiver::bus::Frame;

    use super::filter_window::{FilterTarget, FilterView};
    cx.update(gpui_kit::init);
    cx.update(super::init);
    let bounds = Bounds::new(Default::default(), size(px(1280.), px(900.)));
    let options = || WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };
    let (handle, main) = cx
        .update(|cx| gpui_kit::open_window(options(), cx, |window, cx| cx.new(|cx| Main::new(window, cx))))
        .await
        .unwrap();
    main.update(cx, |m, _| {
        for (cob_id, rx) in [(0x181, true), (0x701, true), (0x080, false), (0x182, true)] {
            m.s.trace.push_back(Frame {
                ts: 0.0,
                cob_id,
                data: vec![1],
                rx,
                rtr: false,
            });
            m.s.seen_ids.insert(cob_id);
        }
    });
    let shown = |cx: &mut TestAppContext| -> Vec<u16> {
        cx.update(|cx| {
            let s = &main.read(cx).s;
            s.trace_rows().unwrap().into_iter().map(|i| s.trace[i].cob_id).collect()
        })
    };
    let window_of = |cx: &mut TestAppContext, target| {
        cx.run_until_parked();
        cx.update(|cx| {
            main.read(cx)
                .filters
                .iter()
                .find(|(t, _)| *t == target)
                .map(|(_, h)| *h)
        })
    };

    // The trace's Filter button opens the window; each box applies at once
    click(handle, cx, "trace-filter");
    let win = window_of(cx, FilterTarget::Trace).expect("filter window");
    click(win, cx, ("id", 0x181usize));
    assert_eq!(shown(cx), [0x701, 0x080, 0x182]);
    click(win, cx, ("node", 1usize)); // node 1 mixed: checks both
    assert_eq!(shown(cx), [0x181, 0x701, 0x080, 0x182]);
    click(win, cx, "all-ids"); // all checked: none
    assert!(shown(cx).is_empty());
    click(win, cx, ("id", 0x182usize));
    click(win, cx, ("node", 0usize)); // the "No node" group: SYNC
    assert_eq!(shown(cx), [0x080, 0x182]);
    click(win, cx, "tx");
    assert_eq!(shown(cx), [0x182]);
    // A folded group hides its IDs; its checkbox still works
    click(win, cx, ("fold", 1usize));
    let rows = |cx: &mut TestAppContext| {
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            window.find_all(("id", 0x181usize)).len()
        })
        .unwrap()
    };
    assert_eq!(rows(cx), 0);
    click(win, cx, ("node", 1usize));
    assert_eq!(shown(cx), [0x181, 0x701, 0x182]);
    click(win, cx, ("node", 1usize));
    click(win, cx, ("fold", 1usize));
    assert_eq!(rows(cx), 1);
    assert_eq!(shown(cx), [0x182]);
    click(win, cx, "filter-reset");
    assert_eq!(shown(cx).len(), 4);
    click(win, cx, "rx");
    // The trace's reset button shows all frames again
    click(handle, cx, "trace-filter-reset");
    assert_eq!(shown(cx).len(), 4);
    click(win, cx, "filter-done");
    assert!(cx.update_window(win, |_, _, _| ()).is_err());

    // The menu action opens the log window; Start writes the frames that pass and closes it
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(super::StartLogging), cx)
    })
    .unwrap();
    let win = window_of(cx, FilterTarget::Log).expect("log window");
    cx.update_window(win, |_, window, _| window.remove_window()).unwrap();
    let m = main.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(options(), cx, move |window, cx| {
                cx.new(|cx| FilterView::new(m, FilterTarget::Log, window, cx))
            })
        })
        .await
        .unwrap();
    let path = std::env::temp_dir().join(format!("ui-log-{}.log", std::process::id()));
    view.update(cx, |v, _| v.path = path.clone());
    click(win, cx, "tx"); // received frames only
    click(win, cx, "log-start");
    assert!(cx.update_window(win, |_, _, _| ()).is_err());
    cx.update(|cx| {
        let log = main.read(cx).s.trace_log.as_ref().expect("logging");
        assert_eq!(log.path, path);
    });
    // The status bar says so, and stops it
    click(handle, cx, "log-stop");
    cx.update(|cx| assert!(main.read(cx).s.trace_log.is_none()));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.lines().next().unwrap().ends_with(", filter: Rx"), "{text}");
    let _ = std::fs::remove_file(path);
}

#[gpui_kit::test]
async fn cards_detach_and_come_back(cx: &mut TestAppContext) {
    use super::Section;
    use gpui_kit::point;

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
        .unwrap();
    let windows = |cx: &mut TestAppContext| cx.update(|cx| cx.windows().len());
    let detached = |cx: &mut TestAppContext, s| cx.update(|cx| main.read(cx).is_detached(s));
    let has = |cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str| {
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .unwrap()
    };
    // Drags the title of the card holding `button` (the title is at the card's left) to `to`
    let drag_title = |cx: &mut TestAppContext, button: &'static str, to| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let y = window.find(button).bounds().center().y;
            window.drag(point(px(30.), y), to, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    // Let go inside the window: nothing happens
    drag_title(cx, "trace-clear", point(px(600.), px(300.)));
    assert!(!detached(cx, Section::Trace) && windows(cx) == 1);

    // Out of the window: the trace gets its own window and leaves the main one; its buttons work there
    drag_title(cx, "trace-clear", point(px(1400.), px(300.)));
    assert!(detached(cx, Section::Trace) && windows(cx) == 2);
    let win = cx.update(|cx| main.read(cx).detached[0].1.unwrap());
    assert!(!has(cx, handle, "trace-clear") && has(cx, win, "trace-clear"));
    main.update(cx, |m, _| m.s.trace_paused = true);
    click(win, cx, "pause");
    cx.update(|cx| assert!(!main.read(cx).s.trace_paused));

    // Its window dropped over the main window: stays out by default, back in place once enabled in the preferences
    main.update(cx, |m, cx| {
        m.dropped_window(Section::Trace, point(px(600.), px(10.)), cx)
    });
    cx.run_until_parked();
    assert!(detached(cx, Section::Trace) && windows(cx) == 2);
    cx.update(|cx| cx.global_mut::<super::prefs::Prefs>().drag_reattach = true);
    main.update(cx, |m, cx| {
        m.dropped_window(Section::Trace, point(px(1400.), px(300.)), cx)
    });
    cx.run_until_parked();
    assert!(detached(cx, Section::Trace) && windows(cx) == 2);
    main.update(cx, |m, cx| {
        m.dropped_window(Section::Trace, point(px(600.), px(10.)), cx)
    });
    cx.run_until_parked();
    assert!(!detached(cx, Section::Trace) && windows(cx) == 1);
    assert!(has(cx, handle, "trace-clear"));

    // Closing a card's window also puts it back. "+" in a dragged-out Cyclic card opens the dialog in the main window.
    drag_title(cx, "sdo-new", point(px(600.), px(-40.)));
    assert!(detached(cx, Section::SdoJobs) && !has(cx, handle, "sdo-new"));
    let win = cx.update(|cx| main.read(cx).detached[0].1.unwrap());
    click(win, cx, "sdo-new");
    cx.run_until_parked();
    assert!(dialog_open(handle, cx) && !dialog_open(win, cx));
    cx.update_window(win, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    assert!(!detached(cx, Section::SdoJobs) && windows(cx) == 1);
}

#[gpui_kit::test]
async fn update_dialog(cx: &mut TestAppContext) {
    use super::updater::Updater;
    use canopen_transceiver::update::Release;
    use std::sync::{Arc, atomic::AtomicU64};

    cx.update(gpui_kit::init);
    cx.update(super::init);
    let (handle, main) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Main::new(window, cx))
            })
        })
        .await
        .expect("open window");
    // Off in the preferences (the default): no check
    cx.update_window(handle, |_, window, cx| {
        main.update(cx, |m, cx| m.check_updates(true, window, cx))
    })
    .unwrap();
    cx.update(|cx| assert!(matches!(main.read(cx).updater, Updater::Idle)));
    assert!(!dialog_open(handle, cx));

    let release = Release {
        version: "9.0.0".into(),
        page: "https://example.com/notes".into(),
        url: "https://example.com/app.zip".into(),
        size: 1000,
    };
    let states = [
        Updater::Available(release.clone()),
        Updater::Downloading(release.clone(), Arc::new(AtomicU64::new(400))),
        Updater::Installed(release, "/nowhere".into()),
    ];
    for state in states {
        cx.update_window(handle, |_, window, cx| {
            main.update(cx, |m, cx| {
                m.updater = state;
                m.open_update_dialog(window, cx) // replaces the open one
            })
        })
        .unwrap();
        assert!(dialog_open(handle, cx));
    }
    // One dialog: closing it leaves none
    click(handle, cx, "update-close");
    assert!(!dialog_open(handle, cx));
}
