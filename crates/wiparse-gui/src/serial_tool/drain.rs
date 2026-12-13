use super::*;
use std::io::{self, Write};
use std::sync::atomic::AtomicUsize;

pub(super) fn collect<T>(sources: &[Option<&Receiver<T>>], turn: &mut usize) -> Vec<Vec<T>> {
    let mut out: Vec<Vec<T>> = (0..sources.len()).map(|_| Vec::new()).collect();
    let start = Instant::now();
    let mut empty = 0;
    let mut left = DRAIN_LINES_PER_FRAME;
    while left > 0 && empty < sources.len() && start.elapsed() < DRAIN_TIME_PER_FRAME {
        let i = *turn % sources.len();
        *turn = (i + 1) % sources.len();
        if let Some(ev) = sources[i].and_then(|r| r.try_recv().ok()) {
            out[i].push(ev);
            left -= 1;
            empty = 0;
        } else {
            empty += 1;
        }
    }
    out
}
enum Work {
    Line(String),
    Flush(Option<Sender<()>>),
}
pub(super) struct Recorder {
    tx: Option<Sender<Work>>,
    worker: Option<thread::JoinHandle<io::Result<()>>>,
    bytes: Arc<AtomicUsize>,
    failure: Arc<std::sync::OnceLock<String>>,
}
impl Recorder {
    pub(super) fn start(mut output: impl Write + Send + 'static) -> io::Result<Self> {
        let (tx, rx) = crossbeam_channel::bounded(8192);
        let bytes = Arc::new(AtomicUsize::new(0));
        let failure = Arc::new(std::sync::OnceLock::new());
        let (size, err) = (bytes.clone(), failure.clone());
        let worker = thread::Builder::new()
            .name("serial-log".into())
            .spawn(move || {
                let result: io::Result<()> = (|| {
                    while let Ok(work) = rx.recv() {
                        match work {
                            Work::Line(s) => {
                                writeln!(output, "{s}")?;
                                size.fetch_sub(s.len(), Ordering::Relaxed);
                            }
                            Work::Flush(ack) => {
                                output.flush()?;
                                if let Some(tx) = ack {
                                    let _ = tx.try_send(());
                                }
                            }
                        }
                    }
                    output.flush()
                })();
                if let Err(e) = &result {
                    let _ = err.set(e.to_string());
                }
                result
            })?;
        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
            bytes,
            failure,
        })
    }
    fn error(&self) -> io::Error {
        io::Error::other(
            self.failure
                .get()
                .map_or(
                    "log queue full or disconnected; recording incomplete",
                    String::as_str,
                )
                .to_owned(),
        )
    }
    pub(super) fn queued(&self) -> usize {
        self.tx.as_ref().map_or(0, Sender::len)
    }
    pub(super) fn line(&self, line: &str) -> io::Result<()> {
        if self
            .bytes
            .load(Ordering::Relaxed)
            .saturating_add(line.len())
            > 8 * 1024 * 1024
        {
            return Err(self.error());
        }
        self.bytes.fetch_add(line.len(), Ordering::Relaxed);
        if self
            .tx
            .as_ref()
            .unwrap()
            .try_send(Work::Line(line.into()))
            .is_err()
        {
            self.bytes.fetch_sub(line.len(), Ordering::Relaxed);
            return Err(self.error());
        }
        Ok(())
    }
    pub(super) fn flush(&self) -> io::Result<()> {
        self.tx
            .as_ref()
            .unwrap()
            .try_send(Work::Flush(None))
            .map_err(|_| self.error())
    }
    pub(super) fn barrier(&self) -> io::Result<()> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.tx
            .as_ref()
            .unwrap()
            .try_send(Work::Flush(Some(tx)))
            .map_err(|_| self.error())?;
        rx.recv_timeout(Duration::from_millis(100)).map_err(|_| {
            io::Error::other(
                self.failure
                    .get()
                    .cloned()
                    .unwrap_or_else(|| "log flush not confirmed".into()),
            )
        })
    }
    pub(super) fn failure(&self) -> Option<String> {
        self.failure.get().cloned().or_else(|| {
            self.worker
                .as_ref()
                .is_some_and(|h| h.is_finished())
                .then(|| "log writer exited unexpectedly".into())
        })
    }
    pub(super) fn retire(mut self) -> thread::JoinHandle<io::Result<()>> {
        self.tx.take();
        self.worker.take().unwrap()
    }
    #[cfg(test)]
    pub(super) fn close(mut self) -> io::Result<()> {
        self.tx.take();
        let start = Instant::now();
        while !self.worker.as_ref().unwrap().is_finished() {
            if start.elapsed() > Duration::from_millis(100) {
                self.worker.take();
                return Err(io::Error::other(
                    "log flush still pending; verify before reuse",
                ));
            }
            thread::sleep(Duration::from_millis(1));
        }
        self.worker
            .take()
            .unwrap()
            .join()
            .map_err(|_| io::Error::other("log writer exited"))?
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take().filter(|h| h.is_finished()) {
            let _ = worker.join();
        }
    }
}
#[test]
fn global_receive_budget() {
    for n in [1, 4, 8] {
        let chans: Vec<_> = (0..n).map(|_| crossbeam_channel::bounded(20000)).collect();
        for (tx, _) in &chans {
            for i in 0..20000 {
                tx.try_send(i).unwrap();
            }
        }
        let sources: Vec<_> = chans.iter().map(|(_, r)| Some(r)).collect();
        let mut turn = 0;
        let mut totals = vec![0; n];
        let mut times = vec![];
        for _ in 0..40 {
            let now = Instant::now();
            let rows = collect(&sources, &mut turn);
            times.push(now.elapsed().as_micros());
            assert!(rows.iter().map(Vec::len).sum::<usize>() <= 400);
            for (i, v) in rows.iter().enumerate() {
                for x in v {
                    assert_eq!(*x, totals[i]);
                    totals[i] += 1;
                }
            }
        }
        times.sort();
        println!("ports={n} next={totals:?} p95_us={}", times[38]);
        assert!(totals.iter().all(|&v| v > 0));
        assert!(totals.iter().max().unwrap() - totals.iter().min().unwrap() <= 1);
    }
}
#[test]
fn global_slow_writer() {
    struct Stall(Receiver<()>);
    impl Write for Stall {
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            let _ = self.0.recv_timeout(Duration::from_secs(2));
            Err(io::Error::other("disk full"))
        }
    }
    let (tx, rx) = crossbeam_channel::bounded(1);
    let w = Recorder::start(Stall(rx)).unwrap();
    let mut sent = 0;
    while w.line("line").is_ok() {
        sent += 1;
    }
    assert!((8192..=8193).contains(&sent));
    let now = Instant::now();
    let h = w.retire();
    assert!(!h.is_finished());
    println!(
        "full accepted={sent} retire_us={}",
        now.elapsed().as_micros()
    );
    tx.send(()).unwrap();
    assert!(h.join().unwrap().is_err());
}

