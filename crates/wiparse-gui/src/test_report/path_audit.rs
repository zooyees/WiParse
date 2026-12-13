//! Explicit audit of the current index. Does not open links, repair, or search by filename.
use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use wiparse_core::project::{checked_child, is_valid_id, test_dir};

const LIMIT: usize = 4096;
const MAX_MD: u64 = 1024 * 1024;
type Entry = (String, PathBuf, bool);
#[derive(Default)]
struct Findings {
    checked: usize,
    issues: Vec<String>,
    partial: bool,
}

impl Findings {
    fn issue(&mut self, label: &str, reason: &str) {
        self.issues.push(format!(
            "{} · {}",
            label.chars().take(300).collect::<String>(),
            reason
        ));
    }
    fn check(&mut self, label: &str, file: &Path, home: &Path) -> bool {
        self.checked += 1;
        if file.strip_prefix(home).ok().is_none_or(|p| {
            !p.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        }) {
            self.issue(label, "越界 / outside");
            return false;
        }
        if !checked_child(home, file) || !file.is_file() {
            self.issue(label, "失效或不可访问 / missing or inaccessible");
            return false;
        }
        true
    }

    fn markdown(
        &mut self,
        label: &str,
        file: &Path,
        home: &Path,
        budget: &mut u64,
        stop: &AtomicBool,
    ) {
        use std::io::Read;
        let mut raw = Vec::new();
        let max = MAX_MD.min(*budget);
        if max == 0 {
            self.partial = true;
            return;
        }
        let result = fs::File::open(file).and_then(|f| {
            let len = f.metadata()?.len();
            f.take(max).read_to_end(&mut raw)?;
            Ok(len)
        });
        *budget = budget.saturating_sub(raw.len() as u64);
        let Ok(data) = std::str::from_utf8(&raw) else {
            self.partial = true;
            self.issue(label, "正文编码无效或截断 / invalid or truncated UTF-8");
            return;
        };
        if result.ok() != Some(raw.len() as u64) {
            self.partial = true;
            self.issue(label, "正文超限或不可读 / unreadable or over budget");
            return;
        }
        let Some(base) = file.parent() else { return };
        let jail = lexical_normalize(&md_asset_jail(base));
        let mut fenced = false;
        for (row, line) in data.lines().enumerate() {
            if stop.load(Ordering::Relaxed) {
                self.partial = true;
                break;
            }
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced || !line.contains("](") {
                continue;
            }
            if line.len() > 16384 {
                self.partial = true;
                continue;
            }
            let chars: Vec<_> = line.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                if self.checked >= LIMIT {
                    self.partial = true;
                    return;
                }
                if chars[i] != '[' {
                    i += 1;
                    continue;
                }
                let Some((_, src, end)) = parse_md_link(&chars, i) else {
                    self.partial = true;
                    break;
                };
                i = end;
                let raw = decode_md_src(&src);
                if raw.starts_with('#') || raw.starts_with("https://") || raw.starts_with("http://")
                {
                    continue;
                }
                let tag = format!(
                    "{} L{} → {}",
                    label,
                    row + 1,
                    raw.chars().take(160).collect::<String>()
                );
                let link = raw
                    .strip_prefix("file:///")
                    .or_else(|| raw.strip_prefix("file://"))
                    .unwrap_or(&raw);
                let path = lexical_normalize(&base.join(link));
                if !path.starts_with(&jail)
                    || link.contains(['\0', '\n', '\r'])
                    || link.get(2..).is_some_and(|s| s.contains(':'))
                {
                    self.checked += 1;
                    self.issue(&tag, "越界或不支持 / outside or unsupported");
                } else {
                    self.check(&tag, &path, home);
                }
            }
        }
    }
}

