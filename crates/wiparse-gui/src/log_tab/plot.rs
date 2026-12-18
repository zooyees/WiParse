//! Immutable input of the active tab, in the same coordinate system as the line gutter.
use super::*;
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) enum Scope {
    #[default]
    All,
    Selection,
    Search,
    Range,
}
pub(crate) struct Rows {
    pub first: usize,
    pub end: usize,
    hits: Option<Vec<usize>>,
}
impl Rows {
    pub fn len(&self) -> usize {
        self.hits.as_ref().map_or(self.end - self.first, Vec::len)
    }
    pub fn at(&self, x: usize) -> Option<usize> {
        if let Some(v) = &self.hits {
            v.get(x).copied()
        } else {
            (x < self.len()).then(|| self.first + x)
        }
    }
    pub fn index(&self, row: usize) -> Option<usize> {
        if let Some(v) = &self.hits {
            v.binary_search(&row).ok()
        } else {
            (self.first..self.end)
                .contains(&row)
                .then(|| row - self.first)
        }
    }
}
pub(crate) struct Input {
    pub store: Arc<dyn LogStore>,
    pub base: usize,
    pub rows: Rows,
}
impl LogTabPage {
    #[cfg(test)]
    pub(crate) fn resume_fixture(&mut self) {
        self.panes[0].resume_tail = true;
    }
    pub(crate) fn plot_key(&self) -> (u64, usize) {
        (
            self.view_id,
            self.panes[self.selected_pane]
                .history
                .as_ref()
                .map_or(0, |h| Arc::as_ptr(h) as usize),
        )
    }
    pub(crate) fn plot_bounds(&self) -> (usize, usize) {
        if let Some(h) = &self.panes[self.selected_pane].history {
            (h.base, h.base + h.line_count())
        } else {
            (self.dropped(), self.dropped() + self.line_count())
        }
    }
    /// Accept absolute physical rows only. The paused snapshot may have a
    /// completely different base and length than the current live ring.
    pub(crate) fn reveal_plot_row(&mut self, absolute: usize) -> bool {
        let (base, end) = self.plot_bounds();
        if self.loading || self.is_editing() || !(base..end).contains(&absolute) {
            return false;
        }
        let row = absolute - base;
        let pane = &mut self.panes[self.selected_pane];
        pane.resume_tail = false;
        pane.scroll_pinned = false;
        pane.scroll_to_master = Some(row);
        pane.scroll_hold_frames = 0;
        pane.highlight_master = Some(row);
        pane.parse_row = None;
        pane.parse_tip = None;
        pane.parse_hint.clear();
        pane.find_jump = None;
        let idx = pane.find_hits.partition_point(|hit| hit.row < row);
        pane.find_current = pane.find_hits.get(idx).filter(|hit| hit.row == row).map(|_| idx);
        if !pane.has_text_selection() {
            pane.clear_sel();
        }
        pane.link.evicted = 0;
        pane.search_selection.link.reveal = pane.show_search.then_some(absolute);
        self.auto_scroll = false;
        true
    }

