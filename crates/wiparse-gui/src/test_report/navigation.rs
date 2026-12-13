use super::*;
use crate::test_tool::ReportLink;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use wiparse_core::project::{artifact_path, checked_child, project_dir, read_run, test_dir};

type Key = (String, String);
struct Snapshot {
    project: String,
    root: PathBuf,
    revision: u64,
    epoch: u64,
    plugins: Vec<PluginMeta>,
    data: Result<(Vec<ProjectDoc>, IndexedProject), String>,
}
#[derive(Default)]
pub(super) struct Item {
    pub id: String,
    pub attempt: u64,
    pub execution: String,
    pub product: String,
    pub validation: String,
}
impl Item {
    pub fn read(value: &serde_json::Value, run: &str, test: &str, project: &str) -> Option<Self> {
        if run.is_empty()
            || value["run_id"] != run
            || value["scope"]["test_id"] != test
            || value["scope"]["project_id"] != project
        {
            return None;
        }
        let field = |key: &str| {
            value[key]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(128)
                .collect::<String>()
        };
        let id = field("item_id");
        if id.is_empty() {
            return None;
        }
        Some(Self {
            id,
            attempt: value["attempt"].as_u64()?,
            execution: field("execution_status"),
            product: field("product_verdict"),
            validation: field("validation_verdict"),
        })
    }
}
#[derive(Default)]
pub(super) struct Navigation {
    rx: Option<Receiver<Snapshot>>,
    pub(super) error: String,
    pub(super) item: Option<Item>,
    pub(super) active: Option<Key>,
    pub(super) retry: Option<ReportLink>,
    pub(super) historic: bool,
    pub(super) back_to_run: bool,
    pub(super) locating: bool,
    pub(super) tree: super::tree::Tree,
    pub(super) locked: bool,
    pub(super) drawer: bool,
    pub(super) current_digest: Option<String>,
}
impl Navigation {
    pub(super) fn reset(&mut self) {
        // Keep the outstanding receiver: a slow old disk must not spawn a
        // second full scan. Its reply is discarded by root/revision/epoch.
        *self = Self {
            rx: self.rx.take(),
            locked: self.locked,
            ..Default::default()
        };
    }
    pub(super) fn scanning(&self) -> bool {
        self.rx.is_some()
    }
}

fn fetch(
    root: &Path,
    id: &str,
    plugins: &[PluginMeta],
) -> Result<(Vec<ProjectDoc>, IndexedProject), String> {
    let projects = root.join("projects");
    if !root.is_dir() {
        return Err("REPORT.DATA_ROOT_UNAVAILABLE".into());
    }
    for dir in [
        projects,
        project_dir(root, id),
        project_dir(root, id).join("tests"),
    ] {
        match dir.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.to_string()),
            Ok(_) if !checked_child(root, &dir) => return Err("REPORT.UNSAFE_PROJECT".into()),
            _ => {
                fs::read_dir(&dir).map_err(|e| e.to_string())?;
            }
        }
    }
    let mut list = list_projects(root);
    if !list.iter().any(|p| p.id == id) {
        list.push(ProjectDoc::new(id, None));
    }
    let doc = list.iter().find(|p| p.id == id).unwrap();
    let index = index_project(root, doc, plugins);
    Ok((list, index))
}