fn snapshot(root: &Path, index: &IndexedProject) -> (Vec<Entry>, Findings) {
    let mut entries = vec![];
    let mut found = Findings::default();
    if index.tests.is_empty() {
        found.partial = true;
    }
    for test in &index.tests {
        if test.results.is_empty() {
            if entries.len() + found.checked >= LIMIT {
                found.partial = true;
                return (entries, found);
            }
            found.checked += 1;
            found.issue(&test.id, "无可核对批次 / no indexed run");
        }
        for r in &test.results {
            let id = format!("{}/{}", test.id, r.stamp);
            if entries.len() + found.checked >= LIMIT {
                found.partial = true;
                return (entries, found);
            }
            if !is_valid_id(&test.id)
                || Path::new(&r.stamp).components().count() != 1
                || !matches!(
                    Path::new(&r.stamp).components().next(),
                    Some(std::path::Component::Normal(_))
                )
            {
                found.checked += 1;
                found.issue(&id, "无效记录 / invalid");
                continue;
            }
            let run = test_dir(root, &index.id, &test.id)
                .join("runs")
                .join(&r.stamp);
            entries.push((format!("{id}/run.json"), run.join("run.json"), false));
            if !r.info.problem.is_empty() {
                found.issue(&id, "回执不可用 / invalid receipt");
            }
            for item in &r.info.missing {
                if entries.len() + found.checked >= LIMIT {
                    found.partial = true;
                    return (entries, found);
                }
                found.checked += 1;
                found.issue(
                    &format!("{id} → {item}"),
                    "索引引用失效或越界 / unresolved receipt reference",
                );
            }
            if r.info.missing.len() >= 100 {
                found.partial = true;
            }
            for file in r.groups.iter().flat_map(|g| &g.files) {
                if entries.len() + found.checked >= LIMIT {
                    found.partial = true;
                    return (entries, found);
                }
                let short = file.path.strip_prefix(&run).unwrap_or(&file.path);
                entries.push((
                    format!("{id}/{}", short.display()),
                    file.path.clone(),
                    is_markdown(&file.path),
                ));
            }
        }
    }
    (entries, found)
}

fn inspect(
    root: &Path,
    project: &str,
    entries: Vec<Entry>,
    mut f: Findings,
    stop: &AtomicBool,
) -> Findings {
    let home = wiparse_core::project::project_dir(root, project);
    if !is_valid_id(project) || !checked_child(root, &home) || !home.is_dir() {
        f.partial = true;
        f.issue(project, "工程不可用 / unavailable");
        return f;
    }
    let mut budget = 16 * 1024 * 1024;
    for (id, path, md) in entries {
        if stop.load(Ordering::Relaxed) || f.checked >= LIMIT {
            f.partial = true;
            break;
        }
        if f.check(&id, &path, &home) && md {
            if budget == 0 {
                f.partial = true;
                continue;
            }
            f.markdown(&id, &path, &home, &mut budget, stop);
        }
    }
    f
}

