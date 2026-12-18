//! Offline, opt-in fixtures. No hardware discovery or global mouse injection.
use super::*;
use crate::data_analysis::DataAnalysisPanel;
use egui::{pos2, vec2, Context, Event, Id, Pos2, Rect};

struct Bench {
    serial: SerialToolPanel,
    data: DataAnalysisPanel,
}
fn row(i: usize) -> String {
    let vin = 4800 + i % 30 * 10;
    let current = if i % 7 == 3 {
        String::new()
    } else {
        format!(" I {}", 1200 + i % 17 * 20)
    };
    format!(
        "RX {i:05} VIN {vin}{current} TEMP {} AUX {}",
        25 + i % 11,
        700 + i % 19
    )
}
impl Bench {
    fn new(count: u8) -> Self {
        let root = std::path::PathBuf::from(std::env::var_os("WIPARSE_TREE_AUDIT").unwrap());
        assert!(root.is_absolute());
        assert_eq!(wiparse_core::paths::app_root(), root);
        assert_eq!(wiparse_core::paths::config_file(), root.join("config.json"));
        let mut cfg = AppConfig::default();
        cfg.log_monitor.save_live_to_disk = false;
        cfg.log_monitor.open_log_files.clear();
        cfg.log_monitor.log_browser_dir.clear();
        let a = &mut cfg.apps.data_analysis;
        a.source = "serial".into();
        a.frame_header.clear();
        a.series_count = count;
        a.filters = [
            "VIN",
            "I",
            "TEMP",
            "AUX",
            "key:another_long_field_name_for_thermal_testing",
            "VOUT",
            "R",
            "W",
        ]
        .map(String::from)
        .to_vec();
        a.kinds = ["voltage", "current", "temperature", "current"]
            .map(String::from)
            .to_vec();
        let serial = SerialToolPanel::new(&cfg, Lang::Zh);
        let mut data = DataAnalysisPanel::new(&cfg);
        data.set_source_lease(serial.source_lease());
        Self { serial, data }
    }
    fn add(&mut self, n: usize) {
        let i = self.serial.live_abs_len();
        self.serial.tabs[0].append_lines((i..i + n).map(row), true);
        while self.serial.poll_analysis(&mut self.data, Lang::Zh) {}
    }
    fn draw(&mut self, ctx: &Context, light: bool) {
        let t = ui_theme::apply_theme(ctx, light);
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(t.canvas_bg).inner_margin(4))
            .show(ctx, |ui| {
                self.serial
                    .ui_with_data(ui, Lang::Zh, &t, Some(&mut self.data))
            });
    }
    fn frame(&mut self, ctx: &Context, events: Vec<Event>) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1360., 800.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| self.draw(ctx, false));
    }
}
fn rect(ctx: &Context, key: &str) -> Rect {
    ctx.data(|d| d.get_temp(Id::new(key))).unwrap()
}
fn line(ctx: &Context, i: usize) -> Pos2 {
    let (body, clip, h, g, base): (Rect, Rect, f32, f32, usize) =
        ctx.data(|d| d.get_temp(Id::new("split-log"))).unwrap();
    let p = pos2(
        clip.left() + g + 26.,
        body.top() + ((i - base) as f32 + 0.5) * h,
    );
    assert!(clip.contains(p), "{p:?} {clip:?}");
    p
}
fn button(p: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: p,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    }
}
#[test]
#[ignore = "isolated"]
fn split_pointer() {
    let mut b = Bench::new(2);
    let ctx = Context::default();
    crate::fonts::install_cjk_fonts(&ctx);
    b.serial.split_open = true;
    b.add(5020);
    for _ in 0..5 {
        b.frame(&ctx, vec![]);
    }
    let p = line(&ctx, 5012);
    b.frame(&ctx, vec![Event::PointerMoved(p), button(p, true)]);
    b.add(4);
    b.frame(&ctx, vec![button(p, false)]);
    assert_eq!(b.data.split_row(), Some(5012));
    // Twenty lines were gone before the first poll. X starts at 0 on line 21.
    assert_eq!(b.serial.live_dropped(), 24);
    assert_eq!(b.serial.tabs[0].lines_slice(5012 - 24, 1), vec![row(5012)]);
    assert_eq!(b.data.probe().unwrap().0, 4992);
    assert_eq!(b.data.test_hit(5012), Some(4820.));
    println!("FIFO press line=5013 append=4 release X=4992 VIN=4820");
    let q = line(&ctx, 5018);
    b.frame(&ctx, vec![Event::PointerMoved(q), button(q, true)]);
    b.frame(&ctx, vec![Event::PointerMoved(q + vec2(45., 0.))]);
    b.frame(&ctx, vec![button(q + vec2(45., 0.), false)]);
    assert_eq!(b.data.split_row(), Some(5012));
    b.frame(&ctx, vec![Event::PointerMoved(q), button(q, true)]);
    for _ in 0..13 {
        b.add(400);
    }
    b.frame(&ctx, vec![button(q, false)]);
    assert_eq!(b.data.split_row(), Some(5018));
    assert!(b.data.probe().is_none());
    println!("release after 5200 new rows: expired, no marker");
    b.serial.clear_live_display();
    b.add(12);
    // Clear may be pending asynchronous persistence. Keep pumping exactly
    // like app::update even when the source has no new input.
    let start = Instant::now();
    println!(
        "post-clear cursor={} frames={}",
        b.data.live_line_cursor(),
        b.data.metrics().0
    );
    while b.data.live_line_cursor() != 12 {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(5));
        b.serial.poll_analysis(&mut b.data, Lang::Zh);
    }
    assert_eq!(b.data.metrics().0, 12);
    for _ in 0..4 {
        b.frame(&ctx, vec![]);
    }
    assert!(b.data.split_row().is_none());
    b.serial.tabs[0].split_search_fixture("00005", true);
    for _ in 0..4 {
        b.frame(&ctx, vec![]);
    }
    let (body, clip, h): (Rect, Rect, f32) =
        ctx.data(|d| d.get_temp(Id::new("split-search"))).unwrap();
    let s = pos2(clip.left() + 95., body.top() + h * 0.5);
    println!("search={body:?} clip={clip:?} point={s:?}");
    assert!(clip.contains(s));
    b.frame(&ctx, vec![Event::PointerMoved(s), button(s, true)]);
    b.frame(&ctx, vec![button(s, false)]);
    assert_eq!(b.data.split_row(), Some(5));
    for _ in 0..3 {
        b.frame(&ctx, vec![]);
    }
    let p = line(&ctx, 3);
    b.frame(&ctx, vec![Event::PointerMoved(p), button(p, true)]);
    b.frame(&ctx, vec![button(p, false)]);
    assert_eq!(b.data.split_row(), Some(3));
    assert_eq!(b.serial.tabs[0].parsed_split_row(), Some(3));
    assert_eq!(b.data.probe().unwrap().2, vec![Some(4830.), None]);
    println!("search hit X=5; auto parse X=3, VIN=4830 I=None");
    let x = rect(&ctx, "split-handle").center();
    b.frame(&ctx, vec![Event::PointerMoved(x), button(x, true)]);
    b.frame(&ctx, vec![Event::PointerMoved(x + vec2(80., 0.))]);
    b.frame(&ctx, vec![button(x + vec2(80., 0.), false)]);
    assert!(b.serial.split_fraction > 0.54);
    let before = b.data.split_window().unwrap();
    for _ in 0..3 {
        b.frame(&ctx, vec![]);
    }
    let center = rect(&ctx, "split-graph").center();
    b.frame(
        &ctx,
        vec![
            Event::PointerMoved(center),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 60.),
                modifiers: Default::default(),
            },
        ],
    );
    let after = b.data.split_window().unwrap();
    assert!(after.1 - after.0 < before.1 - before.0);
    let follow = rect(&ctx, "split-follow").center();
    b.frame(
        &ctx,
        vec![Event::PointerMoved(follow), button(follow, true)],
    );
    b.frame(&ctx, vec![button(follow, false)]);
    assert_eq!(b.data.split_window(), None);
    assert_eq!(b.data.probe().unwrap().0, 11);
    println!(
        "divider fraction={} zoom={before:?} -> {after:?} resume=11",
        b.serial.split_fraction
    );
    let graph = rect(&ctx, "split-graph");
    let q = pos2(graph.left() + graph.width() * 4.5 / 12., graph.center().y);
    b.frame(&ctx, vec![Event::PointerMoved(q), button(q, true)]);
    b.add(4);
    b.frame(&ctx, vec![button(q, false)]);
    assert_eq!(b.data.split_row(), Some(4));
    let full = rect(&ctx, "split-full").center();
    b.frame(&ctx, vec![Event::PointerMoved(full), button(full, true)]);
    b.frame(&ctx, vec![button(full, false)]);
    assert_eq!(b.data.split_row(), None);
    assert_eq!(b.data.split_window(), None);
    println!("plot press X=4, append 4, release X=4, full restored");
    let graph = rect(&ctx, "split-graph");
    let q = pos2(graph.left() + graph.width() * 3.5 / 16., graph.center().y);
    b.frame(&ctx, vec![Event::PointerMoved(q)]);
    assert_eq!(b.data.probe().unwrap().0, 3);
    assert_eq!(b.data.probe().unwrap().2[1], None);
    let card = |i: usize| -> (Option<(usize, f64)>, String) {
        ctx.data(|d| d.get_temp(Id::new(("split-card-readout", i)))).unwrap()
    };
    assert_eq!(card(1), (Some((2, 1240.)), "~1240".into()));
    b.frame(&ctx, vec![button(q, true)]);
    b.frame(&ctx, vec![button(q, false)]);
    b.frame(&ctx, vec![Event::PointerGone]);
    assert_eq!(b.data.split_row(), Some(3));
    assert_eq!(b.serial.tabs[0].revealed_row(), Some(3));
    assert_eq!(card(0), (Some((3, 4830.)), "4830".into()));
    assert_eq!(card(1), (Some((2, 1240.)), "~1240".into()));
    println!("X=3 kept line 4, VIN=4830 exact, I=~1240 from X=2, raw I remains missing");
    let old = b.data.split_row();
    b.serial.tabs.push(LogTabPage::live_tab(Lang::Zh));
    b.serial.active_tab = 1;
    b.serial.tabs[1].append_lines([row(55)], true);
    for _ in 0..3 {
        b.frame(&ctx, vec![]);
    }
    b.frame(&ctx, vec![Event::PointerMoved(p), button(p, true)]);
    b.frame(&ctx, vec![button(p, false)]);
    assert_eq!(b.data.split_row(), old);
    let mut file = AppConfig::default();
    file.apps.data_analysis.source = "file".into();
    let mut file = DataAnalysisPanel::new(&file);
    assert!(!b.serial.poll_analysis(&mut file, Lang::Zh));
    assert!(
        b.serial.split_open,
        "tab plotting is independent of the main data source"
    );
}

