//! One producer (the panel); admission never waits for a worker or an event.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const JOB_CAP: usize = 40;
pub(super) const EVENT_CAP: usize = 32;
pub(super) const NORMAL: usize = 32;
pub(super) const KINDS: [(InstrumentKind, &str, &str); 8] = [
    (InstrumentKind::Oscilloscope, "示波器", "Oscilloscope"),
    (InstrumentKind::DcSource, "直流电源", "DC Source"),
    (
        InstrumentKind::ElectronicLoad,
        "电子负载",
        "Electronic Load",
    ),
    (
        InstrumentKind::Multimeter,
        "数字万用表",
        "Digital Multimeter",
    ),
    (InstrumentKind::DebugProbe, "调试探针", "Debug Probe"),
    (InstrumentKind::UsbBridge, "USB 桥", "USB Bridge"),
    (
        InstrumentKind::WiparseDongle,
        "WiParse-dongle",
        "WiParse-dongle",
    ),
    (InstrumentKind::Generic, "通用 SCPI", "Generic SCPI"),
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Measure,
    Poll,
    Preview,
    Connect,
    Scan,
    Other,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Expectation {
    expected: Option<bool>,
    state: Option<&'static str>,
    job: Option<u64>,
}
impl Expectation {
    pub(super) fn label(self, lang: Lang) -> String {
        let phase = match self.state {
            Some("queued") => text(lang, "排队中", "Queued"),
            Some("sent") => text(lang, "已发 · 未回读", "Sent · unverified"),
            Some("rejected") => text(lang, "未受理", "Rejected"),
            Some(_) => text(lang, "结果未知", "Outcome unknown"),
            None => return text(lang, "状态未知 · 未回读", "Unknown · no readback").into(),
        };
        format!(
            "{} {} · {phase}",
            text(lang, "请求", "Request"),
            if self.expected == Some(true) {
                "ON"
            } else {
                "OFF"
            }
        )
    }
    pub(super) fn json(self) -> serde_json::Value {
        serde_json::json!({"desired":self.expected,"dispatch":self.state.unwrap_or("unknown"),"job_id":self.job,"observed":null,"physical_verified":false})
    }
}
impl ControlState {
    fn remember(&mut self, c: &ControlCommand, job: Option<u64>, accepted: bool) {
        let (target, value) = match c {
            ControlCommand::SourceOutput { channel, enabled } if (1..=4).contains(channel) => {
                (&mut self.output_request[*channel as usize - 1], *enabled)
            }
            ControlCommand::LoadInput(on) => (&mut self.input_request, *on),
            _ => return,
        };
        if !accepted && target.state == Some("queued") {
            return;
        }
        *target = Expectation {
            expected: Some(value),
            state: Some(if accepted { "queued" } else { "rejected" }),
            job,
        };
    }
    pub(super) fn settle(&mut self, job: Option<u64>, ok: bool) {
        for exp in self
            .output_request
            .iter_mut()
            .chain([&mut self.input_request])
        {
            if job.is_some() && job == exp.job && exp.state == Some("queued") {
                exp.state = Some(if ok { "sent" } else { "unknown" });
            }
        }
    }
}
pub(super) fn identity_matches(request: Option<InstrumentKind>, event: &Event) -> bool {
    let Event::Connected {
        kind,
        resource,
        identity,
        ..
    } = event
    else {
        return false;
    };
    if resource.starts_with("DEMO::") {
        return true;
    }
    if wiparse_core::usb::is_usb_session_address(resource) {
        return request.is_none_or(|k| k == *kind);
    }
    if matches!(
        kind,
        InstrumentKind::DebugProbe | InstrumentKind::UsbBridge | InstrumentKind::WiparseDongle
    ) {
        return request == Some(*kind);
    }
    if *kind == InstrumentKind::Generic {
        return true;
    }
    let detected =
        wiparse_core::instrument::classify_instrument_kind(&identity.manufacturer, &identity.model);
    *kind == detected && request.is_none_or(|k| k == detected)
}
pub(super) fn is_demo(addr: &str) -> bool {
    addr.starts_with("DEMO::") || addr.contains("serial=DEMO")
}
pub(super) fn key(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}
#[derive(Default)]
pub(super) struct Admission {
    pub connecting: HashMap<u64, String>,
    pub closing: HashSet<u64>,
    pub previews: HashSet<u64>,
    pub discard: HashSet<u64>,
    pub pending: HashMap<u64, (u64, &'static str)>,
    pub processing: Option<u64>,
    pub offline: bool,
    pub pipeline_down: bool,
    pub shutdown: Arc<AtomicBool>,
    pub editing: bool,
    pub focus: Option<(u64, InstrumentKind, String)>,
    pub aliases: HashMap<u64, String>,
}
impl InstrumentControlPanel {
    pub(super) fn target_state(&self, address: &str) -> Option<&'static str> {
        let addr = key(address);
        if self.admission.connecting.values().any(|v| key(v) == addr) {
            return Some("pending");
        }
        self.devices
            .iter()
            .find(|d| {
                key(&d.resource) == addr
                    || self
                        .admission
                        .aliases
                        .get(&d.id)
                        .is_some_and(|s| key(s) == addr)
            })
            .map(|d| {
                if self.admission.closing.contains(&d.id) {
                    "closing"
                } else {
                    "connected"
                }
            })
    }
    // Disconnect enters the same FIFO before closing is recorded. The single worker
    // removes that session before opening its successor. A second connect sees pending.
    fn explicit_target_available(&self, address: &str) -> bool {
        matches!(self.target_state(address), None | Some("closing"))
    }
    pub(super) fn candidate(&self, r: &ResourceInfo) -> bool {
        !r.address.trim().is_empty()
            && r.probe_error.is_none()
            && r.kind.is_some_and(|k| k != InstrumentKind::Generic)
            && self.target_state(&r.address).is_none()
    }
    pub(super) fn connect_job(
        &self,
        id: u64,
        address: String,
        kind: Option<InstrumentKind>,
    ) -> Job {
        Job::Connect {
            id,
            resource: address,
            kind,
            timeout_ms: self.timeout_ms,
            library: self.visa_library.clone(),
        }
    }
    pub(super) fn reject(&mut self, msg: &str) {
        self.status = msg.to_owned();
        self.log(msg.to_owned());
    }
    pub(super) fn try_job(&mut self, job: Job) -> Result<(), String> {
        let attempt = match &job {
            Job::Command {
                id,
                command: cmd @ (ControlCommand::SourceOutput { .. } | ControlCommand::LoadInput(_)),
                ..
            } => Some((*id, cmd.clone())),
            _ => None,
        };
        let result = self.admit(job);
        if result.is_err() {
            self.invalidate_agent_inventory();
            if let Some((id, cmd)) = attempt {
                if let Some(d) = self.devices.iter_mut().find(|d| d.id == id) {
                    d.controls.remember(&cmd, None, false);
                }
            }
        }
        if let Err(e) = &result {
            self.reject(e)
        }
        result
    }
    fn admit(&mut self, job: Job) -> Result<(), String> {
        let a = &self.admission;
        if a.offline || a.shutdown.load(Ordering::Acquire) {
            return Err("设备线程离线 / Worker offline".into());
        }
        if !matches!(job, Job::Disconnect(_) | Job::Shutdown) && self.tx.len() >= NORMAL {
            return Err("队列已满，未受理 / Queue full".into());
        }
        let mut connecting = Vec::new();
        let mut closing = None;
        let mut scan = false;
        let mut pending = None;
        let mut intent = None;
        let mut measure = None;
        let mut preview = None;
        let mut poll = None;
        let mut busy = None;
        let mut targets = HashSet::new();
        let group = match &job {
            Job::Group(j) => j.as_slice(),
            j => std::slice::from_ref(j),
        };
        if matches!(&job, Job::Group(_)) && !group.iter().all(|j| matches!(j, Job::Connect { .. }))
        {
            return Err("Invalid group".into());
        }
        if group.is_empty() || group.len() > NORMAL {
            return Err("Invalid group size (1–32)".into());
        }
        for j in group {
            let id = match j {
                Job::Connect {
                    id, resource, kind, ..
                } => {
                    if resource.trim().is_empty()
                        || !targets.insert(key(resource))
                        || !self.explicit_target_available(resource)
                    {
                        return Err("地址重复、已连接或正在连接 / Resource already in use".into());
                    }
                    let advertised = self
                        .resources
                        .iter()
                        .find(|r| key(&r.address) == key(resource))
                        .and_then(|r| r.kind)
                        .or_else(|| parse_usb_resource(resource).map(|s| s.iface.kind()));
                    if let (Some(want), Some(found)) = (*kind, advertised) {
                        if want != found
                            && found != InstrumentKind::Generic
                            && want != InstrumentKind::Generic
                        {
                            return Err("设备类型不符 / Resource type mismatch".into());
                        }
                    }
                    connecting.push((*id, resource.clone()));
                    continue;
                }
                Job::ConnectDemo { id, kind } => {
                    let addr = format!("DEMO::{}", kind.label());
                    if !self.explicit_target_available(&addr) {
                        return Err("Demo already connected".into());
                    }
                    connecting.push((*id, addr));
                    continue;
                }
                Job::Scan { .. } => {
                    if self.scanning {
                        return Err("正在扫描 / Scan pending".into());
                    }
                    scan = true;
                    continue;
                }
                Job::Disconnect(id) => {
                    closing = Some(*id);
                    *id
                }
                Job::Command { id, .. }
                | Job::Batch { id, .. }
                | Job::Waveform { id, .. }
                | Job::WaveformSource { id, .. }
                | Job::Capture { id, .. }
                | Job::Measure(id)
                | Job::PollRtt(id) => *id,
                _ => return Err("Invalid admission".into()),
            };
            let Some(d) = self.devices.iter().find(|d| d.id == id) else {
                return Err("device not connected".into());
            };
            if a.closing.contains(&id) {
                return Err("正在断开 / Disconnect pending".into());
            }
            match j {
                Job::Measure(_) => {
                    if self.measurement_pending.contains(&id) {
                        return Err("读取中 / Measurement pending".into());
                    }
                    measure = Some(id);
                }
                Job::PollRtt(_) => {
                    if self.rtt_pending.contains(&id) {
                        return Err("Poll pending".into());
                    }
                    poll = Some(id);
                }
                Job::Waveform { channel, .. } => {
                    if !d.capabilities.waveform
                        || *channel == 0
                        || *channel > d.capabilities.channels
                    {
                        return Err("Unsupported waveform channel".into());
                    }
                    if a.pipeline_down || !a.previews.is_empty()
                        || self.busy_device.is_some() || self.waveform_source_job.is_some() {
                        return Err("Waveform pipeline offline or busy".into());
                    }
                    preview = Some(id);
                }
                Job::Capture { job_id, .. } | Job::WaveformSource { job_id, .. } => {
                    let shot = matches!(j, Job::Capture { .. });
                    if self.busy_device.is_some() || self.waveform_source_job.is_some() || !a.previews.is_empty() {
                        return Err("采集中 / Capture pending".into());
                    }
                    if shot && !d.capabilities.screenshot
                        || !shot && (!d.capabilities.waveform || a.pipeline_down)
                    {
                        return Err("Capture not supported or pipeline offline".into());
                    }
                    let kind = if shot { "capture" } else { "waveform_source" };
                    busy = Some((id, *job_id, shot));
                    pending = job_id.map(|job| (job, id, kind));
                }
                Job::Command {
                    job_id, command, ..
                } => {
                    if !supports(d, command) {
                        return Err("未声明此能力 / Unsupported command".into());
                    }
                    pending = job_id.map(|job| (job, id, "command"));
                    if matches!(
                        command,
                        ControlCommand::SourceOutput { .. } | ControlCommand::LoadInput(_)
                    ) {
                        intent = Some((id, command.clone(), *job_id));
                    }
                }
                Job::Batch {
                    commands, job_id, ..
                } => {
                    if commands.is_empty()
                        || commands.len() > NORMAL
                        || !commands.iter().all(|c| supports(d, c))
                    {
                        return Err("Invalid or unsupported group".into());
                    }
                    pending = Some((*job_id, id, "command"));
                }
                _ => {}
            }
        }
        let sent = self.tx.try_send(job);
        if let Some((id, cmd, job)) = intent {
            if let Some(d) = self.devices.iter_mut().find(|d| d.id == id) {
                d.controls.remember(&cmd, job, sent.is_ok())
            }
        }
        sent.map_err(|e| {
            if e.is_full() {
                "队列已满，未受理 / Queue full"
            } else {
                "设备线程离线 / Worker disconnected"
            }
        })?;
        self.invalidate_agent_inventory();
        self.admission.connecting.extend(connecting);
        if let Some(id) = closing {
            self.admission.closing.insert(id);
            if let Some(d) = self.devices.iter_mut().find(|d| d.id == id) {
                d.acquiring = false;
                d.paused = false;
            }
        }
        if scan {
            self.scanning = true;
        }
        if let Some(id) = measure {
            self.measurement_pending.insert(id);
        }
        if let Some(id) = poll {
            self.rtt_pending.insert(id);
        }
        if let Some(id) = preview {
            self.admission.previews.insert(id);
        }
        if let Some((job, id, kind)) = pending {
            self.admission.pending.insert(job, (id, kind));
        }
        if let Some((id, job, shot)) = busy {
            if !shot {
                self.waveform_source_job = job;
            }
            self.begin_busy(
                id,
                if shot {
                    "截屏 / Capturing"
                } else {
                    "读取波形 / Waveform source"
                },
            );
        }
        Ok(())
    }
    pub(super) fn lost(&mut self, ctx: &egui::Context, pipeline: bool) {
        let msg = if pipeline {
            "波形线程退出 / Pipeline offline"
        } else {
            "设备线程退出 / Worker offline"
        };
        if pipeline {
            self.admission.pipeline_down = true;
            self.pending_waveform_save = None;
            self.save_recovery = None;
        } else {
            self.admission.offline = true;
            self.admission.shutdown.store(true, Ordering::Release);
            self.scanning = false;
            self.admission.connecting.clear();
            self.admission.focus = None;
            for id in self.devices.iter().map(|d| d.id).collect::<Vec<_>>() {
                self.handle_event_inner(ctx, Event::Disconnected(id));
            }
        }
        self.admission.previews.clear();
        let pending = self.admission.pending.clone();
        for (job, (id, kind)) in pending {
            if pipeline && kind != "waveform_source" {
                continue;
            }
            if !pipeline && kind == "waveform_source" && self.admission.processing == Some(job) {
                continue;
            }
            self.complete_job(Some(job),false,kind,Some(id),serde_json::json!({"error":msg,"outcome":"unknown","physical_verified":false,"retry":false}));
        }
        self.reject(&format!(
            "{msg} · 结果未知，请核对 / Check pending operations; no replay"
        ));
        tracing::error!(%msg,"instrument worker exited");
    }
}
fn supports(d: &DeviceUi, command: &ControlCommand) -> bool {
    use ControlCommand::*;
    let cap = &d.capabilities;
    let ch = |channel: &u8| *channel > 0 && *channel <= cap.channels;
    if d.kind == InstrumentKind::Generic {
        return matches!(command, RawWrite(_) | RawQuery(_) | Reset | Clear);
    }
    match command {
        SourceOutput { channel, .. } => {
            d.kind == InstrumentKind::DcSource && cap.source_output && ch(channel)
        }
        SourceVoltage { channel, .. } | SourceCurrent { channel, .. } => {
            d.kind == InstrumentKind::DcSource && ch(channel)
        }
        SourceOvp { channel, .. } | SourceOcp { channel, .. } => {
            d.kind == InstrumentKind::DcSource && cap.source_protection && ch(channel)
        }
        LoadInput(_) => d.kind == InstrumentKind::ElectronicLoad && !cap.load_modes.is_empty(),
        LoadMode(mode) | LoadLevel { mode, .. } => {
            d.kind == InstrumentKind::ElectronicLoad
                && cap.load_modes.iter().any(|m| m.eq_ignore_ascii_case(mode))
        }
        DmmFunction(f) => cap.measure_functions.iter().any(|m| m == f.scpi()),
        DmmAutoRange { .. } | DmmRange { .. } => cap.range_control,
        DmmNplc { .. } => cap.nplc_control,
        ScopeChannel { channel, .. }
        | ScopeScale { channel, .. }
        | ScopeOffset { channel, .. }
        | ScopePosition { channel, .. }
        | ScopeMeasure { channel, .. } => d.kind == InstrumentKind::Oscilloscope && ch(channel),
        _ => true,
    }
}

pub(super) fn batch(
    commands: Vec<ControlCommand>,
    mut execute: impl FnMut(ControlCommand) -> Result<Option<String>, String>,
) -> Result<Option<String>, String> {
    let total = commands.len();
    let mut replies = Vec::new();
    for (i, c) in commands.into_iter().enumerate() {
        match execute(c){
            Ok(Some(s))=>replies.push(s),Ok(None)=>{},
            Err(e)=>return Err(format!("已返回 {i}/{total}，第 {} 步失败，后续未发，请核对设备 / Batch stopped; check device: {e}",i+1))
        }
    }
    Ok((!replies.is_empty()).then(|| replies.join("\n")))
}
#[cfg(test)]
pub(super) fn unpack(job: Job) -> Vec<Job> {
    match job {
        Job::Batch {
            id,
            commands,
            job_id,
        } => commands
            .into_iter()
            .map(|command| Job::Command {
                id,
                command,
                job_id: Some(job_id),
            })
            .collect(),
        other => vec![other],
    }
}