#[test]
fn global_writer_terminal_error() {
    struct Fault;
    impl Write for Fault {
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("disk full"))
        }
    }
    let w = Recorder::start(Fault).unwrap();
    w.line("last").unwrap();
    for _ in 0..100 {
        if w.failure().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(w.failure().unwrap().contains("disk full"));
    assert!(w.close().is_err());
}

#[test]
#[ignore = "isolated app root and discovery disabled"]
fn global_panel_budget() {
    assert!(std::env::var_os("WIPARSE_TREE_AUDIT").is_some());
    for visible in [true, false] {
        for n in [1, 4, 8] {
            let mut panel = SerialToolPanel::new(&AppConfig::default(), Lang::En);
            panel.save_live_to_disk = false;
            panel.monitoring = true;
            let mut senders = Vec::new();
            let stop = Arc::new(AtomicBool::new(false));
            for port in 0..n {
                let (tx, rx) = bounded(10001);
                let device = format!("SIM-{port}");
                if port == 0 {
                    panel.primary_device = Some(device);
                    panel.rx = Some(rx);
                    panel.stop_flag = Some(stop.clone());
                } else {
                    let tab = panel.tabs.len();
                    panel.tabs.push(LogTabPage::live_tab(Lang::En));
                    panel.extras.push(ExtraLink {
                        device, rx, tab, stop: Default::default(), stop_intent: Default::default(),
                        reviewed_stop: ReviewedStopEndpoint {
                            session_id: uuid::Uuid::new_v4(),
                            gate: dispatch_gate::Gate::default(), tx: bounded(1).0,
                        },
                        write_tx: bounded(1).0,
                    });
                }
                senders.push(tx);
            }
            let slow = |port| n > 1 && port == n-1;
            for (port, tx) in senders.iter().enumerate() {
                if !slow(port) {
                    for i in 0..10000 {
                        tx.try_send(SerialEvent::Line(format!("{port}/{i}"))).unwrap();
                    }
                }
            }
            let mut times = Vec::new();
            let mut last = 0;
            let mut seen = vec![0; n];
            for frame in 0..20 {
                if n > 1 {
                    senders[n-1].try_send(SerialEvent::Line(format!("{}/{frame}", n-1))).unwrap();
                }
                let start = Instant::now();
                panel.drain_events(visible);
                times.push(start.elapsed().as_micros());
                // The live view evicts old rows. Check every new sequence before eviction.
                for (port, tab) in panel.tabs.iter().enumerate() {
                    let start = seen[port] - tab.dropped();
                    for line in tab.lines_slice(start, 400) {
                        assert_eq!(line, format!("{port}/{}", seen[port]));
                        seen[port] += 1;
                    }
                    assert_eq!(seen[port], tab.line_count()+tab.dropped());
                }
                let total: usize = seen.iter().sum();
                assert!(total > last && total-last <= 400);
                last = total;
                if n > 1 { assert_eq!(panel.tabs[n-1].line_count(), frame+1); }
            }
            let mut oldest = vec![];
            for (port, tab) in panel.tabs.iter().enumerate() {
                let lines = tab.ai_shared_lines();
                assert!(!lines.is_empty());
                assert_eq!(seen[port]+senders[port].len(), if slow(port) {20} else {10000});
                for (i,line) in lines.iter().enumerate() {
                    assert_eq!(&**line, format!("{port}/{}", tab.dropped()+i));
                }
                oldest.push((!senders[port].is_empty()).then_some(seen[port]+1));
            }
            times.sort_unstable();
            let start = Instant::now();
            panel.api_stop_monitor(Lang::En);
            let stop_us = start.elapsed().as_micros();
            assert!(stop.load(Ordering::SeqCst));
            println!("visible={visible} ports={n} consumed={seen:?} oldest_1based={oldest:?} gaps=0 drain_p95_us={} stop_main_us={stop_us}",times[18]);
        }
    }
}

