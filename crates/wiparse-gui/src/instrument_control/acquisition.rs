//! A panel-wide row budget, with connection-local immutable export snapshots.
use super::*;
type Chunk = Arc<VecDeque<Sample>>;
#[derive(Default, Clone)]
struct Stream {
    blocks: VecDeque<Chunk>,
    // Ordered indices into immutable complete blocks. Never use these for export.
    extrema:VecDeque<Arc<Vec<usize>>>,
    count: usize,
    revision: u64,
}
impl Stream {
    fn rows(&self) -> impl DoubleEndedIterator<Item = &Sample> {
        self.blocks.iter().flat_map(|b| b.iter())
    }
    fn push(&mut self, sample: Sample) {
        if self.blocks.back().is_none_or(|b| b.len() >= 512) {
            self.blocks.push_back(Arc::new(VecDeque::new()));
            self.extrema.push_back(Default::default());
        }
        Arc::make_mut(self.blocks.back_mut().unwrap()).push_back(sample);
        let b=self.blocks.back().unwrap();
        if b.len()==512{
            let mut keep=vec![];
            for start in (0..512).step_by(64){
                let mut by=HashMap::<(&str,&str),[usize;4]>::new();
                for i in start..start+64{
                    let row=&b[i];let Some(v)=row.value.filter(|v|v.is_finite())else{continue};
                    let indices=by.entry((&row.channel,&row.unit)).or_insert([i;4]);
                    if v<b[indices[1]].value.unwrap(){indices[1]=i}
                    if v>b[indices[2]].value.unwrap(){indices[2]=i}
                    indices[3]=i;
                }
                keep.extend(by.into_values().flatten());
            }
            keep.sort_unstable();keep.dedup();
            *self.extrema.back_mut().unwrap()=Arc::new(keep);
        }
        self.count += 1;
        self.revision += 1;
    }
    fn trim(&mut self) {
        let first = self.blocks.front_mut().unwrap();
        Arc::make_mut(first).pop_front();
        if first.is_empty() {
            self.blocks.pop_front();self.extrema.pop_front();
        }
        self.count -= 1;
        self.revision += 1;
    }
}
pub(super) struct History {
    limit: usize,
    order: VecDeque<u64>,
    sessions: HashMap<u64, Stream>,
    cache: VecDeque<((u64, u64, usize), Vec<(String, Vec<[f64; 2]>)>)>,
}
impl History {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            order: Default::default(),
            sessions: Default::default(),
            cache: Default::default(),
        }
    }
    pub(super) fn push(&mut self, id: u64, sample: Sample) {
        if self.order.len() == self.limit {
            let old = self.order.pop_front().unwrap();
            let stream = self.sessions.get_mut(&old).unwrap();
            stream.trim();
            if stream.count == 0 {
                self.sessions.remove(&old);
                self.cache.retain(|(k,_)|k.0!=old);
            }
        }
        self.order.push_back(id);
        self.sessions.entry(id).or_default().push(sample);
    }
    pub(super) fn clear(&mut self, id: u64) {
        self.sessions.remove(&id);
        self.order.retain(|&i| i != id);
        self.cache.retain(|(k,_)|k.0!=id);
    }
    pub(super) fn last(&self, id: u64) -> Option<&Sample> {
        self.sessions.get(&id)?.rows().next_back()
    }
    #[cfg(test)]
    pub(super) fn all_rows(&self) -> impl Iterator<Item = &Sample> {
        self.sessions.values().flat_map(|s| s.rows())
    }
    pub(super) fn count(&self, id: u64) -> usize {
        self.sessions.get(&id).map_or(0, |s| s.count)
    }
    pub(super) fn series(&mut self, id: u64, width: usize) -> &[(String, Vec<[f64; 2]>)] {
        let Some(stream) = self.sessions.get(&id) else {
            return &[];
        };
        let width = width.clamp(1, 4096);
        let width=if width>=128{width/16*16}else{width};
        let key = (id, stream.revision, width);
        if let Some(idx)=self.cache.iter().position(|(k,_)|*k==key){return &self.cache[idx].1;}
        {
            let mut series = std::collections::BTreeMap::<(&str, &str), Vec<[f64; 2]>>::new();
            let mut first = None;
            for (block,indices) in stream.blocks.iter().zip(&stream.extrema){
                let compact=block.len()==512 && stream.count>width*64;
                for i in 0..if compact{indices.len()}else{block.len()} {
                let row=&block[if compact{indices[i]}else{i}];
                if let Some(y) = row.value.filter(|v| v.is_finite()) {
                    let ms = row.timestamp.timestamp_millis();
                    let x = (ms - *first.get_or_insert(ms)) as f64 / 1000.;
                    series
                        .entry((&row.channel, &row.unit))
                        .or_default()
                        .push([x, y]);
                }
            }
             }
            self.cache.retain(|(k,_)|k.0!=id);
            if self.cache.len()>=8{self.cache.pop_front();}
            self.cache.push_back((
                key,
                series
                    .into_iter()
                    .map(|((name, unit), values)| {
                        (format!("{name} · {unit}"), envelope(values, width))
                    })
                    .collect(),
            ));
        }
        &self.cache.back().unwrap().1
    }
}
fn envelope(v: Vec<[f64; 2]>, width: usize) -> Vec<[f64; 2]> {
    if v.len() <= 2 * width + 2 {
        return v;
    }
    let mut result = Vec::with_capacity(2 * width + 2);
    result.push(v[0]);
    for span in v[1..v.len() - 1].chunks((v.len() - 2).div_ceil(width)) {
        let (mut low, mut high) = (0, 0);
        for j in 1..span.len() {
            if span[j][1] < span[low][1] {
                low = j;
            }
            if span[j][1] > span[high][1] {
                high = j;
            }
        }
        result.push(span[low.min(high)]);
        if low != high {
            result.push(span[low.max(high)]);
        }
    }
    result.push(*v.last().unwrap());
    result
}
type ExportResult = Result<Option<PathBuf>, String>;
#[derive(Default)]
pub(super) struct Export {
    current: Option<(String, Receiver<ExportResult>)>,
    pub(super) note: String,
}
impl Export {
    pub(super) fn busy(&self) -> bool {
        self.current.is_some()
    }
    pub(super) fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        let (info, rx) = self.current.as_ref()?;
        let result = match rx.try_recv() {
            Ok(Ok(Some(path))) => format!("CSV 已保存 / Saved · {}", path.display()),
            Ok(Ok(None)) => "CSV 已取消 / Cancelled".into(),
            Ok(Err(e)) => format!("CSV 失败 / Failed · {e}"),
            Err(crossbeam_channel::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return None;
            }
            Err(_) => "CSV 线程退出，请核对文件 / Export worker lost, check file".into(),
        };
        self.note = format!("{result} · {info}");
        self.current = None;
        Some(self.note.clone())
    }
    pub(super) fn start(&mut self, history: &History, id: u64, dir: PathBuf) {
        self.start_with(history, id, move |name| {
            rfd::FileDialog::new()
                .set_directory(dir)
                .set_file_name(name)
                .add_filter("CSV", &["csv"])
                .save_file()
        });
    }
    fn start_with(
        &mut self,
        history: &History,
        id: u64,
        choose: impl FnOnce(String) -> Option<PathBuf> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let Some(rows) = history.sessions.get(&id).cloned() else {
            return;
        };
        let first = rows.rows().next().unwrap();
        let last = rows.rows().next_back().unwrap();
        let info = format!(
            "#{} · {} · {} rows · {} – {}",
            id,
            first.resource,
            rows.count,
            first.timestamp.format("%F %T%.3f"),
            last.timestamp.format("%F %T%.3f")
        );
        let (tx, rx) = crossbeam_channel::bounded(1);
        let started = thread::Builder::new()
            .name("instrument-csv".into())
            .spawn(move || {
                let name = format!(
                    "instrument_{}_{}.csv",
                    id,
                    Local::now().format("%Y%m%d_%H%M%S")
                );
                let path = choose(name);
                let result = path
                    .map(|p| {
                        export_csv(&p, rows.rows().cloned())
                            .map(|_| p)
                            .map_err(|e| e.to_string())
                    })
                    .transpose();
                let _ = tx.send(result);
            });
        match started {
            Ok(_) => {
                self.note = format!("正在导出 / Exporting · {info}");
                self.current = Some((info, rx));
            }
            Err(e) => self.note = format!("CSV · {e}"),
        }
    }
}
impl InstrumentControlPanel {
    pub(super) fn export_history_ui(&mut self, ui: &mut egui::Ui, lang: Lang) {
        let free=self.samples.limit.saturating_sub(self.samples.order.len());
        if self.samples.order.len()>0{
            let hint=if lang==Lang::Zh{"历史剩余行数 · 满后淘汰最早样本"}else{"History rows left · oldest samples evicted at capacity"};
            ui.colored_label(if free<self.samples.limit/10{ui.visuals().warn_fg_color}else{ui.visuals().weak_text_color()},format!("{hint} {free} / {}",self.samples.limit));
        }
        let mut ids: Vec<_> = self
            .samples
            .sessions
            .keys()
            .copied()
            .filter(|id| !self.devices.iter().any(|d| d.id == *id))
            .collect();
        ids.sort_unstable();
        if !ids.is_empty() {
            let expanded = ui.collapsing(
                format!(
                    "{} · {}",
                    text(
                        lang,
                        "已断开会话 · 缓存内可导出",
                        "Disconnected · retained in memory"
                    ),
                    ids.len()
                ),
                |ui| {
                    for id in ids.into_iter().rev() {
                        ui.horizontal_wrapped(|ui| {
                            let csv = ui.add_enabled(!self.export.busy(), egui::Button::new("CSV"));
                            #[cfg(test)]
                            if csv.enabled() {
                                ui.ctx().data_mut(|d| {
                                    d.insert_temp(egui::Id::new("audit.exportable"), id)
                                });
                            }
                            if csv.clicked() {
                                self.export.start(&self.samples, id, self.save_dir.clone());
                            }
                            let last = self.samples.last(id).unwrap();
                            ui.label(format!(
                                "#{id} · {} · {} · {} {}",
                                last.resource,
                                last.timestamp.format("%F %T"),
                                self.samples.count(id),
                                text(lang, "行", "rows")
                            ));
                        });
                    }
                },
            );
            #[cfg(test)]
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    egui::Id::new("audit.history"),
                    expanded.header_response.rect,
                )
            });
            #[cfg(not(test))]
            let _ = expanded;
        }
        if !self.export.note.is_empty() {
            ui.add(egui::Label::new(&self.export.note).truncate())
                .on_hover_text(&self.export.note);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_snapshot_retry_after_failure_or_cancel() {
        let mut export = Export::default();
        let mut h = History::new(100);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("history.csv");
        h.push(1, Sample::value("DEMO::B", "V", 5., "V"));
        for (path, expected) in [
            (None, "Cancelled"),
            (Some(dir.path().to_path_buf()), "Failed"),
            (Some(dest.clone()), "Saved"),
        ] {
            export.start_with(&h, 1, move |_| path);
            assert!(export.busy());
            export.start_with(&h, 1, |_| panic!("duplicate export"));
            let deadline = Instant::now() + Duration::from_secs(3);
            while export.busy() {
                assert!(Instant::now() < deadline);
                export.poll(&Default::default());
                thread::sleep(Duration::from_millis(3));
            }
            assert!(export.note.contains(expected), "{}", export.note);
            assert_eq!(h.count(1), 1);
            println!("export {expected} · retained {}", h.count(1));
        }
        assert!(std::fs::read_to_string(dest)
            .unwrap()
            .contains("DEMO::B,V,5,V,ok"));
    }
    #[test]
    fn cancel_and_worker_loss_release_export_slot() {
        let mut e = Export::default();
        for cancel in [true, false] {
            let (tx, rx) = crossbeam_channel::bounded(1);
            e.current = Some(("fixture".into(), rx));
            if cancel {
                tx.send(Ok(None)).unwrap();
            }
            drop(tx);
            assert!(e.poll(&Default::default()).unwrap().contains(if cancel {
                "Cancelled"
            } else {
                "worker lost"
            }));
            assert!(!e.busy());
        }
    }
    #[test]
    fn global_alternating_sessions(){
        let mut h=History::new(100000);
        for i in 0..100000{h.push(1+i%2,Sample::value("A","CH1",if i==8900{-11.}else if i==8902{99.}else{3.},"V"));}
        let mut elapsed=Vec::new();
        for i in 0..128{
            h.push(1+i%2,Sample::value("B","CH1",2.,"V"));
            let now=Instant::now();
            let v=&h.series(1,640+i as usize%8)[0].1;
            assert!(v.iter().position(|p|p[1]==-11.).unwrap()<v.iter().position(|p|p[1]==99.).unwrap());
            assert_eq!(h.series(2,640).len(),1);elapsed.push(now.elapsed().as_micros());
        }
        elapsed.sort();println!("100k alternate append two sessions p50_us={} p95_us={}",elapsed[64],elapsed[121]);
    }
    #[test]
    fn bounded_trend_and_full_export() {
        let mut h = History::new(100_000);
        let start = Instant::now();
        for n in 0..100_000 {
            let v = match n {
                3456 => -100.,
                3457 => 300.,
                _ => 1.,
            };
            h.push(7, Sample::value("same", "CH1", v, "V"));
        }
        let ingest = start.elapsed();
        let snapshot = h.sessions[&7].clone();
        let start = Instant::now();
        let v = &h.series(7, 640)[0].1;
        let build = start.elapsed();
        assert!(v.iter().any(|p| p[1] == 300.) && v.iter().any(|p| p[1] == -100.));
        let len = v.len();
        assert!(len <= 1282);
        let start = Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(h.series(7, 640));
        }
        let cached = start.elapsed();
        h.push(7, Sample::value("same", "CH1", 3., "mV"));
        assert_eq!(h.series(7, 640).len(), 2);
        h.clear(7);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("raw.csv");
        let start = Instant::now();
        export_csv(&path, snapshot.rows().cloned()).unwrap();
        let export = start.elapsed();
        let count = std::fs::read_to_string(&path).unwrap().lines().count() - 1;
        assert_eq!(count, 100000);
        println!("rows={count} width=640 points={len} ingest={ingest:?} rebuild={build:?} cache1000={cached:?} export={export:?}");
    }
}