#[test]
#[ignore = "isolated"]
fn split_bench() {
    for open in [false, true] {
        let ctx = Context::default();
        crate::fonts::install_cjk_fonts(&ctx);
        let mut b = Bench::new(4);
        b.data.release_split();
        b.serial.split_open = open;
        let (tx, rx) = bounded(501);
        b.serial.rx = Some(rx);
        b.serial.monitoring = true;
        let mut samples = [vec![], vec![], vec![], vec![], vec![]];
        let mut peak = 0;
        for batch in 0..250 {
            for i in batch * 400..batch * 400 + 400 {
                tx.try_send(SerialEvent::Line(row(i))).unwrap();
            }
            let now = Instant::now();
            while !tx.is_empty() {
                b.serial.drain_events(true);
            }
            samples[0].push(now.elapsed().as_nanos());
            let now = Instant::now();
            assert!(!b.serial.poll_analysis(&mut b.data, Lang::Zh));
            samples[1].push(now.elapsed().as_nanos());
            let now = Instant::now();
            b.frame(&ctx, vec![]);
            samples[2].push(now.elapsed().as_nanos());
            peak = peak.max(b.data.metrics().3);
            let i = batch * 400 + 123;
            let now = Instant::now();
            let value = b.data.test_hit(i);
            samples[3].push(now.elapsed().as_nanos());
            assert_eq!(value, Some((4800 + i % 30 * 10) as f64));
        }
        let m = b.data.metrics();
        assert_eq!((m.0, m.1), (100000, 5000));
        for _ in 0..100 {
            let now = Instant::now();
            assert!(!b.serial.poll_analysis(&mut b.data, Lang::Zh));
            b.frame(&ctx, vec![]);
            samples[4].push(now.elapsed().as_nanos());
        }
        assert_eq!(b.data.metrics(), m);
        println!(
            "open={open} frames={} index={} capacity_bytes={} max_draw_points={peak}",
            m.0, m.1, m.2
        );
        for (k, mut values) in ["drain", "ingest", "egui", "hit", "idle_frame"]
            .iter()
            .zip(samples)
        {
            values.sort_unstable();
            let n = values.len();
            println!(
                "{k} ns n={n} p50={} p95={} max={}",
                values[n / 2],
                values[n * 95 / 100],
                values[n - 1]
            );
        }
        b.serial.monitoring = false;
        b.serial.rx = None;
    }
}

