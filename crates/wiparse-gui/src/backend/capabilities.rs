//! External desktop contract. Keep the internal model's platform allowlist independent.
use serde_json::{json, Value};
use wiparse_core::{engineering_agent, platform_api};

const ENGINEERING: &[&str] = &[
    "serial.inspect",
    "log.files",
    "log.analyze",
    "wave.channels",
    "wave.measure",
    "wave.timing",
    "wave.decode",
    "wave.frames",
    "data.inspect",
    "data.extract",
    "data.present",
    "data.statistics",
    "report.inspect",
    "report.read",
    "report.search",
    "calc.inspect",
    "calc.evaluate",
    "calc.apply",
    "testing.status",
    "testing.cases",
];
const DESKTOP:&[(&str,&str)]=&[
 ("data.open","{path}; open a user-approved local text file, then poll data.open.status with load_id"),
 ("data.open.status","{load_id}; check pending before data.extract; an unsuccessful load retains the previous view"),
 ("serial.view","{}; active tab, view_id, original line numbers, search progress"),
 ("serial.search","{view_id,query}; refresh serial.view until search_pending=false"),
 ("serial.jump","{view_id,line}; absolute 1-based line"),
 ("serial.plot","{view_id,scope:all|range|selection|search,first_line?,last_line?,fields?:[{name,rule,unit?}]}; range inclusive 1-based. 1..8 fields, omit to detect. key:Vin, json:/v, csv:2, ws:2 or re: capture. Native units mV mA mW °C Hz. Poll serial.plot.status with plot_id."),
 ("serial.plot.status","{view_id,plot_id?,offset?:0,limit?:32,channel?:0}; detected fields, counts, min/max and optional [line,value] samples; offsets index samples per channel"),
 ("wave.decode.status","{generation}; poll until pending=false"),
 ("data.statistics.next","{cursor}; advance an in-memory analysis slice until pending=false"),
];
pub(super) fn analysis_method(name: &str) -> bool {
    ENGINEERING.contains(&name) || DESKTOP.iter().any(|&(m, _)| name == m)
}
pub(super) fn is_stateful(name: &str) -> bool {
    name == "serial.status" || platform_api::is_stateful(name) || analysis_method(name)
}
pub fn capabilities_json() -> Value {
    let mut v = platform_api::capabilities_json();
    let rows = v["methods"].as_array_mut().unwrap();
    rows.extend([
 json!({"method":"ui.report.browser","schema":"Deprecated. Use ui.project.select and ui.report.open","params":{},"stateful":true}),
 json!({"method":"ui.test_tool.browser","params":{"dir":"plugins"},"stateful":true}),
 json!({"method":"ui.test_tool.run","params":{"id":"plugin-id","preflight":true},"stateful":true}),
 json!({"method":"ui.test_tool.stop","params":{},"stateful":true}),
 json!({"method":"events.page","params":{"since_seq":0,"limit":32},"schema":"limit 1..128; continue with epoch and since_seq=next_seq; gap indicates missing history"}),
 ]);
    for row in rows.iter_mut() {
        if row["method"] == "ui.project.list" {
            row["schema"] =
                json!("Refreshes and persists current project selection. Requires action mode.");
        }
        if row["method"] == "instrument.job.get" {
            row["schema"] = json!("Use job_id and job_session from same command receipt");
        }
        if row["method"] == "wave.session" {
            row["params"]["offset"] = json!(0);
            row["params"]["limit"] = json!(500);
        }
        if row["method"] == "log.lines.get" {
            row["schema"]=json!("tab_id or port, optional view_id, zero-based from_row; resume next_row; check dropped and truncated");
        }
    }
    for &method in ENGINEERING {
        if let Some(t) = engineering_agent::tool(method) {
            rows.push(json!({"method":method,"schema":t.schema,"page":t.page,"stateful":true}));
        }
    }
    for &(method, schema) in DESKTOP {
        rows.push(json!({"method":method,"schema":schema,"stateful":true}));
    }
    v["desktop_contract"] = json!(1);
    v
}

#[test]
fn mcp_engineering_methods_have_host_validators() {
    for &name in ENGINEERING {
        assert!(engineering_agent::tool(name).is_some(), "{name}");
    }
    for row in capabilities_json()["methods"].as_array().unwrap() {
        if row["stateful"] == true {
            assert!(is_stateful(row["method"].as_str().unwrap()), "{row}");
        }
    }
}
