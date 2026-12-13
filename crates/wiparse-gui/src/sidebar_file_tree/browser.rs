//! Serial and waveform file trees. Only expanded directories are read.
//! Virtual rows keep layout independent of the number of files in a folder.
use super::view::{self, Kind};
use crate::theme::Tokens;
use egui::Ui;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use wiparse_core::i18n::{tr, Lang};
#[cfg(test)]
use {
    egui::{pos2, vec2, Rect},
    view::{matches_path, HEIGHT, INDENT},
};

struct Entry {
    path: PathBuf,
    name: String,
    folder: bool,
}

#[derive(Default)]
struct Listing {
    entries: Vec<Entry>,
    files: usize,
    skipped: usize,
    physical: Option<PathBuf>,
    error: Option<String>,
    cycle: bool,
}

fn read_level(browser: Kind, path: &Path, parents: &[PathBuf], cancel: &AtomicBool) -> Listing {
    let mut list = Listing::default();
    // Without a depth cap, never descend through a link whose identity
    // cannot be established. Resolve paths only on the background thread.
    let physical = match path.canonicalize() {
        Ok(path) => path,
        Err(e) => {
            return Listing {
                error: Some(e.to_string()),
                ..Default::default()
            }
        }
    };
    if parents.contains(&physical) {
        list.cycle = true;
        return list;
    }
    list.physical = Some(physical);
    let items = match std::fs::read_dir(path) {
        Ok(it) => it,
        Err(err) => {
            list.error = Some(err.to_string());
            return list;
        }
    };
    for item in items {
        if cancel.load(Ordering::Relaxed) {
            return Listing::default();
        }
        let Ok(item) = item else {
            list.skipped += 1;
            continue;
        };
        let path = item.path();
        let kind = item.file_type().and_then(|kind| {
            if kind.is_symlink() {
                std::fs::metadata(&path).map(|m| m.file_type())
            } else {
                Ok(kind)
            }
        });
        let Ok(kind) = kind else {
            list.skipped += 1;
            continue;
        };
        if !kind.is_dir() {
            let accepted = match browser {
                Kind::Data=>crate::data_analysis::is_data_source_ext(&path),
                Kind::Extract=>matches!(path.extension().and_then(|v|v.to_str()),Some("wida"|"widalive")),
                Kind::Serial => path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("txt")),
                Kind::Waveform => crate::waveform_analysis::is_waveform_source_ext(&path),
            };
            if !kind.is_file() || !accepted {
                continue;
            }
            list.files += 1;
        }
        list.entries.push(Entry {
            path,
            name: item.file_name().to_string_lossy().into_owned(),
            folder: kind.is_dir(),
        });
    }
    list.entries
        .sort_by_cached_key(|e| (!e.folder, e.name.to_lowercase()));
    list
}

struct Job {
    path: PathBuf,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Listing>,
}

// Store a span, not an extra row per file. Only expanded folders break
// the contiguous listing of a directory.
struct Span {
    first: usize,
    depth: usize,
    path: PathBuf,
    start: Option<usize>, // None = status row
}
#[derive(Default)]
struct Index {
    spans: Vec<Span>,
    len: usize,
    depth: usize,
}
impl Index {
    fn push(&mut self, depth: usize, path: &Path, start: Option<usize>, len: usize) {
        if len == 0 {
            return;
        }
        self.spans.push(Span {
            first: self.len,
            depth,
            path: path.into(),
            start,
        });
        self.len += len;
        self.depth = self.depth.max(depth);
    }
}

pub(crate) struct Browser {
    kind: Kind,
    root: Option<PathBuf>,
    expanded: HashSet<PathBuf>,
    levels: HashMap<PathBuf, Listing>,
    index: Index,
    pending: VecDeque<PathBuf>,
    job: Option<Job>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Browser {
    pub(crate) fn new(kind: Kind) -> Self {
        Self {
            kind,
            root: None,
            expanded: HashSet::new(),
            levels: HashMap::new(),
            index: Index::default(),
            pending: VecDeque::new(),
            job: None,
        }
    }

    pub(crate) fn reset(&mut self, root: Option<PathBuf>) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        if self.root != root {
            self.expanded.clear();
        }
        self.root = root;
        self.levels.clear();
        self.rebuild();
    }