fn fixture_file(n: usize) -> LogTabPage {
    use std::io::Write;
    use wiparse_core::log::{build_file_store_worker, FileBuildEvent};
    let root = wiparse_core::paths::app_root();
    let path = root.join(format!("charging-{n}.txt"));
    let mut f = std::io::BufWriter::new(fs::File::create(&path).unwrap());
    for i in 0..n {
        writeln!(
            f,
            "Vin={} Iin={} Power={}mW Temp={}",
            5100 + i % 151,
            400 + i % 73,
            2000 + i % 151,
            20 + i % 6
        )
        .unwrap();
    }
    drop(f);
    let mut tab = LogTabPage::file_tab_empty(path.display().to_string());
    let (tx, rx) = crossbeam_channel::unbounded();
    build_file_store_worker(path, tx);
    for ev in rx {
        match ev {
            FileBuildEvent::Done(store) => tab.set_file_store(store),
            FileBuildEvent::Err(e) => panic!("{e}"),
            _ => {}
        }
    }
    assert_eq!(tab.line_count(), n);
    tab
}
fn assert_plot_reveal(b: &Bench, ctx: &Context, absolute: usize) {
    let tab = &b.serial.tabs[b.serial.active_tab];
    assert_eq!(tab.revealed_row(), Some(absolute));
    let p = line(ctx, absolute);
    let (_, clip, h, _, _): (Rect, Rect, f32, f32, usize) =
        ctx.data(|d| d.get_temp(Id::new("split-log"))).unwrap();
    assert!((p.y - clip.center().y).abs() < h, "target={p:?}, clip={clip:?}");
    println!("visible centred original line={} y={} middle={}", absolute+1, p.y, clip.center().y);
}