    pub(crate) fn resume_plot_follow(&mut self) {
        if self.live && !self.auto_scroll && self.panes[self.selected_pane].history.is_none() {
            self.auto_scroll = true;
            let pane = &mut self.panes[self.selected_pane];
            pane.resume_tail = true;
            pane.search_selection.link.reveal = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn revealed_row(&self) -> Option<usize> {
        let pane = &self.panes[self.selected_pane];
        pane.highlight_master.map(|r| r + self.plot_bounds().0)
    }

    pub(crate) fn plot_rows(
        &self,
        scope: Scope,
        range: (usize, usize),
        zh: bool,
    ) -> Result<Rows, &'static str> {
        let p = &self.panes[self.selected_pane];
        let (base, end) = self.plot_bounds();
        let err = |a: &'static str, b: &'static str| if zh { a } else { b };
        if self.loading || self.is_editing() {
            return Err(err(
                "请等待加载或退出编辑",
                "Wait for indexing or exit edit mode",
            ));
        }
        if base == end {
            return Err(err("当前标签暂无数据", "This tab is empty"));
        }
        let all = Rows {
            first: base,
            end,
            hits: None,
        };
        let span = |a: Option<TextCaret>, b: Option<TextCaret>| {
            let (a, b) = (a?, b?);
            if a == b {
                return None;
            }
            let (lo, hi) = if a.row <= b.row { (a, b) } else { (b, a) };
            Some(lo.row..=hi.row - usize::from(hi.row > lo.row && hi.col == 0))
        };
        let invalid = err(
            "行号无效或已淘汰，请重新选择",
            "Invalid or evicted rows. Select again.",
        );
        let hits = |indices: std::ops::RangeInclusive<usize>| {
            if (self.filter_dirty && p.history.is_none())
                || p.filter_busy
                || p.filter_apply_at.is_some()
                || p.filter_applied.trim() != p.filter_draft.trim()
                || p.filter_applied.trim().is_empty()
                || p.search_map.is_empty()
            {
                return Err(err(
                    "请先完成搜索并列出结果",
                    "Run a search and list the matches first",
                ));
            }
            if p.find_truncated && scope == Scope::Search {
                return Err(err(
                    "搜索结果已截断，请缩小搜索范围",
                    "Truncated matches. Narrow your search.",
                ));
            }
            let data = p.search_map.get(indices).ok_or(invalid)?;
            if data.is_empty() || data[data.len() - 1] >= end - base {
                return Err(invalid);
            }
            Ok(Rows {
                first: base + data[0],
                end: base + data[data.len() - 1] + 1,
                hits: Some(data.iter().map(|i| base + i).collect()),
            })
        };
        match scope {
            Scope::All => Ok(all),
            Scope::Search => hits(0..=p.search_map.len().saturating_sub(1)),
            Scope::Range if range.0 > base && range.0 <= range.1 && range.1 <= end => Ok(Rows {
                first: range.0 - 1,
                end: range.1,
                hits: None,
            }),
            Scope::Range => Err(invalid),
            Scope::Selection => {
                if p.show_search {
                    if let Some(rows) = span(p.search_selection.anchor, p.search_selection.focus) {
                        return hits(rows);
                    }
                }
                let range = span(p.sel_anchor, p.sel_focus)
                    .ok_or(err("请先在日志中拖选文本", "Select text in the log first"))?;
                if *range.end() >= end - base {
                    return Err(invalid);
                }
                Ok(Rows {
                    first: base + range.start(),
                    end: base + range.end() + 1,
                    hits: None,
                })
            }
        }
    }
    pub(crate) fn plot_tail(&self, next: usize) -> Option<Input> {
        let (base, end) = self.plot_bounds();
        if next < base || next >= end {
            return None;
        }
        let lines = self.shared_slice(next - base, 2048);
        let rows = Rows {
            first: next,
            end: next + lines.len(),
            hits: None,
        };
        Some(Input {
            store: Arc::new(HistoryStore {
                base: next,
                lines,
                max_chars: 0,
            }),
            base: next,
            rows,
        })
    }
    pub(crate) fn plot_input(&self, rows: Rows) -> Option<Input> {
        let base = self.plot_bounds().0;
        let store: Arc<dyn LogStore> = if let Some(h) = &self.panes[self.selected_pane].history {
            h.clone()
        } else {
            match &self.backend {
                TabBackend::File(f) => f.clone(),
                TabBackend::Live(s) => Arc::new(HistoryStore::capture(s)),
                TabBackend::Pending => return None,
            }
        };
        Some(Input { store, base, rows })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plot_original_coordinates() {
        let mut p = LogTabPage::live_tab(Lang::Zh);
        p.append_lines((0..MAX_LIVE_LINES + 7).map(|i| format!("P={i}")), true);
        let mut h = match &p.backend {
            TabBackend::Live(s) => HistoryStore::capture(s),
            _ => unreachable!(),
        };
        h.base = p.dropped();
        p.panes[0].history = Some(Arc::new(h));
        p.append_lines((0..MAX_LIVE_LINES).map(|_| "P=0".to_owned()), true);
        p.panes[0].sel_anchor = Some(TextCaret { row: 4, col: 0 });
        p.panes[0].sel_focus = Some(TextCaret { row: 1, col: 1 });
        let rows = p.plot_rows(Scope::Selection, (0, 0), true).unwrap();
        assert_eq!((rows.first, rows.end), (8, 11));
        let input = p.plot_input(rows).unwrap();
        assert_eq!(&*input.store.line_at(1).unwrap(), "P=8");
        assert!(p.plot_rows(Scope::Range, (7, 9), true).is_err());
        assert_eq!(p.plot_rows(Scope::Range, (8, 8), true).unwrap().len(), 1);
        let pane = &mut p.panes[0];
        pane.filter_applied = "P".into();
        pane.filter_draft = "P".into();
        pane.search_map = vec![0, 3, 13];
        pane.show_search = true;
        let rows = p.plot_rows(Scope::Search, (0, 0), true).unwrap();
        assert_eq!(
            (rows.at(1), rows.index(8), rows.index(20)),
            (Some(10), None, Some(2))
        );
        assert!(p.reveal_plot_row(rows.at(1).unwrap()));
        assert_eq!(p.panes[0].scroll_to_master, Some(3));
        assert_eq!(p.panes[0].highlight_master, Some(3));
        assert_eq!(p.panes[0].search_selection.link.reveal, Some(10));
        assert!(p.panes[0].has_text_selection());
        assert!(!p.reveal_plot_row(6));
        assert!(!p.reveal_plot_row(7 + MAX_LIVE_LINES));
        assert_eq!(p.revealed_row(), Some(10));
        p.panes[0].find_truncated = true;
        assert!(p.plot_rows(Scope::Search, (0, 0), true).is_err());
        p.panes[0].search_selection.anchor = Some(TextCaret { row: 1, col: 0 });
        p.panes[0].search_selection.focus = Some(TextCaret { row: 2, col: 2 });
        assert_eq!(
            p.plot_rows(Scope::Selection, (0, 0), true).unwrap().at(0),
            Some(10)
        );
    }
}
