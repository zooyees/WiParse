use super::*;
use serde_json::json;
pub(super) fn fixture(address: &str, kind: Option<InstrumentKind>) -> ResourceInfo {
    ResourceInfo {
        address: address.into(),
        kind,
        transport: "SIM".into(),
        identity: Some(Identity::parse("RIGOL,DS1054Z,SIM,1")),
        probe_error: None,
    }
}
fn session(id: u64, kind: InstrumentKind, addr: &str) -> Event {
    let mut ev = connected_event(id, &open_demo_session(kind).unwrap());
    if let Event::Connected { resource, .. } = &mut ev {
        *resource = addr.into();
    }
    ev
}
fn reading(id: u64, resource: &str, v: f64) -> Event {
    Event::Measurements {
        id,
        resource: resource.into(),
        readings: vec![Reading {
            channel: "Voltage".into(),
            value: v,
            unit: "V".into(),
        }],
    }
}
fn panel() -> InstrumentControlPanel {
    InstrumentControlPanel::new(&AppConfig::default())
}
#[test]
fn targets_stay_explicit_and_unique_across_scan_and_late_completion() {
    let mut p = panel();
    let (tx, rx) = crossbeam_channel::bounded(2);
    p.tx = tx;
    let kind = InstrumentKind::Oscilloscope;
    let mut failed = fixture("FAIL", Some(kind));
    failed.probe_error = Some("No IDN".into());
    let choices = vec![
        fixture("B", Some(kind)),
        fixture("A", Some(kind)),
        fixture("?", None),
        failed,
    ];
    p.apply_discovered_resources(choices.clone());
    assert!(p.resolve_card_resource(kind).is_none());
    assert!(p.resolve_card_resource(InstrumentKind::DcSource).is_none());
    p.resource_inputs[0] = " A ".into();
    p.resource_inputs[7] = "manual".into();
    p.apply_discovered_resources(choices);
    assert_eq!(
        p.resolve_card_resource(InstrumentKind::Generic).as_deref(),
        Some("manual")
    );
    p.begin_connect(kind, Lang::En);
    assert!(matches!(rx.try_recv(),Ok(Job::Connect{resource,..}) if resource=="A"));
    assert!(!p.api_connect(&json!({"resource":" a "}), Lang::En).ok);
    assert!(
        !p.api_connect(&json!({"resource":"B","kind":"dc_source"}), Lang::En)
            .ok
    );
    let queued = p.queue_connect_all(Lang::En);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["resource"], "B");
    assert!(matches!(rx.try_recv(),Ok(Job::Group(g)) if g.len()==1));
    assert!(rx.is_empty());
    p.select_kind(InstrumentKind::Multimeter);
    p.handle_event(&Default::default(), session(1, kind, "A"));
    assert_eq!(p.selected_kind, InstrumentKind::Multimeter);
    assert!(p.selected_id.is_none());
}
#[test]
fn accepted_disconnect_allows_one_fifo_successor_only() {
    let mut p = panel();
    let (tx, rx) = crossbeam_channel::bounded(4);
    p.tx = tx;
    let ctx = egui::Context::default();
    let args = json!({"resource":"DEMO::SCOPE-B","kind":"oscilloscope"});
    assert!(p.api_connect(&args, Lang::En).ok);
    assert!(matches!(rx.try_recv(), Ok(Job::Connect { id: 1, .. })));
    p.handle_event(&ctx, session(1, InstrumentKind::Oscilloscope, "DEMO::SCOPE-B"));
    assert!(!p.api_connect(&args, Lang::En).ok);
    assert!(p.api_disconnect(&json!({"device_id":1})).ok);
    assert!(p.api_connect(&args, Lang::En).ok);
    assert!(!p.api_connect(&args, Lang::En).ok);
    assert!(p.try_job(Job::Measure(1)).is_err());
    assert!(matches!(rx.try_recv(), Ok(Job::Disconnect(1))));
    assert!(matches!(rx.try_recv(), Ok(Job::Connect { id: 2, .. })));
    p.handle_event(&ctx, Event::Disconnected(1));
    assert_eq!(p.target_state("demo::scope-b"), Some("pending"));
    assert!(!p.api_connect(&args, Lang::En).ok);
    assert!(rx.is_empty());
}
#[test]
fn fresh_identity_wins_over_forced_or_obsolete_kind() {
    let mut p = panel();
    let requested = Some(InstrumentKind::DcSource);
    for stale in [false, true] {
        if stale {
            p.apply_discovered_resources(vec![fixture("mock", requested)])
        }
        let (tx, rx) = unbounded();
        p.tx = tx;
        assert!(
            p.api_connect(&json!({"resource":"mock","kind":"dc_source"}), Lang::En)
                .ok
        );
        let Job::Connect { id, kind, .. } = rx.recv().unwrap() else {
            panic!()
        };
        let mut event = session(id, InstrumentKind::Oscilloscope, "mock");
        if let Event::Connected { identity, .. } = &mut event {
            *identity = Identity::parse("RIGOL,DS1054Z,SIM1,1.0");
        }
        assert!(!dispatch::identity_matches(kind, &event));
        assert!(dispatch::identity_matches(
            Some(InstrumentKind::Oscilloscope),
            &event
        ));
        if let Event::Connected { kind, identity, .. } = &mut event {
            *kind = InstrumentKind::Generic;
            *identity = Identity::parse("unknown,unknown,X,X");
        }
        assert!(dispatch::identity_matches(None, &event));
        assert!(dispatch::identity_matches(
            Some(InstrumentKind::Generic),
            &event
        ));
        p.handle_event(
            &Default::default(),
            Event::Error {
                op: Op::Connect,
                id: Some(id),
                job_id: None,
                message: "conflict".into(),
            },
        );
        assert!(p.devices.is_empty() && p.admission.connecting.is_empty());
    }
}
#[test]
fn full_queue_refuses_without_phantom_state_and_preserves_control_capacity() {
    let mut p = panel();
    let (tx, rx) = crossbeam_channel::bounded(dispatch::JOB_CAP);
    p.tx = tx;
    let ctx = egui::Context::default();
    p.handle_event(&ctx, session(1, InstrumentKind::DcSource, "A"));
    for _ in 0..dispatch::NORMAL {
        p.tx.try_send(Job::Measure(99)).unwrap();
    }
    let args = json!({"device_id":1});
    assert!(!p.api_measure(&args).ok);
    assert!(!p.api_scan(&json!({})).ok);
    assert!(!p.api_connect(&json!({"resource":"C"}), Lang::Zh).ok);
    p.dispatch_scope_commands(
        1,
        vec![ControlCommand::SourceOutput {
            channel: 1,
            enabled: true,
        }],
    );
    p.dispatch_scope_commands(
        1,
        vec![
            ControlCommand::SourceVoltage {
                channel: 1,
                value: 2.,
            },
            ControlCommand::SourceCurrent {
                channel: 1,
                value: 1.,
            },
        ],
    );
    assert_eq!(rx.len(), dispatch::NORMAL);
    assert!(p.admission.pending.is_empty() && p.measurement_pending.is_empty() && !p.scanning);
    assert_ne!(
        p.api_device_snapshot(Lang::En, &p.devices[0], true)["status_key"],
        "output"
    );
    assert!(p.api_disconnect(&args).ok);
    assert!(!p.api_disconnect(&args).ok);
    assert!(matches!(rx.try_iter().last(), Some(Job::Disconnect(1))));
    drop(rx);
    assert!(!p.api_scan(&json!({})).ok);
    assert!(!p.scanning);
}
#[test]
fn shutdown_preempts_saturated_outbox_and_aborts_next_dispatch() {
    let mut p = panel();
    let (tx, rx) = crossbeam_channel::bounded(1);
    p.tx = tx;
    p.tx.try_send(Job::Measure(77)).unwrap();
    p.on_exit();
    let (events, ev) = unbounded();
    worker_main(
        rx,
        events,
        p.waveform_pipeline.clone(),
        p.admission.shutdown.clone(),
    );
    assert!(ev.is_empty());
}
#[test]
fn duplicates_and_clear_barrier_cover_bus_and_history() {
    let mut p = panel();
    let ctx = egui::Context::default();
    let bus = crate::backend::EventBus::new();
    p.handle_event(&ctx, session(1, InstrumentKind::DcSource, "A"));
    let (events, rx) = unbounded();
    p.rx = rx;
    let args = json!({"device_id":1});
    assert!(p.api_measure(&args).ok);
    assert!(!p.api_measure(&args).ok);
    p.clear_device_samples(1, "A");
    let seq = bus.next_seq();
    events.send(reading(1, "A", 45.)).unwrap();
    p.pump_with_bus(&ctx, Some(&bus));
    assert_eq!(bus.next_seq(), seq);
    assert_eq!(p.samples.count(1), 0);
    assert!(p.latest.is_empty());
    assert!(p.api_measure(&args).ok);
    events.send(reading(1, "A", 9.)).unwrap();
    p.pump_with_bus(&ctx, Some(&bus));
    assert!(bus.next_seq() > seq);
    assert_eq!(p.samples.last(1).unwrap().value, Some(9.));
}
#[test]
fn same_address_sessions_errors_and_clears_are_isolated() {
    let mut p = panel();
    let ctx = egui::Context::default();
    for (id, r) in [(1, "A"), (2, "C")] {
        p.handle_event(&ctx, session(id, InstrumentKind::DcSource, r));
        p.handle_event(&ctx, reading(id, r, 1.));
    }
    p.handle_event(&ctx, Event::Disconnected(1));
    p.handle_event(&ctx, session(3, InstrumentKind::DcSource, "A"));
    p.handle_event(&ctx, reading(1, "A", 3.));
    p.handle_event(
        &ctx,
        Event::Error {
            op: Op::Measure,
            id: Some(1),
            job_id: None,
            message: "late".into(),
        },
    );
    assert_eq!(p.samples.count(1), 1);
    assert_eq!(p.samples.count(3), 0);
    p.handle_event(&ctx, reading(3, "A", 4.));
    assert_eq!(p.samples.last(3).unwrap().value, Some(4.));
    p.clear_device_samples(3, "A");
    assert_eq!(p.samples.count(1), 1);
    assert_eq!(p.samples.count(2), 1);
    assert_eq!(p.latest.len(), 1);
}
#[test]
fn batch_stops_after_first_failure_and_unknown_worker_never_replays() {
    let mut calls = 0;
    let result = dispatch::batch(vec![ControlCommand::Clear; 3], |_| {
        calls += 1;
        if calls == 2 {
            Err("simulated timeout".into())
        } else {
            Ok(None)
        }
    });
    assert_eq!(calls, 2);
    assert!(result.unwrap_err().contains("1/3"));
    let mut p = panel();
    let ctx = egui::Context::default();
    p.handle_event(&ctx, session(1, InstrumentKind::ElectronicLoad, "L"));
    let (tx, rx) = crossbeam_channel::bounded(1);
    p.tx = tx;
    p.dispatch_scope_commands(1, vec![ControlCommand::LoadInput(true)]);
    let Job::Command {
        job_id: Some(job), ..
    } = rx.try_recv().unwrap()
    else {
        panic!()
    };
    p.worker = thread::spawn(|| {});
    while !p.worker.is_finished() {
        thread::yield_now();
    }
    p.pump(&ctx);
    assert!(p.admission.offline && p.devices.is_empty());
    let result = p.completed_jobs.lookup(job).unwrap();
    assert!(!result.ok);
    assert_eq!(result.detail["outcome"], "unknown");
    p.handle_event(
        &ctx,
        Event::CommandDone {
            id: 1,
            job_id: Some(job),
            response: None,
        },
    );
    assert_eq!(p.job_results.len(), 1);
    assert!(rx.is_empty());
}
#[test]
fn intent_and_receipts_are_not_observations() {
    let mut p = panel();
    let ctx = egui::Context::default();
    let (tx, rx) = unbounded();
    p.tx = tx;
    for (id, k, cmd) in [
        (
            1,
            InstrumentKind::DcSource,
            ControlCommand::SourceOutput {
                channel: 1,
                enabled: true,
            },
        ),
        (
            2,
            InstrumentKind::ElectronicLoad,
            ControlCommand::LoadInput(true),
        ),
    ] {
        p.handle_event(&ctx, session(id, k, "TEST"));
        let snap = |p: &InstrumentControlPanel| {
            p.api_device_snapshot(Lang::En, &p.devices[id as usize - 1], true)
        };
        let state = |p: &InstrumentControlPanel| {
            if id == 1 {
                snap(p)["output_requests"][0].clone()
            } else {
                snap(p)["input_request"].clone()
            }
        };
        assert!(state(&p)["desired"].is_null());
        for success in [true, false] {
            p.dispatch_scope_commands(id, vec![cmd.clone()]);
            let Job::Command { job_id, .. } = rx.recv().unwrap() else {
                panic!()
            };
            assert_eq!(state(&p)["dispatch"], "queued");
            p.handle_event(
                &ctx,
                if success {
                    Event::CommandDone {
                        id,
                        job_id,
                        response: None,
                    }
                } else {
                    Event::Error {
                        op: Op::Other,
                        id: Some(id),
                        job_id,
                        message: "timeout".into(),
                    }
                },
            );
            assert_eq!(
                state(&p)["dispatch"],
                if success { "sent" } else { "unknown" }
            );
            assert!(state(&p)["observed"].is_null());
            assert!(!matches!(
                snap(&p)["status_key"].as_str(),
                Some("output" | "sink")
            ));
        }
    }
}
#[test]
fn unrelated_errors_do_not_release_capture_measure_or_poll() {
    let mut p = panel();
    let ctx = egui::Context::default();
    p.handle_event(&ctx, session(1, InstrumentKind::Oscilloscope, "A"));
    p.devices[0].capabilities.screenshot = true;
    let (tx, _rx) = unbounded();
    p.tx = tx;
    let capture = p.agent_capture(&json!({"device_id":1}));
    assert!(capture.ok);
    let job_id = capture.data["job_id"].as_u64();
    p.rtt_pending.insert(1);
    p.measurement_pending.insert(1);
    p.handle_event(
        &ctx,
        Event::Error {
            op: Op::Scan,
            id: None,
            job_id: None,
            message: "scan failed".into(),
        },
    );
    p.handle_event(
        &ctx,
        Event::Error {
            op: Op::Other,
            id: Some(1),
            job_id: None,
            message: "other".into(),
        },
    );
    assert_eq!(p.busy_device, Some(1));
    assert!(p.rtt_pending.contains(&1) && p.measurement_pending.contains(&1));
    p.handle_event(
        &ctx,
        Event::Error {
            op: Op::Other,
            id: Some(1),
            job_id,
            message: "failed".into(),
        },
    );
    assert!(p.busy_device.is_none() && p.measurement_pending.contains(&1));
    assert!(!p.completed_jobs.lookup(job_id.unwrap()).unwrap().ok);
}