#[test]
#[ignore = "isolated app root and discovery disabled"]
fn global_panel_stalled_disk() {
    assert!(std::env::var_os("WIPARSE_TREE_AUDIT").is_some());
    struct Stall(Sender<()>, Receiver<()>);
    impl Write for Stall {
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.0.send(()).unwrap();
            self.1.recv_timeout(Duration::from_secs(5)).unwrap();
            Err(io::Error::other("simulated full disk"))
        }
    }
    let mut panel = SerialToolPanel::new(&AppConfig::default(), Lang::En);
    let (ready, blocked) = bounded(1);
    let (release, wait) = bounded(1);
    let w = Recorder::start(Stall(ready, wait)).unwrap();
    w.line("in flight").unwrap();
    blocked.recv_timeout(Duration::from_secs(2)).unwrap();
    for _ in 0..8192 { w.line("queued").unwrap(); }
    let (tx, rx) = bounded(1);
    panel.live_writer = Some(w);
    panel.rx = Some(rx);
    panel.monitoring = true;
    panel.save_live_to_disk = true;
    tx.send(SerialEvent::Line("retained".into())).unwrap();
    let start = Instant::now();
    panel.drain_events(false);
    let elapsed = start.elapsed();
    assert!(panel.live_write_failed && panel.recording_error.is_some());
    assert!(panel.live_writer.is_none());
    assert!(panel.retiring.as_ref().is_some_and(|h| !h.is_finished()));
    assert_eq!(panel.tabs[0].lines_slice(0, 1), ["retained"]);
    assert!(panel.ensure_live_file().unwrap_err().to_string().contains("pending"));
    println!("stalled writer, foreground returned in {elapsed:?}, {:?}",panel.recording_error);
    release.send(()).unwrap();
    assert!(panel.retiring.take().unwrap().join().unwrap().is_err());
}