#[test]
#[ignore = "isolated"]
fn split_reverse_pointer() {
    let mut b = Bench::new(2);
    let ctx = Context::default();
    crate::fonts::install_cjk_fonts(&ctx);
    b.serial.split_open = true;
    b.add(5020);
    for _ in 0..5 { b.frame(&ctx, vec![]); }
    let graph = rect(&ctx, "split-graph");
    // X0 starts at absolute row 20. The pointer stays in the channel gutter gap
    // between traces, so this also tests picking frames without a nearby point.
    let p = pos2(graph.left() + graph.width() * 731.5 / 5000., graph.center().y);
    b.frame(&ctx, vec![Event::PointerMoved(p)]);
    assert_eq!(b.serial.tabs[0].revealed_row(), None);
    b.frame(&ctx, vec![button(p, true)]);
    b.add(160);
    b.frame(&ctx, vec![button(p, false)]);
    for _ in 0..4 { b.frame(&ctx, vec![]); }
    assert_eq!(b.data.split_row(), Some(751));
    assert_plot_reveal(&b, &ctx, 751);
    b.add(41);
    for _ in 0..3 { b.frame(&ctx, vec![]); }
    assert_plot_reveal(&b, &ctx, 751);
    let next = rect(&ctx, "split-next").center();
    b.frame(&ctx, vec![Event::PointerMoved(next),button(next,true)]);
    b.frame(&ctx, vec![button(next,false)]);
    b.frame(&ctx, vec![]);
    assert_plot_reveal(&b, &ctx, 752);
    let follow = rect(&ctx, "split-follow").center();
    b.frame(&ctx, vec![Event::PointerMoved(follow),button(follow,true)]);
    b.frame(&ctx, vec![button(follow,false)]);
    for _ in 0..3 { b.frame(&ctx, vec![]); }
    assert_eq!(b.serial.tabs[0].revealed_row(), None);
    assert!(b.data.split_row().is_none());
    line(&ctx, b.serial.live_abs_len()-1);
    let full = rect(&ctx, "split-full").center();
    b.frame(&ctx, vec![Event::PointerMoved(full),button(full,true)]);
    b.frame(&ctx, vec![button(full,false)]);
    b.frame(&ctx, vec![]);
    let g = rect(&ctx, "split-graph");
    let old = pos2(g.left()+1., g.center().y);
    b.frame(&ctx, vec![Event::PointerMoved(old),button(old,true)]);
    b.frame(&ctx, vec![button(old,false)]);
    b.frame(&ctx, vec![]);
    assert!(b.serial.tabs[0].revealed_row().is_none(), "expired must not clamp");
    assert!(b.data.split_row().is_none());
}