#[test]
fn outbox_backpressure_delivers_every_demo_receipt() {
    let (tx, jobs) = crossbeam_channel::bounded(12);
    let (events, rx) = crossbeam_channel::bounded(1);
    let (pipeline, _) = unbounded();
    let worker = thread::spawn(move || worker_loop(jobs, events, pipeline));
    tx.send(Job::ConnectDemo {
        id: 5,
        kind: InstrumentKind::Oscilloscope,
    })
    .unwrap();
    for job in 1..=8 {
        tx.try_send(Job::Command {
            id: 5,
            command: ControlCommand::RawQuery("*IDN?".into()),
            job_id: Some(job),
        })
        .unwrap();
    }
    tx.send(Job::Shutdown).unwrap();
    let deadline = Duration::from_secs(3);
    assert!(matches!(
        rx.recv_timeout(deadline),
        Ok(Event::Connected { .. })
    ));
    for n in 1..=8 {
        assert!(
            matches!(rx.recv_timeout(deadline),Ok(Event::CommandDone{job_id:Some(j),..}) if j==n)
        );
    }
    worker.join().unwrap();
}
#[test]
fn failed_pipeline_does_not_finish_an_unrelated_job() {
    let mut p = panel();
    let ctx = egui::Context::default();
    p.handle_event(&ctx, session(1, InstrumentKind::Oscilloscope, "A"));
    p.admission.pending.insert(1, (1, "waveform_source"));
    p.admission.pending.insert(2, (1, "command"));
    p.waveform_source_job = Some(1);
    p.begin_busy(1, "saving");
    p.pipeline_worker = thread::spawn(|| {});
    while !p.pipeline_worker.is_finished() {
        thread::yield_now();
    }
    p.pump(&ctx);
    assert!(p.admission.pipeline_down && p.busy_device.is_none());
    assert!(p.admission.pending.contains_key(&2));
    assert!(!p.completed_jobs.lookup(1).unwrap().ok);
    assert_eq!(p.device_count(), 1);
}
