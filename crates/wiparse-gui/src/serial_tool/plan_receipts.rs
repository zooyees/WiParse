use super::*;
use crate::backend::InvokeReply;
use crate::instrument_control::{InstrumentControlPanel, InstrumentJobResult};
use serde_json::json;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct PlanCapture {
    run: String,
    request: String,
    epoch: String,
    step: usize,
    id: Option<u64>,
    tag: String,
    save: bool,
    timeout: f64,
    path: Option<String>,
    started: Instant,
}
pub(super) struct PlanReceipt {
    epoch: String,
    id: Option<u64>,
    step: usize,
    kind: &'static str,
    capture: Option<PlanCapture>,
}
impl PlanCapture {
    pub(super) fn new(t: &LiveTest, tag: String, save: bool, id: Option<u64>) -> Self {
        let request = uuid::Uuid::new_v4().to_string();
        let step = if save {
            t.driver.step
        } else {
            t.driver.step_log.last().map_or(t.driver.step, |r| r.i)
        };
        let timeout = match t.driver.plan.steps.get(step) {
            Some(wiparse_core::testrun::TestStep::CaptureScope { capture_scope }) => {
                capture_scope.timeout_s
            }
            _ => 15.,
        };
        let path = save.then(|| {
            t.pack
                .dir
                .join("scope")
                .join(format!("step-{step}-{request}.png"))
                .display()
                .to_string()
        });
        Self {
            run: t.pack.run_id.clone(),
            request,
            step,
            epoch: t.scopes.0.clone(),
            id: id.or_else(|| match t.scopes.1.as_slice() {
                [only] => Some(*only),
                _ => None,
            }),
            tag,
            save,
            timeout,
            path,
            started: Instant::now(),
        }
    }
    fn note(&self, t: &mut LiveTest, now: f64, job: Option<u64>, state: &str, error: Option<&str>) {
        let saved = self.save && state == "completed";
        t.pack.scope_receipt(&self.tag,self.id,now,json!({"run_id":self.run,"step":self.step,"request_id":self.request,
            "save":self.save,"saved":saved,"path":if saved{self.path.as_deref()}else{None},"job_session":self.epoch,
            "device_id":self.id,"job_id":job,"state":state,"error":error}));
        if let Some(e) = error {
            t.capture_error
                .get_or_insert_with(|| format!("capture {}: {e}", self.request));
        }
        if saved {
            if let Some(path) = &self.path {
                t.pack.note_artifact("capture", path, now)
            }
        }
    }
}
impl LiveTest {
    pub(super) fn ready_to_finish(&self) -> bool {
        !self.finished
            && !self.driver.is_running()
            && self.instrument_jobs.is_empty()
            && !self.pending.values().any(|p| p.capture.is_some())
    }
    pub(super) fn close_unresolved(&mut self, now: f64) {
        for (job, p) in std::mem::take(&mut self.pending) {
            if let Some(r) = p.capture {
                r.note(
                    self,
                    now,
                    Some(job),
                    "unknown",
                    Some("run closed before receipt"),
                )
            }
        }
        for job in std::mem::take(&mut self.instrument_jobs) {
            if let TestInstrumentJob::Capture(r) = job {
                r.note(self, now, None, "cancelled", Some("not dispatched"))
            }
        }
    }
    fn submit(
        &mut self,
        panel: &mut InstrumentControlPanel,
        r: PlanCapture,
        now: f64,
    ) -> TickAction {
        if r.run != self.pack.run_id || !self.submitted.insert(r.request.clone()) {
            return TickAction::None;
        }
        let rejection =
            if r.epoch != self.scopes.0 || !r.id.is_some_and(|id| self.scopes.1.contains(&id)) {
                "unbound or ambiguous scope in start session".to_string()
            } else if r.started.elapsed().as_secs_f64() >= r.timeout {
                "capture expired before dispatch".to_string()
            } else {
                let reply = panel
                    .api_capture(&json!({"device_id":r.id,"job_session":r.epoch,"path":r.path}));
                if let Some(job) = reply.data["job_id"].as_u64().filter(|_| reply.ok) {
                    r.note(self, now, Some(job), "accepted", None);
                    self.pending.insert(
                        job,
                        PlanReceipt {
                            epoch: r.epoch.clone(),
                            step: r.step,
                            id: r.id,
                            kind: "capture",
                            capture: Some(r),
                        },
                    );
                    return TickAction::None;
                }
                reply.error.unwrap_or_else(|| "missing job receipt".into())
            };
        r.note(self, now, None, "rejected", Some(&rejection));
        if r.save && self.driver.step == r.step {
            self.driver.notify_job(false, &rejection)
        } else {
            TickAction::None
        }
    }
    fn settle(&mut self, res: &InstrumentJobResult, epoch: &str, now: f64) -> TickAction {
        let Some(p) = self.pending.get(&res.job_id) else {
            return TickAction::None;
        };
        if p.epoch != epoch
            || (p.id.is_some() && p.id != res.device_id)
            || (res.ok && res.kind != p.kind)
        {
            return TickAction::None;
        }
        let p = self.pending.remove(&res.job_id).unwrap();
        let path = res.detail["path"].as_str();
        let mut ok = res.ok;
        let mut why = res.detail["error"]
            .as_str()
            .unwrap_or("instrument job failed");
        if let Some(r) = p.capture {
            if ok && r.save && path != r.path.as_deref() {
                ok = false;
                why = "save receipt mismatch"
            }
            r.note(
                self,
                now,
                Some(res.job_id),
                if ok { "completed" } else { "failed" },
                (!ok).then_some(why),
            );
            if !r.save {
                return TickAction::None;
            }
        } else if ok {
            if let Some(file) = path {
                self.pack.note_artifact(p.kind, file, now)
            }
        }
        if self.driver.step != p.step {
            return TickAction::None;
        }
        self.driver
            .notify_job(ok, if ok { path.unwrap_or("ok") } else { why })
    }
}
impl SerialToolPanel {
    pub(crate) fn dispatch_plan_capture(
        &mut self,
        panel: &mut InstrumentControlPanel,
        r: PlanCapture,
    ) {
        let Some(t) = self.live_test.as_mut() else {
            return;
        };
        let act = t.submit(panel, r, self.live_brief.elapsed_s());
        self.apply_tick_action(act);
    }
    pub(crate) fn bind_plan_job(
        &mut self,
        reply: &InvokeReply,
        id: Option<u64>,
        kind: &'static str,
    ) {
        if let (Some(t), Some(job)) = (self.live_test.as_mut(), reply.data["job_id"].as_u64()) {
            t.pending.insert(
                job,
                PlanReceipt {
                    epoch: t.scopes.0.clone(),
                    id: id.or_else(|| reply.data["device_id"].as_u64()),
                    step: t.driver.step,
                    kind,
                    capture: None,
                },
            );
        }
    }
    pub(crate) fn notify_test_job(&mut self, r: &InstrumentJobResult) {
        if r.job_id != 0 || r.ok {
            return;
        }
        let Some(t) = self.live_test.as_mut() else {
            return;
        };
        let act = t
            .driver
            .notify_job(false, r.detail["error"].as_str().unwrap_or("rejected"));
        self.apply_tick_action(act);
    }
    pub(crate) fn route_plan_result(&mut self, res: &InstrumentJobResult, epoch: &str) {
        let Some(t) = self.live_test.as_mut() else {
            return;
        };
        let act = t.settle(res, epoch, self.live_brief.elapsed_s());
        self.apply_tick_action(act);
    }
    pub(super) fn expire_plan_captures(&mut self) {
        let Some(t) = self.live_test.as_mut() else {
            return;
        };
        let ids: Vec<_> = t
            .pending
            .iter()
            .filter_map(|(id, p)| {
                p.capture
                    .as_ref()
                    .filter(|r| r.started.elapsed().as_secs_f64() >= r.timeout)
                    .map(|_| *id)
            })
            .collect();
        for id in ids {
            let r = t.pending.remove(&id).unwrap().capture.unwrap();
            r.note(
                t,
                self.live_brief.elapsed_s(),
                Some(id),
                "unknown",
                Some("receipt timeout; do not replay"),
            );
        }
    }
}