#[test]
#[ignore = "isolated"]
fn split_origin_pointer() {
    let mut b = Bench::new(2);
    b.data = DataAnalysisPanel::new(&AppConfig::default());
    let ctx = Context::default();
    crate::fonts::install_cjk_fonts(&ctx);
    b.serial.tabs.push(LogTabPage::live_tab(Lang::Zh));
    b.serial.active_tab = 1;
    b.serial.split_open = true;
    b.serial.tabs[1].append_lines(["ASK 03 0 3 CH ebcf 12 Vcoil=23859".into()], true);
    let draw = |b: &mut Bench| {
        for _ in 0..8 {
            b.frame(&ctx, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let click = |b: &mut Bench, p: Pos2| {
        b.frame(&ctx, vec![Event::PointerMoved(p), button(p, true)]);
        b.frame(&ctx, vec![button(p, false)]);
        draw(b);
    };
    draw(&mut b);
    let wait = |b: &mut Bench, expect| {
        let start = std::time::Instant::now();
        loop {
            draw(b);
            if b.serial.tab_plot.chart().is_some_and(|d| d.metrics().0 == 3 && d.test_hit(1) == expect) { break; }
            assert!(start.elapsed().as_secs() < 5, "did not reach {expect:?}");
        }
    };
    let started = std::time::Instant::now();
    while b.serial.tab_plot.chart().is_none() {
        draw(&mut b);
        assert!(started.elapsed().as_secs() < 5);
    }
    b.serial.tabs[1].append_lines(["Ptx=15570 Vcoil=24441".into(), "ASK 31 0 2d Vcoil=23804".into()], true);
    wait(&mut b, None);
    assert_eq!(b.serial.tab_plot.chart().unwrap().test_hit(2), Some(23804.));
    for (choice, expected) in [("All", Some(24441.)), ("ASK", None)] {
        click(&mut b, rect(&ctx, "plot-select").center());
        let picker: Rect = ctx.data(|d| d.get_temp(Id::new(("plot-origin-picker", 0usize)))).unwrap();
        click(&mut b, picker.center());
        let option: Rect = ctx.data(|d| d.get_temp(Id::new(("plot-origin", 0usize, choice)))).unwrap();
        click(&mut b, option.center());
        click(&mut b, rect(&ctx, "plot-apply").center());
        wait(&mut b, expected);
        println!("live append and source selection {choice} row 2 = {expected:?}");
    }
}

#[test]
#[ignore = "isolated"]
fn split_tab_pointer() {
    let mut b = Bench::new(2);
    b.add(20);
    let ctx = Context::default();
    crate::fonts::install_cjk_fonts(&ctx);
    b.data = DataAnalysisPanel::new(&AppConfig::default());
    b.serial.tabs.push(fixture_file(5400));
    b.serial.active_tab = 1;
    for _ in 0..5 {
        b.frame(&ctx, vec![])
    }
    let click = |b: &mut Bench, p: Pos2| {
        b.frame(&ctx, vec![Event::PointerMoved(p), button(p, true)]);
        b.frame(&ctx, vec![button(p, false)]);
    };
    click(&mut b, rect(&ctx, "split-open").center());
    let wait = |b: &mut Bench, n| {
        let start = std::time::Instant::now();
        loop {
            b.frame(&ctx, vec![]);
            if b.serial
                .tab_plot
                .chart()
                .is_some_and(|d| d.metrics().0 == n)
            {
                break;
            }
            assert!(start.elapsed().as_secs() < 12, "not ready: {n}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        println!("local rows={n}, elapsed={:?}", start.elapsed());
    };
    wait(&mut b, 5400);
    let chart = b.serial.tab_plot.chart().unwrap();
    assert_eq!(chart.test_hit(0), Some(5100.));
    assert_eq!(chart.test_hit(5399), Some((5100 + 5399 % 151) as f64));
    for _ in 0..3 { b.frame(&ctx, vec![]); }
    let graph = rect(&ctx, "split-graph");
    let p = pos2(graph.left()+graph.width()*331.5/5400., graph.center().y);
    click(&mut b, p);
    for _ in 0..4 { b.frame(&ctx, vec![]); }
    assert_plot_reveal(&b, &ctx, 331);
    assert_eq!(b.serial.tab_plot.chart().unwrap().split_row(),Some(331));
    click(&mut b, rect(&ctx, "plot-select").center());
    for _ in 0..5 {
        b.frame(&ctx, vec![])
    }
    let check: Rect = ctx
        .data(|d| d.get_temp(Id::new(("choose", "key:Vin"))))
        .unwrap();
    click(&mut b, check.center());
    b.frame(&ctx, vec![]);
    click(&mut b, rect(&ctx, "plot-apply").center());
    for _ in 0..300 {
        b.frame(&ctx, vec![]);
        if b.serial
            .tab_plot
            .chart()
            .is_some_and(|d| d.test_hit(0) == Some(400.))
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(b.serial.tab_plot.chart().unwrap().test_hit(0), Some(400.));
    println!("file: first/last, click remove Vin, apply => Iin=400");
    b.serial.tabs.push(LogTabPage::live_tab(Lang::Zh));
    b.serial.active_tab = 2;
    b.serial.tabs[2].append_lines(["Vin=7999".into()], true);
    wait(&mut b, 1);
    b.serial.tabs[2].append_lines(["Vin=8000".into()], true);
    wait(&mut b, 2);
    let d = b.serial.tab_plot.chart().unwrap();
    assert_eq!(d.test_hit(0), Some(7999.));
    assert_eq!(d.test_hit(1), Some(8000.));
    b.serial.tabs[2].append_lines(
        ["Vin=8001".into(), "Vin=8002".into(), "Vin=8003".into()],
        true,
    );
    wait(&mut b, 5);
    for _ in 0..4 {
        b.frame(&ctx, vec![]);
    }
    let p = line(&ctx, 1);
    let q = line(&ctx, 3) + vec2(20., 0.);
    b.frame(&ctx, vec![Event::PointerMoved(p), button(p, true)]);
    b.frame(&ctx, vec![Event::PointerMoved(p + vec2(12., 0.))]);
    b.frame(&ctx, vec![Event::PointerMoved(q)]);
    b.frame(&ctx, vec![button(q, false)]);
    click(&mut b, rect(&ctx, "plot-select").center());
    for _ in 0..5 {
        b.frame(&ctx, vec![])
    }
    let choice: Rect = ctx
        .data(|d| {
            d.get_temp(Id::new((
                "scope",
                crate::log_tab::plot::Scope::Selection as u8,
            )))
        })
        .unwrap();
    click(&mut b, choice.center());
    b.frame(&ctx, vec![]);
    click(&mut b, rect(&ctx, "plot-apply").center());
    wait(&mut b, 3);
    let chart = b.serial.tab_plot.chart().unwrap();
    assert_eq!(chart.test_hit(0), None);
    assert_eq!(chart.test_hit(1), Some(8000.));
    assert_eq!(chart.test_hit(3), Some(8002.));
    b.serial.tabs[2].append_lines(["Vin=8888".into()], true);
    for _ in 0..5 {
        b.frame(&ctx, vec![])
    }
    assert_eq!(b.serial.tab_plot.chart().unwrap().metrics().0, 3);
    let graph = rect(&ctx, "split-graph");
    click(&mut b, pos2(graph.left()+graph.width()/6.,graph.center().y));
    b.frame(&ctx, vec![]);
    assert_eq!(b.serial.tabs[2].revealed_row(), Some(1));
    assert!(b.serial.tabs[2].plot_rows(crate::log_tab::plot::Scope::Selection, (0,0), true).is_ok());
    click(&mut b, line(&ctx, 2));
    assert_eq!(b.serial.tab_plot.chart().unwrap().split_row(), Some(2));
    assert_eq!(b.serial.tab_plot.chart().unwrap().probe().unwrap().0, 1);
    println!("drag lines 2-4 => 3 rows; later append excluded; click line 3 => X1");
    let pos = line(&ctx, 2);
    b.frame(
        &ctx,
        vec![
            Event::PointerMoved(pos),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 60.),
                modifiers: Default::default(),
            },
        ],
    );
    assert_ne!(b.serial.tabs[2].plot_key().1, 0);
    assert_eq!(b.serial.tab_plot.chart().unwrap().metrics().0, 3);
    b.serial.tabs[2].resume_fixture();
    b.frame(&ctx, vec![]);
    assert_eq!(b.serial.tabs[2].plot_key().1, 0);
    assert_eq!(b.serial.tab_plot.chart().unwrap().test_hit(3), Some(8002.));
    assert_eq!(b.serial.tab_plot.chart().unwrap().metrics().0, 3);
    println!("pause -> resume: selected slice retained");
    b.serial.tabs[2].clear_display();
    b.frame(&ctx, vec![]);
    assert!(b.serial.tab_plot.chart().is_none());
    assert_eq!(b.data.metrics().0, 0);
    println!("other live tab: 7999->8000, clear, main unchanged");
}
#[cfg(windows)]
mod native {
    use super::*;
    use egui::ViewportCommand as Cmd;
    use winit::platform::windows::EventLoopBuilderExtWindows;
    const SHOTS: [&str; 12] = [
        "follow", "lock", "append", "resume", "narrow", "ai", "closed", "sparse", "overlay",
        "file", "pick", "chosen",
    ];
    struct Window {
        bench: Bench,
        scene: usize,
        frames: usize,
        input: Option<(Pos2, bool)>,
        requested: bool,
        start: Instant,
        out: PathBuf,
    }
    impl eframe::App for Window {
        fn raw_input_hook(&mut self, _: &Context, raw: &mut egui::RawInput) {
            raw.events.retain(|e| matches!(e, Event::Screenshot { .. }));
            raw.dropped_files.clear();
            if let Some((p, down)) = self.input.take() {
                raw.events.extend([Event::PointerMoved(p), button(p, down)]);
                if down {
                    self.input = Some((p, false));
                }
            } else {
                raw.events.push(Event::PointerGone);
            }
        }
        fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
            if self.scene == SHOTS.len() || self.start.elapsed().as_secs() > 45 {
                ctx.send_viewport_cmd(Cmd::Close);
                return;
            }
            self.bench
                .serial
                .poll_analysis(&mut self.bench.data, Lang::Zh);
            self.bench.draw(ctx, self.scene == 4);
            ctx.request_repaint();
            self.frames += 1;
            if self.frames == 5 {
                let pos = match self.scene {
                    0 | 4 | 7 => Some(rect(ctx, "split-open").center()),
                    1 => Some(line(ctx, 24)),
                    3 => Some(rect(ctx, "split-follow").center()),
                    6 => Some(rect(ctx, "split-close").center()),
                    8 => Some(rect(ctx, "split-overlay").center()),
                    10 => Some(rect(ctx, "plot-select").center()),
                    11 => Some(
                        ctx.data(|d| d.get_temp::<Rect>(Id::new(("choose", "key:Vin"))))
                            .unwrap()
                            .center(),
                    ),
                    _ => None,
                };
                if let Some(p) = pos {
                    println!("scene={} click={p:?}", SHOTS[self.scene]);
                    self.input = Some((p, true));
                }
            }
            if self.scene == 11 && self.frames == 10 {
                self.input = Some((rect(ctx, "plot-apply").center(), true));
            }
            if self.scene >= 9 && self.bench.serial.tab_plot.chart().is_none() {
                return;
            }
            if self.frames < 20 {
                return;
            }
            if !self.requested {
                self.requested = true;
                ctx.send_viewport_cmd(Cmd::Screenshot(Default::default()));
                return;
            }
            let Some(img) = ctx.input(|i| {
                i.events.iter().find_map(|e| {
                    if let Event::Screenshot { image, .. } = e {
                        Some(image.clone())
                    } else {
                        None
                    }
                })
            }) else {
                return;
            };
            let name = SHOTS[self.scene];
            let bytes = img.pixels.iter().flat_map(|p| p.to_array()).collect();
            let buffer =
                image::RgbaImage::from_raw(img.width() as u32, img.height() as u32, bytes).unwrap();
            buffer.save(self.out.join(format!("{name}.png"))).unwrap();
            let d = self
                .bench
                .serial
                .tab_plot
                .chart()
                .unwrap_or(&self.bench.data);
            println!(
                "{name} size={:?} open={} selected={:?} probe={:?}",
                img.size,
                self.bench.serial.split_open,
                d.split_row(),
                d.probe()
            );
            if self.scene != 6 {
                let (first, end, height, row_h, stride): (usize, usize, f32, f32, f32) =
                    ctx.data(|d| d.get_temp(Id::new("split-list"))).unwrap();
                let used = (end - first - 1) as f32 * stride + row_h;
                println!(
                    "card rows {}..{} used={used} limit={height} row={row_h} stride={stride}",
                    first + 1,
                    end
                );
                assert!(used <= height + 0.01);
            }
            assert_eq!(self.bench.serial.split_open, self.scene != 6);
            if self.scene >= 9 {
                assert_eq!(d.metrics().0, 360);
                assert_eq!(
                    d.test_hit(0),
                    Some(if self.scene == 11 { 400. } else { 5100. })
                );
            } else if self.scene != 6 {
                let (x, p, v) = d.probe().unwrap();
                let expected = [29, 24, 24, 39, 29, 29, 0, 690, 690][self.scene];
                assert_eq!(x, expected);
                let graph = rect(ctx, "split-graph");
                let n = if self.scene >= 7 {
                    691.
                } else if (2..=3).contains(&self.scene) {
                    40.
                } else {
                    30.
                };
                // A locked 30-frame window does not move when 10 rows arrive.
                let expected_x = graph.left()
                    + graph.width() * (x as f32 + 0.5) / if self.scene == 2 { 30. } else { n };
                assert!((expected_x - p.x).abs() < 0.5);
                assert!(graph.contains(p));
                if self.scene >= 7 {
                    assert_eq!(
                        v,
                        vec![
                            Some(20389.),
                            Some(880.),
                            Some(29272.),
                            Some(575.),
                            Some(17942.)
                        ]
                    );
                } else {
                    assert_eq!(v[0], Some((4800 + expected % 30 * 10) as f64));
                    assert_eq!(
                        v[1],
                        if expected == 24 {
                            None
                        } else {
                            Some((1200 + expected % 17 * 20) as f64)
                        }
                    );
                }
                println!(
                    "graph={graph:?} X={x} pixel_x_expected={expected_x} marker_x={}",
                    p.x
                );
            }
            self.scene += 1;
            self.frames = 0;
            self.requested = false;
            match self.scene {
                2 => self.bench.add(10),
                4 => {
                    ctx.send_viewport_cmd(Cmd::InnerSize(vec2(690., 800.)));
                    self.bench = Bench::new(8);
                    self.bench.add(30);
                }
                5 => {
                    ctx.send_viewport_cmd(Cmd::InnerSize(vec2(1520., 860.)));
                    self.bench.serial.ai_chat.open = true;
                }
                6 => {
                    self.bench.serial.ai_chat.close();
                    ctx.send_viewport_cmd(Cmd::InnerSize(vec2(1360., 800.)));
                }
                7 => {
                    ctx.send_viewport_cmd(Cmd::InnerSize(vec2(1580., 860.)));
                    let mut cfg = AppConfig::default();
                    let a = &mut cfg.apps.data_analysis;
                    a.source = "serial".into();
                    a.frame_header.clear();
                    a.series_count = 5;
                    a.filters = ["key:Vin", "key:Iin", "key:Vpa", "key:Ipa", "key:Power"]
                        .map(String::from)
                        .to_vec();
                    a.kinds = ["voltage", "current", "voltage", "current", "power"]
                        .map(String::from)
                        .to_vec();
                    self.bench = Bench::new(5);
                    self.bench.data = DataAnalysisPanel::new(&cfg);
                    self.bench
                        .data
                        .set_source_lease(self.bench.serial.source_lease());
                    self.bench.serial.tabs[0].append_lines(
                        (0..691).map(|i: usize| {
                            if i == 690 {
                                return "RX Vin 20389 Iin 880 Vpa 29272 Ipa 575 Power 17942"
                                    .to_string();
                            }
                            if i % 3 != 0 {
                                return format!("RX status {i:04}");
                            }
                            let f = i as f64;
                            let vin = if i < 215 {
                                5000
                            } else if i < 245 {
                                5000 + (i - 215) * 510
                            } else {
                                20350 + (f.sin() * 40. + 45.) as usize
                            };
                            let current = if i < 215 {
                                60
                            } else if i < 370 {
                                115
                            } else if (490..535).contains(&i) {
                                510
                            } else {
                                865
                            };
                            let current = current + (40. * (f * 0.27).sin() + 40.) as usize;
                            let pa = if i < 215 {
                                8200
                            } else if i < 370 {
                                9000
                            } else {
                                29250
                            };
                            format!(
                                "RX Vin {vin} Iin {current} Vpa {} Ipa {} Power {}",
                                pa + i % 90,
                                current * 2 / 3,
                                vin * current / 1000
                            )
                        }),
                        true,
                    );
                }
                9 => {
                    self.bench.serial.tabs.push(fixture_file(360));
                    self.bench.serial.active_tab = 1;
                }
                _ => {}
            }
        }
    }
    #[test]
    #[ignore = "isolated Windows eframe window"]
    fn split_native() {
        let out = std::path::PathBuf::from(std::env::var_os("SPLIT_CAPTURES").unwrap());
        fs::create_dir(&out).unwrap();
        let check = out.clone();
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1360., 800.])
                .with_active(false),
            persist_window: false,
            event_loop_builder: Some(Box::new(|builder| {
                builder.with_any_thread(true);
            })),
            ..Default::default()
        };
        eframe::run_native(
            "WiParse · offline split audit",
            options,
            Box::new(move |cc| {
                crate::fonts::install_cjk_fonts(&cc.egui_ctx);
                let mut bench = Bench::new(3);
                bench.add(30);
                Ok(Box::new(Window {
                    bench,
                    scene: 0,
                    frames: 0,
                    input: None,
                    requested: false,
                    start: Instant::now(),
                    out,
                }))
            }),
        )
        .unwrap();
        for name in SHOTS {
            assert!(check.join(format!("{name}.png")).is_file());
        }
    }
}

