use super::*;
use std::fs;

fn sample() -> (tempfile::TempDir, Browser) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for relative in [
        "Honor-V2.43/reference.txt",
        "log1/12.4.16不ATN.txt",
        "log1/123.txt",
        "log23/企业验证/台架 A/功率测试/第五层/曲线.TXT",
        "log23/企业验证/记录.txt",
        "log23/Live Packet Log 20260711_190842.txt",
        "log23/实时保存.txt",
        "log23/实时报文_20260711_190842.txt",
        "log23/实时报文_20260711_190905.txt",
        "log23/实时报文_20260711_200512.txt",
        "log23/honor.txt",
        "log23/ignore.csv",
        "plug-test-0907/test.txt",
        "test.txt",
    ] {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }
    let mut tree = Browser::new(Kind::Serial);
    tree.reset(Some(root.into()));
    (dir, tree)
}

fn settle(tree: &mut Browser) {
    let ctx = egui::Context::default();
    for _ in 0..500 {
        tree.poll(&ctx);
        if tree.pending.is_empty() && tree.job.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    panic!("directory read did not settle");
}

#[test]
fn deep_tree_is_lazy_files_are_selectable_and_refresh_preserves_open_branches() {
    let (dir, mut tree) = sample();
    let root = dir.path();
    settle(&mut tree);
    assert_eq!(tree.levels.len(), 1);
    assert_eq!(tree.index.len, 5);
    assert!(matches!(tree.row(4, Lang::En).1, view::Row::Item(e) if e.name=="test.txt"));
    let mut parent = root.to_owned();
    for part in ["log23", "企业验证", "台架 A", "功率测试", "第五层"] {
        parent.push(part);
        tree.toggle(parent.clone());
        settle(&mut tree);
    }
    assert_eq!(tree.index.depth, 5);
    assert_eq!(tree.levels.len(), 6);
    assert_eq!(tree.levels[&root.join("log23")].files, 6);
    assert!((0..tree.index.len).any(|i| matches!(tree.row(i, Lang::En),
        (5,view::Row::Item(e)) if e.name=="曲线.TXT")));
    tree.toggle(root.join("log23"));
    assert_eq!(tree.index.len, 5);
    tree.toggle(root.join("log23"));
    assert_eq!(tree.index.depth, 5);
    fs::write(parent.join("new.txt"), b"").unwrap();
    tree.reset(Some(root.into()));
    settle(&mut tree);
    assert_eq!(tree.levels[&parent].files, 2);
    assert!(
        read_level(
            Kind::Serial,
            root,
            &[root.canonicalize().unwrap()],
            &AtomicBool::new(false)
        )
        .cycle
    );
    tree.reset(Some(root.join("missing")));
    settle(&mut tree);
    assert!(tree.levels[&root.join("missing")].error.is_some());
    tree.reset(Some(root.to_owned()));
    tree.poll(&egui::Context::default());
    tree.reset(Some(parent.clone()));
    settle(&mut tree);
    assert!(tree.expanded.is_empty());
    assert_eq!(tree.levels.len(), 1);
    assert_eq!(tree.index.len, 2);
    assert!(tree.levels.contains_key(&parent));
}

#[cfg(windows)]
#[test]
fn selection_matches_canonical_windows_tab_paths_without_disk_access() {
    assert!(matches_path(
        r"\\?\D:\logs\1.txt",
        Path::new("d:/logs/1.txt")
    ));
    assert!(matches_path(
        r"\\?\UNC\pc\logs\1.txt",
        Path::new(r"\\pc\logs\1.txt")
    ));
    assert!(!matches_path(
        r"\\?\D:\logs\2.txt",
        Path::new("d:/logs/1.txt")
    ));
}

#[test]
fn explorer_rows_align_and_preserve_distinct_time_suffixes() {
    let (dir, mut tree) = sample();
    for part in [
        "log1",
        "log23",
        "log23/企业验证",
        "log23/企业验证/台架 A",
        "log23/企业验证/台架 A/功率测试",
        "log23/企业验证/台架 A/功率测试/第五层",
    ] {
        tree.toggle(dir.path().join(part));
    }
    settle(&mut tree);
    let active = dir.path().join("log23/实时报文_20260711_190905.txt");
    for width in [184., 240., 304.] {
        for light in [false, true] {
            let ctx = egui::Context::default();
            crate::fonts::install_cjk_fonts(&ctx);
            let t = crate::theme::apply_theme(&ctx, light);
            let size = vec2(width + 16., 550.);
            let mut output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(t.panel_bg).inner_margin(8))
                        .show(ctx, |ui| {
                            ui.label(
                                egui::RichText::new("日志目录")
                                    .size(14.)
                                    .color(t.text_primary),
                            );
                            tree.show(ui, &t, Lang::Zh, active.to_str());
                        });
                },
            );
            let mut labels = HashMap::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    labels.insert(text.galley.text().to_owned(), text.pos.x);
                    if width >= 240. {
                        assert!(
                            text.pos.x + text.galley.size().x <= size.x - 7.5,
                            "{} {:?} {}",
                            text.galley.text(),
                            text.pos,
                            text.galley.size().x
                        );
                    }
                }
            }
            assert_eq!(labels["123.txt"], labels["honor.txt"]);
            assert_eq!(labels["log1"], labels["test.txt"]);
            assert_eq!(labels["123.txt"] - labels["log1"], INDENT);
            for suffix in ["190842.txt", "190905.txt", "200512.txt"] {
                assert!(labels.keys().any(|s| s.ends_with(suffix)), "{labels:?}");
            }
            if width == 240. || width == 184. {
                output
                    .textures_delta
                    .set
                    .retain(|(id, _)| *id != egui::TextureId::Managed(0));
                output.textures_delta.set.push((
                    egui::TextureId::Managed(0),
                    egui::epaint::ImageDelta::full(
                        ctx.fonts(|f| f.image()),
                        egui::TextureOptions::LINEAR,
                    ),
                ));
                crate::ui_audit::export_frame(
                    &ctx,
                    output,
                    &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/serial-tree-ui"),
                    &format!("tree-{}-{}", size.x, if light { "light" } else { "dark" }),
                    size,
                );
            }
        }
    }
}

