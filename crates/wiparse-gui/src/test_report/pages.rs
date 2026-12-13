use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
type Page = (String, usize, usize, usize);
#[derive(PartialEq, Eq)]
struct Identity(same_file::Handle, u64, SystemTime);
fn identity(f: &fs::File) -> Result<Identity, String> {
    let m = f.metadata().map_err(|e| e.to_string())?;
    Ok(Identity(
        same_file::Handle::from_file(f.try_clone().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
        m.len(),
        m.modified().map_err(|e| e.to_string())?,
    ))
}
type Reply = Result<(PreviewKind, usize, usize, usize), String>;
struct Pending {
    rx: std::sync::mpsc::Receiver<Reply>,
    revision: u64,
    stop: Arc<AtomicBool>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
#[derive(Default)]
pub(super) struct Pager {
    identity: Option<Arc<Identity>>,
    invalid: bool,
    path: PathBuf,
    project: String,
    start: usize,
    end: usize,
    total: usize,
    query: String,
    md: bool,
    pending: Option<Pending>,
    notice: String,
    previous: Vec<usize>,
}
impl Pager {
    pub(super) fn coverage(&self, path: Option<&Path>) -> serde_json::Value {
        if self.invalid || path != Some(self.path.as_path()) {
            return serde_json::Value::Null;
        }
        serde_json::json!({"start":self.start,"end_exclusive":self.end,"bytes":self.total,"complete":self.start==0&&self.end==self.total&&self.pending.is_none(),"source":"preview only"})
    }
}
pub(super) fn read(
    path: &Path,
    mut offset: usize,
    query: Option<(&str, &AtomicBool)>,
) -> Result<Page, String> {
    read_bound(path, offset, query, None)
}
fn read_bound(
    path: &Path,
    mut offset: usize,
    query: Option<(&str, &AtomicBool)>,
    bound: Option<&Identity>,
) -> Result<Page, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    if let Some(old) = bound {
        if &identity(&file)? != old {
            return Err("REPORT.CHANGED".into());
        }
    }
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let total = meta.len() as usize;
    if offset > total {
        return Err("REPORT.CHANGED".into());
    }
    if let Some((q, stop)) = query {
        if q.is_empty() || q.len() > 4096 {
            return Err("Query must contain 1–4096 bytes".into());
        }
        file.seek(SeekFrom::Start(offset as u64))
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0; 65536 + q.len()];
        let mut overlap = 0;
        loop {
            if stop.load(Ordering::Acquire) {
                return Err("cancelled".into());
            }
            let n = file.read(&mut buf[overlap..]).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("已到文件尾 · 未找到 / No match to EOF".into());
            }
            let len = n + overlap;
            if let Some(i) = buf[..len].windows(q.len()).position(|w| w == q.as_bytes()) {
                offset = offset - overlap + i;
                break;
            }
            overlap = (q.len() - 1).min(len);
            buf.copy_within(len - overlap..len, 0);
            offset += n;
        }
    }
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(offset as u64))
        .map_err(|e| e.to_string())?;
    (&mut file)
        .take(MAX_PREVIEW_CHARS as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let n = match std::str::from_utf8(&bytes) {
        Ok(_) => bytes.len(),
        Err(e) if e.error_len().is_none() && offset + bytes.len() < total => e.valid_up_to(),
        Err(e) => {
            return Err(format!(
                "invalid UTF-8 at byte {}",
                offset + e.valid_up_to()
            ))
        }
    };
    let current = file.metadata().map_err(|e| e.to_string())?;
    if current.len() != meta.len() || current.modified().ok() != meta.modified().ok() {
        return Err("REPORT.CHANGED".into());
    }
    if let Some(old) = bound {
        if !fs::File::open(path)
            .ok()
            .and_then(|f| identity(&f).ok())
            .is_some_and(|v| &v == old)
        {
            return Err("REPORT.CHANGED".into());
        }
    }
    bytes.truncate(n);
    let mut text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    if offset == 0 && text.starts_with('\u{feff}') {
        text.remove(0);
    }
    Ok((text, offset, offset + n, total))
}
impl TestReportPanel {
    pub(super) fn start_large(&mut self, path: &Path, title: &str, md: bool) -> bool {
        self.pages = Default::default();
        let len = fs::metadata(path).map_or(0, |m| m.len() as usize);
        if len <= 64 * 1024 {
            return false;
        }
        let identity = fs::File::open(path)
            .ok()
            .and_then(|f| identity(&f).ok())
            .map(Arc::new);
        if identity.is_none() {
            self.fail_open("REPORT.IDENTITY_UNAVAILABLE", Lang::Zh);
            return true;
        }
        self.pages = Pager {
            identity,
            path: path.into(),
            total: len,
            project: self.project_id.clone(),
            md,
            ..Default::default()
        };
        self.commit_prepared_open(
            &self.project_id.clone(),
            self.open_revision,
            path.into(),
            title.into(),
            PreviewKind::EmptyHint("读取中 / Loading".into()),
            "读取中 / Loading".into(),
            None,
        );
        self.image_textures.clear();
        self.request_page(0, false);
        true
    }
    fn request_page(&mut self, offset: usize, find: bool) {
        let path = self.pages.path.clone();
        if self.pages.pending.is_some()
            || self.pages.project != self.project_id
            || self.selected.as_ref() != Some(&path)
            || !self.allowed(&path)
        {
            return;
        }
        let md = self.pages.md;
        let bound = self.pages.identity.clone();
        let query = find.then(|| self.pages.query.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let token = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pages.pending = Some(Pending {
            revision: self.open_revision,
            rx,
            stop,
        });
        std::thread::spawn(move || {
            let r = read_bound(
                &path,
                offset,
                query.as_deref().map(|q| (q, token.as_ref())),
                bound.as_deref(),
            )
            .map(|(s, a, b, t)| {
                let view = if md && a == 0 && b == t {
                    PreviewKind::Markdown(Arc::new(parse_report_md(&s)))
                } else {
                    PreviewKind::Text(Arc::new(s))
                };
                (view, a, b, t)
            });
            let _ = tx.send(r);
        });
    }
    pub(super) fn poll_page(&mut self, ctx: &egui::Context) {
        if self.pages.path.as_os_str().is_empty() {
            return;
        }
        if self.pages.project != self.project_id || self.selected.as_ref() != Some(&self.pages.path)
        {
            self.pages = Default::default();
            return;
        }
        let Some(p) = &self.pages.pending else { return };
        if self.open_revision != p.revision {
            self.pages.pending = None;
            self.pages.notice = "选择已变化 · 请重读 / Selection changed; reload".into();
            if self.pages.end==0{self.commit_preview_status(PreviewKind::EmptyHint(self.pages.notice.clone()),self.pages.notice.clone());}
            return;
        }
        let reply = match p.rx.try_recv() {
            Ok(v) => v,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(30));
                return;
            }
            Err(_) => Err("Preview worker stopped".into()),
        };
        self.pages.pending = None;
        let reply=if self.pages.identity.as_deref().is_some_and(|old|fs::File::open(&self.pages.path).ok().and_then(|f|identity(&f).ok()).as_ref()==Some(old)){reply}else{Err("REPORT.CHANGED".into())};
        match reply {
            Err(e) => {
                if e == "REPORT.CHANGED" || e.contains("os error") {
                    self.pages.invalid = true;
                    self.nav.item = None;
                    self.integrity = None;
                    let msg = "文件已变更，请重新打开 / File changed; reopen".to_owned();
                    self.commit_preview_status(PreviewKind::EmptyHint(msg.clone()), msg);
                } else if self.pages.end == 0 {
                    self.commit_preview_status(PreviewKind::EmptyHint(e.clone()), e)
                } else {
                    self.pages.notice = e
                }
            }
            Ok((view, start, end, total)) => {
                if !self.allowed(&self.pages.path) {
                    self.fail_open("REPORT.MISSING_OR_UNSAFE", Lang::Zh);
                    return;
                }
                if start == 0 && end == total {
                    if let PreviewKind::Text(raw) = &view {
                        self.bind_result_text(&self.pages.path.clone(), raw);
                    }
                }
                if start > self.pages.start && self.pages.previous.len() < 4096 {
                    self.pages.previous.push(self.pages.start)
                }
                if start == 0 {
                    self.pages.previous.clear();
                }
                self.pages.start = start;
                self.pages.end = end;
                self.pages.total = total;
                self.pages.notice.clear();
                self.commit_preview_status(view, format!("{}–{} / {} B", start, end, total));
            }
        }
    }
    pub(super) fn page_controls(&mut self, ui: &mut egui::Ui, lang: Lang) {
        let zh = lang == Lang::Zh;
        if self.pages.invalid || self.pages.path.as_os_str().is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let p = &self.pages;
            ui.small(format!("{}–{} / {} B", p.start, p.end, p.total));
            if p.pending.is_some() {
                if ui.button(if zh { "取消读取" } else { "Cancel" }).clicked() {
                    self.pages.pending = None;
                    if self.pages.end == 0 {
                        self.commit_preview_status(
                            PreviewKind::EmptyHint("已取消 / Cancelled".into()),
                            "已取消 / Cancelled".into(),
                        );
                    }
                }
                return;
            }
            if !p.notice.is_empty() {
                ui.label(&p.notice);
            }
            if p.total <= MAX_PREVIEW_CHARS && p.end == p.total && p.start == 0 {
                return;
            }
            if ui.button(if zh { "首页" } else { "First" }).clicked() {
                self.request_page(0, false)
            }
            if ui
                .add_enabled(
                    !self.pages.previous.is_empty(),
                    egui::Button::new(if zh { "上一段" } else { "Back" }),
                )
                .clicked()
            {
                if let Some(pos) = self.pages.previous.pop() {
                    self.request_page(pos, false)
                }
            }
            if ui
                .add_enabled(
                    self.pages.end < self.pages.total,
                    egui::Button::new(if zh { "下一段" } else { "Next" }),
                )
                .clicked()
            {
                self.request_page(self.pages.end, false)
            }
            ui.add(egui::TextEdit::singleline(&mut self.pages.query).desired_width(120.));
            if ui
                .button(if zh { "全文定位" } else { "Find in file" })
                .clicked()
            {
                self.request_page(0, true)
            }
            if ui.button(if zh { "下一个" } else { "Find next" }).clicked() {
                self.request_page(self.pages.start + 1, true)
            }
        });
    }
}
#[test]
fn global_page_boundary() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("data.md");
    let text = format!("{}最后失败", "a".repeat(MAX_PREVIEW_CHARS - 1));
    fs::write(&p, &text).unwrap();
    let (a, _, next, _) = read(&p, 0, None).unwrap();
    assert_eq!(next, MAX_PREVIEW_CHARS - 1);
    let (b, _, end, _) = read(&p, next, None).unwrap();
    assert_eq!(a + &b, text);
    assert_eq!(end, text.len());
    let (b, _, _, _) = read(&p, 0, Some(("失败", &AtomicBool::new(false)))).unwrap();
    assert_eq!(b, "失败");
}

#[test]
fn global_medium_result_and_replacement() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let run = hub_tests::fixture(root, true);
    let path = run.join("artifacts/reports/result.json");
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    v["pad"] = "a".repeat(70000).into();
    fs::write(&path, v.to_string()).unwrap();
    let mut p = TestReportPanel::new(&AppConfig::default());
    p.rebuild_index(root, &[]);
    p.follow(hub_tests::matrix(root), root, "default", Lang::Zh);
    let wait = |p: &mut TestReportPanel| {
        let ctx = egui::Context::default();
        for _ in 0..500 {
            p.poll_page(&ctx);
            if p.pages.pending.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        panic!("timeout")
    };
    wait(&mut p);
    assert_eq!(p.nav.item.as_ref().unwrap().attempt, 2);
    assert!(p.return_report.is_some());
    fs::write(&path, "{}").unwrap();
    p.request_page(0, false);
    wait(&mut p);
    assert!(p.pages.invalid && p.nav.item.is_none() && p.integrity.is_none());
    assert!(p.pages.coverage(Some(&path)).is_null());
}