#[test]
#[ignore = "isolated simulated scope and serial input"]
fn scope_preview_during_serial_analysis() {
    use serde_json::json;
    use std::time::{Duration, Instant};
    let mut b = Bench::new(4);
    b.serial.split_open = true;
    let (tx, rx) = bounded(401);
    b.serial.rx = Some(rx);
    b.serial.monitoring = true;
    let ctx = Context::default();
    let api = crate::backend::ApiBridge::new();
    let bus = api.events.clone();
    let stream = bus.subscribe(0).unwrap();
    let mut panel = crate::instrument_control::InstrumentControlPanel::new(&AppConfig::default());
    let conn = panel.api_connect(&json!({"resource":"DEMO::Oscilloscope",
        "kind":wiparse_core::instrument::InstrumentKind::Oscilloscope}), Lang::Zh);
    assert!(conn.ok);
    let deadline = Instant::now() + Duration::from_secs(15);
    while panel.first_oscilloscope_id().is_none() {
        panel.pump_with_bus(&ctx, Some(&bus));
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let id = panel.first_oscilloscope_id().unwrap();
    let start = Instant::now();
    let mut published = 0;
    for batch in 0..30 {
        let reply = panel.api_waveform(&json!({"device_id":id,"channel":1,"points":64}));
        assert!(reply.ok, "{:?}", reply.error);
        assert_eq!(reply.data["points"],64);
        for i in batch * 400..batch * 400 + 400 {
            tx.try_send(SerialEvent::Line(row(i))).unwrap();
        }
        while !tx.is_empty() { b.serial.drain_events_with_bus(true, Some(&api)); }
        while b.serial.poll_analysis(&mut b.data, Lang::Zh) {}
        b.frame(&ctx, vec![]);
        let mut done = false;
        while !done {
            panel.pump_with_bus(&ctx, Some(&bus));
            for line in stream.try_iter() {
                let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
                if msg["type"] == "serial.line" { published += 1; }
                if msg["type"] == "instrument.waveform" {
                    let data = &msg["data"];
                    assert_eq!(data["device_id"], id);
                    assert_eq!(data["returned_points"],64);
                    assert_eq!(data["downsampled"],true);
                    done = true;
                }
            }
            assert!(Instant::now() < deadline, "no waveform for batch {batch}");
            std::thread::yield_now();
        }
    }
    assert_eq!(b.data.metrics().0, 12_000);
    assert_eq!(b.data.test_hit(11999), Some((4800 + 11999 % 30 * 10) as f64));
    assert_eq!(published, 12000);
    let dir = tempfile::tempdir().unwrap();
    let accepted = panel.api_waveform_source(&json!({"device_id":id,"dir":dir.path()}));
    assert!(accepted.ok, "{:?}", accepted.error);
    assert!(!panel.api_waveform(&json!({"device_id":id,"points":64})).ok);
    for i in 12000..12400 {
        tx.try_send(SerialEvent::Line(row(i))).unwrap();
    }
    while !tx.is_empty() { b.serial.drain_events_with_bus(true, Some(&api)); }
    while b.serial.poll_analysis(&mut b.data, Lang::Zh) {}
    loop {
        panel.pump_with_bus(&ctx, Some(&bus));
        let job = panel.api_job_get(&accepted.data);
        if job.data["state"] == "completed" {
            assert_eq!(job.data["ok"], true, "{}", job.data);
            let detail = &job.data["detail"];
            let saved = std::fs::metadata(detail["path"].as_str().unwrap()).unwrap();
            assert!(saved.len() > 0);
            assert_eq!(detail["bytes"], saved.len());
            println!("demo_source_saved_bytes={}", saved.len());
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(b.data.metrics().0, 12400);
    assert_eq!(b.data.test_hit(12399), Some((4800 + 12399 % 30 * 10) as f64));
    println!("demo_previews=30 serial_lines={} elapsed_ms={}", b.data.metrics().0, start.elapsed().as_millis());
}