#[test]
fn clicking_the_row_opens_the_exact_file_and_collapses_the_branch() {
    let (dir, mut tree) = sample();
    settle(&mut tree);
    let ctx = egui::Context::default();
    let t = crate::theme::apply_theme(&ctx, false);
    let frame = |tree: &mut Browser, events: Vec<egui::Event>| {
        let mut clicked = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(214., 320.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        clicked = tree.show(ui, &t, Lang::En, None);
                    });
            },
        );
        clicked
    };
    let click = |tree: &mut Browser, index: usize| {
        let pos = pos2(182., (index as f32 + 0.5) * HEIGHT);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(tree, vec![]);
        frame(tree, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(tree, vec![button(false)])
    };
    assert!(click(&mut tree, 1).is_none());
    settle(&mut tree);
    assert!(tree.expanded.contains(&dir.path().join("log1")));
    assert_eq!(click(&mut tree, 3), Some(dir.path().join("log1/123.txt")));
    assert!(click(&mut tree, 1).is_none());
    assert_eq!(tree.index.len, 5);
    assert_eq!(click(&mut tree, 4), Some(dir.path().join("test.txt")));
}

#[test]
fn waveform_filters_refresh_and_deep_branches() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut leaf = root.to_owned();
    let mut branch = vec![];
    for n in 1..=24 {
        leaf.push(format!("f{n}"));
        branch.push(leaf.clone());
    }
    fs::create_dir_all(&leaf).unwrap();
    fs::create_dir(root.join("unopened")).unwrap();
    fs::write(root.join("root.ISF"), b"").unwrap();
    fs::write(branch[3].join("level4.csv"), b"").unwrap();
    for name in ["A.CsV", "曲线.TxT", "B.isf", "C.wFm", "drop.bin"] {
        fs::write(leaf.join(name), b"").unwrap();
    }
    let mut tree = Browser::new(Kind::Waveform);
    tree.reset(Some(root.to_owned()));
    settle(&mut tree);
    assert_eq!(tree.levels.len(), 1);
    assert!(matches!(tree.row(2,Lang::Zh), (0,view::Row::Item(e)) if e.name=="root.ISF"));
    for path in &branch {
        tree.toggle(path.clone());
        settle(&mut tree);
    }
    assert_eq!(tree.index.depth, 24);
    assert_eq!(tree.levels.len(), 25);
    assert!(!tree.levels.contains_key(&root.join("unopened")));
    assert_eq!(tree.levels[&leaf].files, 4);
    assert!(matches!(tree.row(23,Lang::Zh),(23,view::Row::Item(e)) if e.count==Some(4)));
    assert!(matches!(tree.row(24,Lang::Zh),(24,view::Row::Item(e)) if e.name=="A.CsV"));
    assert!(matches!(tree.row(28,Lang::Zh),(4,view::Row::Item(e)) if e.name=="level4.csv"));
    fs::write(leaf.join("new.csv"), b"").unwrap();
    tree.reset(Some(root.to_owned()));
    settle(&mut tree);
    assert_eq!(tree.levels[&leaf].files, 5);
    tree.toggle(branch[0].clone());
    assert_eq!(tree.index.len, 3);
    tree.reset(Some(leaf.clone()));
    settle(&mut tree);
    assert_eq!(tree.index.len, 5);
    assert!(tree.expanded.is_empty());
    println!("waveform: root, level 4 and level 24 visible, closed branch unread, refresh OK");
}