    // Iterative traversal. Expanding deep paths does not recurse on the UI stack.
    fn rebuild(&mut self) {
        self.index = Index::default();
        self.pending.clear();
        let Some(root) = self.root.as_deref() else {
            return;
        };
        // Resume a parent after each expanded subfolder. Skip its entire
        // sorted file suffix in one span, independent of the file count.
        let mut stack = vec![(root, 0, 0)];
        while let Some((path, depth, start)) = stack.pop() {
            let Some(level) = self.levels.get(path) else {
                self.index.push(depth, path, None, 1);
                self.pending.push_back(path.to_owned());
                continue;
            };
            if start == 0 && (level.entries.is_empty() || level.skipped > 0) {
                self.index.push(depth, path, None, 1);
            }
            let end = level.entries.len();
            let folders = end - level.files;
            if let Some(i) =
                (start..folders).find(|&i| self.expanded.contains(&level.entries[i].path))
            {
                self.index.push(depth, path, Some(start), i + 1 - start);
                if i + 1 < end {
                    stack.push((path, depth, i + 1));
                }
                stack.push((&level.entries[i].path, depth + 1, 0));
            } else {
                self.index.push(depth, path, Some(start), end - start);
            }
        }
    }

    fn row(&self, idx: usize, lang: Lang) -> (usize, view::Row<'_>) {
        let spans = &self.index.spans;
        let span = &spans[spans.partition_point(|s| s.first <= idx) - 1];
        let path = &span.path;
        let zh = lang == Lang::Zh;
        let row = if let Some(start) = span.start {
            let entry = &self.levels[path].entries[start + (idx - span.first)];
            view::Row::Item(view::Item {
                path: &entry.path,
                name: &entry.name,
                folder: entry.folder,
                open: entry.folder && self.expanded.contains(&entry.path),
                count: self
                    .levels
                    .get(&entry.path)
                    .filter(|l| l.files > 0 && l.skipped == 0)
                    .map(|l| l.files),
            })
        } else {
            let level = self.levels.get(path);
            let msg = match level {
                None => {
                    if zh {
                        "正在读取…"
                    } else {
                        "Loading…"
                    }
                }
                Some(l) if l.cycle => {
                    if zh {
                        "循环链接"
                    } else {
                        "Circular link"
                    }
                }
                Some(l) if l.error.is_some() => {
                    if zh {
                        "目录读取失败"
                    } else {
                        "Cannot read folder"
                    }
                }
                Some(l) if l.skipped > 0 => {
                    if zh {
                        "部分条目无法读取"
                    } else {
                        "Unreadable entries"
                    }
                }
                _ => match self.kind {
                    Kind::Data|Kind::Extract=>if zh{"无匹配文件"}else{"No matching files"},
                    Kind::Serial => {
                        if zh {
                            "无 TXT 日志"
                        } else {
                            "No TXT logs"
                        }
                    }
                    Kind::Waveform => {
                        if zh {
                            "无波形文件"
                        } else {
                            "No waveform files"
                        }
                    }
                },
            };
            view::Row::Status {
                path,
                msg,
                error: level.and_then(|l| l.error.as_deref()),
            }
        };
        (span.depth, row)
    }

    fn toggle(&mut self, path: PathBuf) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path);
        }
        self.rebuild();
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = self.job.take() {
            match job.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    self.job = Some(job);
                    return;
                }
                result if !job.cancel.load(Ordering::Relaxed) => {
                    let listing = result.unwrap_or_else(|err| Listing {
                        error: Some(err.to_string()),
                        ..Default::default()
                    });
                    self.levels.insert(job.path, listing);
                    self.rebuild();
                }
                _ => {}
            }
        }
        let Some(path) = self.pending.pop_front() else {
            return;
        };
        let parents: Vec<_> = path
            .ancestors()
            .skip(1)
            .filter_map(|p| self.levels.get(p)?.physical.clone())
            .collect();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let dir = path.clone();
        let repaint = ctx.clone();
        let kind = self.kind;
        match std::thread::Builder::new()
            .name("sidebar-directory".into())
            .spawn(move || {
                let _ = tx.send(read_level(kind, &dir, &parents, &flag));
                repaint.request_repaint();
            }) {
            Ok(_) => self.job = Some(Job { path, cancel, rx }),
            Err(err) => {
                self.levels.insert(
                    path,
                    Listing {
                        error: Some(err.to_string()),
                        ..Default::default()
                    },
                );
                self.rebuild();
                ctx.request_repaint();
            }
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        lang: Lang,
        active: Option<&str>,
    ) -> Option<PathBuf> {
        let Some(root) = self.root.clone() else {
            let key = match self.kind {
                Kind::Data|Kind::Extract=> "data.browser_hint",
                Kind::Serial => "log.browser_hint",
                Kind::Waveform => "wave.browser_hint",
            };
            ui.label(
                egui::RichText::new(tr(lang, key))
                    .size(12.)
                    .color(t.text_muted),
            );
            return None;
        };
        self.poll(ui.ctx());
        if self.job.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(300));
        }
        let tree = view::Tree {
            kind: self.kind,
            root: &root,
            active,
            len: self.index.len,
            max_depth: self.index.depth,
        };
        let (path, folder) = view::rows(ui, t, lang, tree, |idx| self.row(idx, lang))?;
        if folder {
            self.toggle(path);
            ui.ctx().request_repaint();
            None
        } else {
            Some(path)
        }
    }
}

#[cfg(test)]
mod tests;