impl TestReportPanel {
    pub(crate) fn sync_context(&mut self, root: &Path, id: &str) -> bool {
        let changed =
            self.project_root.as_deref().is_some_and(|old| old != root) || self.project_id != id;
        if changed {
            self.clear_context(id.to_owned());
        }
        if self.project_root.as_deref() != Some(root) {
            self.project_root = Some(root.to_owned());
            self.index_dirty = true;
        }
        changed
    }
    pub(super) fn refresh_background(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        plugins: &[PluginMeta],
        running: bool,
        epoch: u64,
    ) {
        if self.seen_hub_epoch != epoch {
            self.seen_hub_epoch = epoch;
            self.index_dirty = true;
        }
        if let Some(rx) = &self.nav.rx {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(120));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.nav.rx = None;
                    self.nav.error = "REPORT.SCAN_INTERRUPTED".into();
                    self.last_index_at = Some(Instant::now());
                }
                Ok(result) => {
                    self.nav.rx = None;
                    if result.root == root
                        && result.epoch == epoch
                        && result.project == self.project_id
                        && result.revision == self.open_revision
                        && result.plugins == plugins
                    {
                        match result.data {
                            Ok((projects, index)) => {
                                let again = self.index_dirty;
                                self.commit_prepared_index(
                                    &result.project,
                                    result.revision,
                                    result.root,
                                    index,
                                );
                                self.projects = projects;
                                self.nav.error.clear();
                                self.index_dirty = again;
                                self.recheck_active();
                            }
                            Err(e) => {
                                self.nav.error = e;
                                self.last_index_at = Some(Instant::now());
                            }
                        }
                    } else {
                        self.index_dirty = true;
                    }
                }
            }
        }
        let interval = Duration::from_millis(if running { 800 } else { 2500 });
        if !self.index_dirty && self.last_index_at.is_some_and(|t| t.elapsed() < interval) {
            ctx.request_repaint_after(
                interval.saturating_sub(self.last_index_at.unwrap().elapsed()),
            );
            return;
        }
        self.index_dirty = false;
        let (tx, rx) = mpsc::sync_channel(1);
        let (project, root, revision, plugins, ctx) = (
            self.project_id.clone(),
            root.to_owned(),
            self.open_revision,
            plugins.to_vec(),
            ctx.clone(),
        );
        let worker = std::thread::Builder::new()
            .name("report-index".into())
            .spawn(move || {
                let data = fetch(&root, &project, &plugins);
                let _ = tx.send(Snapshot {
                    project,
                    root,
                    revision,
                    epoch,
                    plugins,
                    data,
                });
                ctx.request_repaint();
            });
        if let Err(e) = worker {
            self.nav.error = e.to_string();
            self.last_index_at = Some(Instant::now());
        } else {
            self.nav.rx = Some(rx);
        }
    }
    fn recheck_active(&mut self) {
        if self.nav.active.is_none() {
            if self.selected.as_deref().is_some_and(|p| !self.allowed(p)) {
                self.fail_open("REPORT.FILE_MOVED", Lang::Zh);
            }
            return;
        }
        let bad = match self.active_result() {
            None => true,
            Some(r) => {
                self.nav
                    .current_digest
                    .as_ref()
                    .is_some_and(|v| *v != r.info.digest)
                    || self.selected.as_deref().is_some_and(|p| !self.allowed(p))
            }
        };
        if bad {
            self.nav.item = None;
            self.nav.active = None;
            self.nav.current_digest = None;
            self.nav.back_to_run = false;
            self.image_textures.clear();
            self.commit_empty_run(
                "REPORT.CHANGED".into(),
                "记录已变化或文件已移走，请重新选择。 / Record changed or moved. Select again."
                    .into(),
            );
        }
    }
    pub(super) fn allowed(&self, path: &Path) -> bool {
        self.project_root
            .as_deref()
            .is_none_or(|root| path.is_file() && path_in_project_jail(root, &self.project_id, path))
    }
    pub(super) fn bind_manual(&mut self, path: &Path) {
        self.nav.item = None;
        self.nav.retry = None;
        self.nav.historic = false;
        self.nav.drawer = false;
        self.nav.back_to_run = false;
        self.return_report = None;
        self.nav.active = self.index.tests.iter().find_map(|t| {
            t.results
                .iter()
                .find(|r| {
                    r.groups
                        .iter()
                        .flat_map(|g| &g.files)
                        .any(|f| f.path == path)
                })
                .map(|r| (t.id.clone(), r.stamp.clone()))
        });
        self.nav.current_digest = None;
        self.nav.current_digest = self.active_result().map(|r| r.info.digest.clone());
        self.nav.locating = self.nav.active.is_some();
    }
    pub(super) fn active_result(&self) -> Option<&IndexedResult> {
        let (test, stamp) = self.nav.active.as_ref()?;
        let runs = &self.index.tests.iter().find(|t| t.id == *test)?.results;
        let pos = runs.binary_search_by(|r| stamp.cmp(&r.stamp)).ok()?;
        let run = &runs[pos];
        self.nav
            .current_digest
            .as_ref()
            .is_none_or(|d| *d == run.info.digest)
            .then_some(run)
    }
    pub(super) fn run_path(&self) -> Option<PathBuf> {
        let (test, stamp) = self.nav.active.as_ref()?;
        Some(
            test_dir(self.project_root.as_ref()?, &self.project_id, test)
                .join("runs")
                .join(stamp),
        )
    }
    pub(super) fn select_run(
        &mut self,
        test: String,
        stamp: String,
        report: Option<PathBuf>,
        lang: Lang,
    ) {
        self.nav.item = None;
        self.nav.drawer = false;
        self.nav.active = Some((test, stamp.clone()));
        self.nav.historic = false;
        self.nav.retry = None;
        self.nav.current_digest = None;
        self.nav.current_digest = self.active_result().map(|r| r.info.digest.clone());
        self.nav.back_to_run = false;
        self.return_report = None;
        if let Some(p) = report {
            self.open_report(p, lang);
        } else {
            self.nav.drawer = true;
            self.commit_empty_run(
                stamp,
                if lang == Lang::Zh {
                    "尚无 Markdown 正文，可在证据区查看本次文件。"
                } else {
                    "No Markdown report. Inspect available run evidence."
                }
                .into(),
            );
        }
    }
    pub(super) fn fail_open(&mut self, reason: &str, lang: Lang) {
        self.image_textures.clear();
        self.nav.item = None;
        self.nav.active = None;
        self.nav.back_to_run = false;
        self.nav.current_digest = None;
        let hint = if lang == Lang::Zh {
            "无法确认目标文件。请核对工程、路径和写入状态后重试。"
        } else {
            "Cannot confirm this file. Check project, path and write status, then retry."
        };
        self.commit_empty_run(
            if lang == Lang::Zh {
                "无法打开结果"
            } else {
                "Result unavailable"
            }
            .into(),
            format!("{hint}\n{reason}"),
        );
    }
    pub(crate) fn follow(
        &mut self,
        request: ReportLink,
        root: &Path,
        project: &str,
        lang: Lang,
    ) -> ReportAction {
        self.nav.item = None;
        self.sync_context(root, project);
        self.nav.retry = None;
        self.nav.drawer = false;
        self.nav.historic = false;
        self.nav.back_to_run = false;
        self.return_report = None;
        self.image_textures.clear();
        let mut action = ReportAction::None;
        match verify(&request, root, project) {
            Err(e) => {
                if request.project == project && request.root == root {
                    self.nav.retry = Some(request);
                }
                self.fail_open(&e, lang);
            }
            Ok(target) => {
                self.nav.tree = Default::default();
                self.nav.locating = true;
                self.index_dirty = true;
                self.nav.active = Some((request.test.clone(), request.stamp.clone()));
                self.nav.current_digest = target.digest;
                self.nav.historic = target.historical;
                if let Some(file) = target.file {
                    self.apply_open(file, ArtifactView::External, false, lang, &mut action);
                    if self.selected.as_ref().is_some_and(|p| !is_markdown(p)) {
                        self.nav.item = target.item;
                        self.return_report = target.report;
                        self.nav.back_to_run = self.return_report.is_none();
                    }
                } else {
                    self.nav.drawer = true;
                    self.commit_empty_run(request.stamp.clone(),if lang==Lang::Zh{"本次回执已找到，未登记可用的 Markdown 正文。请查看证据或重试。"}else{"Run receipt located. No listed Markdown file available. Inspect evidence or retry."}.into());
                    self.nav.retry = Some(request);
                }
            }
        }
        action
    }
}
pub(super) struct Target {
    pub file: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub digest: Option<String>,
    pub historical: bool,
    pub item: Option<Item>,
}
pub(super) fn verify(q: &ReportLink, root: &Path, id: &str) -> Result<Target, String> {
    if q.root != root || q.project != id {
        return Err("REPORT.CONTEXT_CHANGED".into());
    }
    if !wiparse_core::project::is_valid_id(&q.test) || !wiparse_core::project::is_valid_id(&q.stamp)
    {
        return Err("REPORT.BAD_REFERENCE".into());
    }
    let dir = test_dir(root, id, &q.test).join("runs").join(&q.stamp);
    if !path_in_project_jail(root, id, &dir) {
        return Err("REPORT.RUN_MISSING_OR_UNSAFE".into());
    }
    let doc = read_run(&dir);
    let digest = doc
        .as_ref()
        .ok()
        .map(|v| wiparse_core::update::hex_sha256(v.to_string().as_bytes()));
    let value = doc.as_ref().ok();
    let valid = value.is_some_and(|v| {
        v["schema"] == "wiparse.run/v1"
            && v["project"] == id
            && v["stamp"] == q.stamp
            && v["plugin"] == q.plugin
            && v["lifecycle"] == "run"
            && (v["test_id"].is_null() || v["test_id"] == q.test)
    });
    let mut item = None;
    let mut historical = q.historical;
    let mut file = None;
    if let Some(host) = &q.host {
        if !valid
            || value.is_none_or(|v| v["host_run_id"] != *host)
            || uuid::Uuid::parse_str(host).is_err()
        {
            return Err("REPORT.RECEIPT_MISSING_OR_REPLACED".into());
        }
    } else {
        let reference = q.reference.as_deref().ok_or("REPORT.BAD_REFERENCE")?;
        let prefix = format!("tests/{}/runs/{}/", q.test, q.stamp);
        let tail = reference.strip_prefix(&prefix).ok_or("REPORT.WRONG_RUN")?;
        if tail.contains([':', '\\', '\0', '\n', '\r'])
            || tail.split('/').any(|c| matches!(c, "" | "." | ".."))
        {
            return Err("REPORT.BAD_REFERENCE".into());
        }
        let path = dir.join(tail);
        if !checked_child(&dir, &path) || !path.is_file() {
            return Err("REPORT.EVIDENCE_MISSING_OR_UNSAFE".into());
        }
        if !valid || q.matrix_run.is_empty() || value.is_none_or(|v| v["run_id"] != q.matrix_run) {
            historical = true;
        }
        if value.is_some_and(|v| {
            (!v["run_id"].is_null() && !q.matrix_run.is_empty() && v["run_id"] != q.matrix_run)
                || (!v["plugin"].is_null() && v["plugin"] != q.plugin)
                || (!v["stamp"].is_null() && v["stamp"] != q.stamp)
                || (!v["project"].is_null() && v["project"] != id)
                || (!v["test_id"].is_null() && v["test_id"] != q.test)
        }) {
            return Err("REPORT.MATRIX_RECEIPT_CHANGED".into());
        }
        if let Some((source, hash)) = &q.result_guard {
            use std::io::Read;
            let relative = source.strip_prefix(&prefix).ok_or("REPORT.WRONG_RUN")?;
            if relative.contains([':', '\\', '\0', '\n', '\r'])
                || relative.split('/').any(|c| matches!(c, "" | "." | ".."))
            {
                return Err("REPORT.BAD_REFERENCE".into());
            }
            let check = dir.join(relative);
            let mut bytes = Vec::new();
            if !checked_child(&dir, &check)
                || !check.is_file()
                || !path.starts_with(check.parent().unwrap_or(&dir))
                || fs::File::open(&check)
                    .and_then(|f| f.take(524289).read_to_end(&mut bytes))
                    .is_err()
                || bytes.len() > 524288
                || wiparse_core::update::hex_sha256(&bytes) != *hash
            {
                return Err("REPORT.RESULT_REPLACED".into());
            }
            if !historical {
                item =
                    serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
                        .ok()
                        .and_then(|v| Item::read(&v, &q.matrix_run, &q.test, id));
                if item.is_none() {
                    historical = true;
                }
            }
        } else {
            historical = true;
        }
        file = Some(path);
    }
    let report = if valid {
        let mut paths = value.unwrap()["artifacts"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| artifact_path(&dir, item))
            .filter(|p| is_markdown(p))
            .collect::<Vec<_>>();
        paths.sort_by_key(|p| {
            (
                !p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with("summary.md"),
                p.clone(),
            )
        });
        paths.into_iter().next()
    } else {
        None
    };
    if q.host.is_some() {
        file = report.clone();
    }
    Ok(Target {
        file,
        report,
        digest,
        historical,
        item,
    })
}