#[test]
fn cancelled_results_cannot_replace_current_directory() {
    for disconnected in [false, true] {
        let mut browser = Browser::new(Kind::Waveform);
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        browser.job = Some(Job {
            path: "old".into(),
            cancel: cancel.clone(),
            rx,
        });
        browser.reset(None);
        assert!(cancel.load(Ordering::Relaxed));
        if !disconnected {
            tx.send(Listing {
                error: Some("stale".into()),
                ..Default::default()
            })
            .unwrap();
        }
        drop(tx);
        browser.poll(&egui::Context::default());
        assert!(browser.levels.is_empty() && browser.index.len == 0);
    }
}

#[test]
fn waveform_distinguishes_cycles_empty_unreadable_and_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let flag = AtomicBool::new(false);
    let scan = |path: &Path, parents: &[PathBuf]| read_level(Kind::Waveform, path, parents, &flag);
    assert!(scan(&root.join("missing"), &[]).error.is_some());
    let empty = scan(root, &[]);
    assert!(empty.error.is_none() && empty.entries.is_empty() && !empty.cycle);
    assert!(scan(root, &[root.canonicalize().unwrap()]).cycle);
    fs::write(root.join("data.csv"), b"x").unwrap();
    assert_eq!(scan(root, &[]).files, 1);
    flag.store(true, Ordering::Relaxed);
    assert!(scan(root, &[]).entries.is_empty());
}

#[test]
fn measures_refresh_scheduling_and_directory_io_separately() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..512 {
        fs::write(dir.path().join(format!("{i}.txt")), b"x").unwrap();
    }
    let mut browser = Browser::new(Kind::Waveform);
    for i in 0..3 {
        let now = std::time::Instant::now();
        browser.reset(Some(dir.path().to_owned()));
        let schedule_ns = now.elapsed().as_nanos();
        let now = std::time::Instant::now();
        let scanned = read_level(Kind::Waveform, dir.path(), &[], &AtomicBool::new(false));
        assert_eq!(scanned.files, 512);
        println!(
            "directory_sample,{i},{schedule_ns},{}",
            now.elapsed().as_nanos()
        );
    }
}

#[test]
fn large_branch_virtualizes_scrolling_and_keeps_other_page_at_top() {
    let root = Path::new("samples");
    let dir = root.join("A");
    let mut browser = Browser::new(Kind::Waveform);
    browser.reset(Some(root.to_owned()));
    browser.levels.insert(
        root.to_owned(),
        Listing {
            entries: vec![Entry {
                path: dir.clone(),
                name: "A".into(),
                folder: true,
            }],
            ..Default::default()
        },
    );
    browser.levels.insert(
        dir.clone(),
        Listing {
            files: 100000,
            entries: (0..100000)
                .map(|i| {
                    let name = format!("x{i}.csv");
                    Entry {
                        path: dir.join(&name),
                        name,
                        folder: false,
                    }
                })
                .collect(),
            ..Default::default()
        },
    );
    browser.toggle(dir);
    let index = &browser.index;
    assert_eq!((index.len, index.spans.len()), (100001, 2));
    assert!(matches!(browser.row(100000,Lang::En),(1,view::Row::Item(e)) if e.name=="x99999.csv"));
    let ctx = egui::Context::default();
    let tokens = crate::theme::apply_theme(&ctx, false);
    let frame = |kind, scroll| {
        let mut seen = vec![];
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(200., 240.),
            )),
            ..Default::default()
        };
        input
            .events
            .push(egui::Event::PointerMoved(egui::pos2(120., 120.)));
        if scroll {
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -380.),
                modifiers: Default::default(),
            });
        }
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                seen.clear();
                let tree = view::Tree {
                    kind,
                    root,
                    active: None,
                    len: index.len,
                    max_depth: index.depth,
                };
                view::rows(ui, &tokens, wiparse_core::i18n::Lang::Zh, tree, |i| {
                    seen.push(i);
                    browser.row(i, Lang::Zh)
                });
            });
        });
        assert!(seen.len() <= 12);
        seen
    };
    assert_eq!(frame(view::Kind::Waveform, false)[0], 0);
    frame(view::Kind::Waveform, true);
    let mut last = vec![];
    for _ in 0..18 {
        last = frame(view::Kind::Waveform, false);
    }
    println!(
        "virtual rows total={} spans={} after_scroll={last:?}",
        index.len,
        index.spans.len()
    );
    assert!(last[0] > 0);
    assert_eq!(frame(view::Kind::Serial, false)[0], 0);
}

#[test]
fn global_data_tree(){
    let(dir,_)=sample();let root=dir.path();let mut tree=Browser::new(Kind::Data);
    tree.reset(Some(root.into()));settle(&mut tree);assert_eq!(tree.levels[root].files,1);
    let mut path=root.to_path_buf();
    for part in ["log23","企业验证","台架 A","功率测试","第五层"]{path.push(part);tree.toggle(path.clone());settle(&mut tree);}
    tree.reset(Some(root.into()));settle(&mut tree);
    assert_eq!(tree.levels[&path].files,1);assert_eq!(tree.levels[&root.join("log23")].files,7);
    let missing=root.join("absent");tree.reset(Some(missing.clone()));settle(&mut tree);assert!(tree.levels[&missing].error.is_some());
}