#[test]
fn global_screenshot_identity() {
    let (mut p, next) = InstrumentControlPanel::global_pair();
    let dir = tempfile::tempdir().unwrap();
    let plan=TestPlan::from_str(r#"{"id":"pair","steps":[{"capture_scope":{"device_id":2,"tag":"same"}},{"capture_scope":{"device_id":2,"tag":"same","save":true}}]}"#).unwrap();
    let pack = EvidencePack::create(dir.path(), plan.clone(), "SIM", 115200).unwrap();
    let mut t = LiveTest {
        driver: TestDriver::new(plan),
        pack,
        scopes: p.plan_scopes(),
        pending: Default::default(),
        submitted: Default::default(),
        instrument_jobs: vec![],
        capture_error: None,
        finished: false,
    };
    assert_eq!(t.scopes.1.len(), 2);
    let request = |t: &LiveTest, save| PlanCapture::new(t, "same".into(), save, Some(2));
    let r = request(&t, false);
    let old = r.clone();
    t.submit(&mut p, r, 0.);
    t.submit(&mut p, old.clone(), 0.);
    assert_eq!(t.pending.len(), 1);
    let full = request(&t, false);
    t.submit(&mut p, full, 0.);
    assert!(t.capture_error.take().is_some());
    let (id, job, path) = next().unwrap();
    assert_eq!(id, 2);
    assert!(path.is_none());
    assert!(next().is_none());
    let epoch = t.scopes.0.clone();
    let mut result = InstrumentJobResult {
        device_id: Some(1),
        job_id: job,
        kind: "capture".into(),
        ok: false,
        detail: json!({"error":"simulated failure"}),
    };
    t.driver.verdict = RunVerdict::Passed;
    assert!(!t.ready_to_finish());
    t.settle(&result, &epoch, 1.);
    result.device_id = Some(2);
    t.settle(&result, "stale", 1.);
    assert!(!t.ready_to_finish());
    t.settle(&result, &epoch, 1.);
    assert!(t.ready_to_finish());
    assert!(t.capture_error.take().is_some());
    let (mut p, next) = InstrumentControlPanel::global_pair();
    t.scopes = p.plan_scopes();
    t.driver.step = 1;
    let r = request(&t, true);
    t.submit(&mut p, r, 2.);
    let (id, job, path) = next().unwrap();
    assert_eq!(id, 2);
    assert!(path.is_some());
    t.settle(&result, &epoch, 3.);
    assert_eq!(t.pending.len(), 1);
    result.job_id = job;
    result.ok = true;
    result.detail = json!({"path":path});
    let epoch = t.scopes.0.clone();
    t.settle(&result, &epoch, 4.);
    assert!(t.ready_to_finish());
    assert!(t.capture_error.is_none());
    p.global_remove_scope();
    let r = request(&t, false);
    t.submit(&mut p, r, 5.);
    assert!(next().is_none());
    assert!(t.capture_error.is_some());
    t.pack.run_id = "next".into();
    t.submitted.clear();
    t.submit(&mut p, old, 6.);
    assert!(t.submitted.is_empty());
    println!("target=2 selected=1 wrong_target=0 accepted=2 full=1 failed=1 disconnected=1 ignored_stale=true");
}