#[derive(Default)]
pub(super) struct Audit {
    open: bool,
    page: usize,
    version: Option<uuid::Uuid>,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Findings>>,
    result: Option<Findings>,
}
impl Audit {
    pub(super) fn busy(&self) -> bool {
        self.rx.is_some()
    }
    pub(super) fn start(&mut self, root: &Path, index: &IndexedProject, version: uuid::Uuid) {
        if self.busy() {
            return;
        }
        let (entries, f) = snapshot(root, index);
        let (tx, rx) = mpsc::sync_channel(1);
        let root = root.to_owned();
        let project = index.id.clone();
        self.open = true;
        self.page = 0;
        self.version = Some(version);
        self.result = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        let stop = self.cancel.clone();
        self.rx = Some(rx);
        let _ = std::thread::Builder::new()
            .name("report-path-preview".into())
            .spawn(move || {
                let _ = tx.send(inspect(&root, &project, entries, f, &stop));
            });
    }
    pub(super) fn show(&mut self, ctx: &egui::Context, lang: Lang, version: uuid::Uuid) {
        if (self.open || self.rx.is_some()) && self.version != Some(version) {
            self.open = false;
            self.result = None;
            self.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150))
                }
                result => {
                    self.rx = None;
                    if self.open {
                        self.result = result.ok();
                    }
                }
            }
        }
        if !self.open {
            return;
        }
        let zh = lang == Lang::Zh;
        egui::Window::new(if zh {
            "报告路径检查 · 只读"
        } else {
            "Report paths · read only"
        })
        .open(&mut self.open)
        .default_width(550.)
        .show(ctx, |ui| {
            ui.weak(if zh {
                "当前索引、回执与正文内联路径。仅列问题，不搜索替代文件，不修改工程。"
            } else {
                "Indexed files, receipts and inline links. Issues only. No repair or writes."
            });
            if self.rx.is_some() {
                ui.spinner();
                return;
            }
            let Some(f) = &self.result else {
                ui.label("检查中断 / Interrupted");
                return;
            };
            ui.label(format!(
                "{} {}   ·   {} {}",
                if zh { "检查引用" } else { "References" },
                f.checked,
                if zh { "问题" } else { "Issues" },
                f.issues.len()
            ));
            if f.partial {
                ui.label("部分检查 · 覆盖受限 / Partial coverage");
            }
            if f.checked == 0 {
                ui.weak("无可检查记录 / No references");
            }
            let pages = f.issues.len().div_ceil(32);
            if pages > 1 {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            self.page > 0,
                            egui::Button::new(if zh { "上一页" } else { "Previous" }),
                        )
                        .clicked()
                    {
                        self.page -= 1;
                    }
                    ui.label(format!("{} / {}", self.page + 1, pages));
                    if ui
                        .add_enabled(
                            self.page + 1 < pages,
                            egui::Button::new(if zh { "下一页" } else { "Next" }),
                        )
                        .clicked()
                    {
                        self.page += 1;
                    }
                });
            }
            egui::ScrollArea::vertical()
                .id_salt(("audit", version, self.page))
                .max_height(360.)
                .show(ui, |ui| {
                    for issue in f.issues.iter().skip(self.page * 32).take(32) {
                        ui.add(egui::Label::new(issue).wrap().selectable(true));
                    }
                });
        });
        if !self.open {
            self.cancel.store(true, Ordering::Relaxed);
            self.result = None;
        }
    }
}

#[test]
fn followup_paths() {
    let d = tempfile::tempdir().unwrap();
    let run = hub_tests::fixture(d.path(), true);
    let path = run
        .join("artifacts/reports")
        .join(format!("ScopeSerial_{}_summary.md", hub_tests::STAMP));
    let old="[bad](Z:/elsewhere/result.json)\n[missing](moved/result.json)\n[ok](result.json)\n[remote](https://example.invalid/)\n";
    fs::write(&path, old).unwrap();
    let mut panel = TestReportPanel::new(&AppConfig::default());
    panel.rebuild_index(d.path(), &[]);
    let before = fs::read(run.join("run.json")).unwrap();
    let (entries, f) = snapshot(d.path(), &panel.index);
    let f = inspect(d.path(), "default", entries, f, &AtomicBool::new(false));
    println!("checked={} issues={:?}", f.checked, f.issues);
    for needle in ["lost.png", "Z:/elsewhere", "moved/result.json"] {
        assert!(f.issues.iter().any(|s| s.contains(needle)));
    }
    assert!(!f
        .issues
        .iter()
        .any(|s| s.contains(" L3 ") || s.contains("remote")));
    assert_eq!(fs::read(run.join("run.json")).unwrap(), before);
    assert_eq!(fs::read_to_string(path).unwrap(), old);
    panel
        .paths
        .start(d.path(), &panel.index, panel.index_version);
    panel
        .paths
        .show(&egui::Context::default(), Lang::En, uuid::Uuid::new_v4());
    assert!(!panel.paths.open && panel.paths.result.is_none());
}

#[test]
fn followup_invalid_markdown_charged_before_decode() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("bad.md");
    fs::write(&path, [0xff, 0xfe, 0, 1, 2]).unwrap();
    let mut f = Findings::default();
    let mut remaining = 7;
    for expected in [2, 0, 0] {
        f.markdown(
            "bad",
            &path,
            d.path(),
            &mut remaining,
            &AtomicBool::new(false),
        );
        assert_eq!(remaining, expected);
    }
    assert_eq!(f.issues.len(), 2);
    assert!(f.partial);
}
