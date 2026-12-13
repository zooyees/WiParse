//! Display-only projections. Never grant a capability, enqueue a call or serialize a session.
use super::{text, Lang};
use serde_json::{json, Value};
use wiparse_core::ai::{skills, usage::Usage};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    Engineering,
    Summary,
    Report,
    Serial,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Outbound,
    Approval,
    Unknown,
    Monitor,
    Test,
    Host,
    Model,
    Paused,
    Input,
    Blocked,
    Queued,
    Results,
    Partial,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Route {
    #[default]
    None,
    Text,
    Native,
    Json,
    MonitorJson,
}
impl Owner {
    pub fn title(self, l: Lang) -> &'static str {
        match self {
            Self::Engineering => text(l, "工程任务", "Engineering"),
            Self::Summary => text(l, "摘要对话", "Summary"),
            Self::Report => text(l, "报告助手", "Report"),
            Self::Serial => text(l, "串口助手", "Serial"),
        }
    }
}
impl Phase {
    pub fn title(self, l: Lang) -> &'static str {
        match self {
            Self::Idle => text(l, "空闲", "Idle"),
            Self::Outbound => text(l, "审阅外发", "Review request"),
            Self::Approval => text(l, "确认具体动作", "Review action"),
            Self::Unknown => text(
                l,
                "结果未知，先核对设备，勿重放",
                "Unknown outcome · verify before retry",
            ),
            Self::Monitor => text(l, "自动监控", "Monitoring"),
            Self::Test => text(l, "后台测试", "Background test"),
            Self::Host => text(l, "宿主处理中", "Host working"),
            Self::Model => text(l, "等待服务", "Waiting for service"),
            Self::Paused => text(l, "已暂停", "Paused"),
            Self::Input => text(l, "待补充", "Input needed"),
            Self::Blocked => text(l, "受阻，查看详情", "Blocked · check details"),
            Self::Queued => text(l, "排队中", "Queued"),
            Self::Results => text(l, "查看结果", "Results"),
            Self::Partial => text(l, "部分完成", "Partial"),
        }
    }
    pub fn attention(self) -> bool {
        matches!(
            self,
            Self::Approval | Self::Outbound | Self::Unknown | Self::Paused | Self::Input
        )
    }
}
pub(crate) struct Card {
    pub owner: Owner,
    pub phase: Phase,
    pub queue: usize,
    pub steps: usize,
    pub route: Route,
    pub usage: Usage,
    pub elapsed: Option<u64>,
    pub first: Option<u64>,
    pub monitor: bool,
    pub testing: bool,
    pub page: Option<String>,
}
impl Card {
    pub fn new(owner: Owner, phase: Phase) -> Self {
        Self {
            owner,
            phase,
            queue: 0,
            steps: 0,
            route: Route::None,
            usage: Usage::default(),
            elapsed: None,
            first: None,
            monitor: false,
            testing: false,
            page: None,
        }
    }
    pub fn line(&self, l: Lang) -> String {
        let mut s = format!("{} · {}", self.owner.title(l), self.phase.title(l));
        if let Some(p) = &self.page {
            let page = page_label(p, l);
            s += &format!(" · {page}");
        }
        if self.queue > 0 {
            s += &format!(" · {} {}", text(l, "排队", "Queue"), self.queue);
        }
        if self.monitor && self.phase != Phase::Monitor {
            s += &format!(" · {}", Phase::Monitor.title(l));
        }
        if self.testing && self.phase != Phase::Test {
            s += &format!(" · {}", Phase::Test.title(l));
        }
        s
    }
    // No dynamic strings (even source names, error identifiers and provider URLs are excluded).
    pub fn diagnostic(&self, t: &Totals) -> String {
        json!({"session":format!("{:?}",self.owner),"phase":format!("{:?}",self.phase),"channel":format!("{:?}",self.route),
 "steps":self.steps,"queue":self.queue,"elapsed_ms":self.elapsed,"first_evidence_ms":self.first,
 "monitor":self.monitor,"background_test":self.testing,"usage":self.usage,"unreported":self.usage.responses.saturating_sub(self.usage.reported_responses),
 "evidence":{"available":t.ok,"partial":t.partial,"error":t.error,"unverified":t.unknown,"historical":t.old,"simulated":t.sim,"declared_live":t.live,"source_unknown":t.unclassified}}).to_string()
    }
    pub fn controls(&self, ui: &mut egui::Ui, l: Lang, t: &Totals) {
        ui.horizontal_wrapped(|ui| {
            ui.strong(self.line(l));
            if ui
                .small_button(text(l, "复制脱敏诊断", "Copy safe diagnostics"))
                .clicked()
            {
                ui.ctx().copy_text(self.diagnostic(t));
            }
        });
        if self.route != Route::None && (self.usage.responses > 0 || self.usage.failed_attempts > 0)
        {
            ui.weak(format!(
                "{:?} · {} {}/{} · {} {}",
                self.route,
                text(l, "用量上报", "Usage reported"),
                self.usage.reported_responses,
                self.usage.responses,
                "tokens",
                self.usage
                    .total_tokens
                    .map_or("?".into(), |v| v.to_string())
            ));
        }
        if self.phase == Phase::Host && t.ok + t.partial + t.error + t.unknown == 0 {
            return;
        }
        if self.owner == Owner::Summary
            || self.phase == Phase::Idle
                && t.old == 0
                && t.ok + t.partial + t.error + t.unknown == 0
        {
            return;
        }
        ui.label(format!(
            "{} {}   ·   {} {}   ·   {} {}   ·   {} {}   ·   {} {}",
            text(l, "已取证", "Evidence"),
            t.ok,
            text(l, "部分", "Partial"),
            t.partial,
            text(l, "失败", "Failed"),
            t.error,
            text(l, "未证实", "Unverified"),
            t.unknown,
            text(l, "历史", "Historical"),
            t.old
        ));
        if t.ok + t.partial == 0 {
            ui.weak(text(
                l,
                "尚无可用证据。检查来源、读取范围和权限。",
                "No verified evidence. Check source, scope and read access.",
            ));
        } else if t.partial + t.error + t.unknown > 0 || self.phase == Phase::Partial {
            ui.weak(text(
                l,
                "覆盖不全。展开证据核对范围，补齐缺失数据后续问。",
                "Incomplete coverage. Check evidence ranges and supply missing data.",
            ));
        }
        if t.ok + t.partial > 0 {
            ui.weak(text(
                l,
                "调用成功不代表产品合格。实测标记仅为来源声明。",
                "Tool success is not a verdict. Live labels are source claims.",
            ));
        }
    }
}
#[derive(Default)]
pub(crate) struct Totals {
    ok: usize,
    partial: usize,
    error: usize,
    unknown: usize,
    old: usize,
    sim: usize,
    live: usize,
    unclassified: usize,
}
impl Totals {
    pub fn add(&mut self, l: Lang, v: &Value, current: bool) -> String {
        if !current {
            self.old += 1;
            return text(l, "历史 · 已隔离", "Historical · isolated").into();
        }
        let d = &v["data"];
        let layers = [
            v,
            d,
            &d["coverage"],
            &d["analysis"],
            &d["timeline_analysis"],
            &d["result"],
            &v["coverage"],
        ];
        let simulated = layers.iter().any(|x| {
            x["simulated"] == true
                || x["simulation_only"] == true
                || matches!(
                    x["execution_mode"].as_str().or(x["mode"].as_str()),
                    Some("simulated" | "simulation" | "mock" | "demo")
                )
        });
        let live = layers.iter().any(|x| {
            matches!(
                x["execution_mode"].as_str(),
                Some("live" | "hardware" | "real")
            )
        });
        let origin = if simulated {
            self.sim += 1;
            text(l, "模拟", "Simulated")
        } else if live {
            self.live += 1;
            text(l, "声明实测", "Declared live")
        } else {
            self.unclassified += 1;
            text(l, "来源未知", "Unknown origin")
        };
        let state = if layers.iter().any(|x| {
            x["execution_state"]
                .as_str()
                .is_some_and(|s| s.starts_with("unknown"))
        }) {
            self.unknown += 1;
            text(l, "结果未知，先核对", "Unknown · verify first")
        } else if v["ok"] == false || v["error"].is_string() {
            self.error += 1;
            text(l, "失败", "Failed")
        } else if v["ok"] != true {
            self.unknown += 1;
            text(l, "未证实", "Unverified")
        } else if layers.iter().any(|x| {
            x["complete"] == false
                || x["reached_eof"] == false
                || !x["continuation"].is_null()
                || x["truncated"] == true
                || x["partial"] == true
                || x["has_more"] == true
                || !x["next_cursor"].is_null()
                || !x["next_offset"].is_null()
        }) {
            self.partial += 1;
            text(l, "部分读取", "Partial read")
        } else {
            self.ok += 1;
            text(l, "已取得", "Received")
        };
        format!("{state} · {origin}")
    }
}

pub(crate) fn preflight(
    question: &str,
    page: &str,
    sources: skills::RouteSources,
    project: Option<bool>,
    device: Option<bool>,
    methods: &[&str],
) -> Vec<skills::RouteCandidate> {
    if no_tools(question) {
        return Vec::new();
    }
    skills::contextual_candidates_scoped(question, page, sources, project, device, methods)
}
// Ambiguous suggestions stay suggestions. Explicit multi-source goals opt into only read tools.
pub(crate) fn automatic(q: &str, rows: &[skills::RouteCandidate]) -> Vec<String> {
    if no_tools(q) {
        return vec![];
    }
    let composite = matches!(
        q.trim().split_once('\n').map(|v| v.0),
        Some("联合取证" | "Correlate sources")
    );
    if rows.len() != 1 && !composite {
        return vec![];
    }
    rows.iter()
        .filter(|r| {
            r.missing.is_empty()
                && (!composite || matches!(r.skill.id, "serial_log" | "waveform" | "test_result"))
                && !skills::skill_excluded(q, r.skill.id)
        })
        .map(|r| r.skill.id.to_owned())
        .collect()
}

pub(crate) fn goal_menu(ui: &mut egui::Ui, l: Lang, page: &str, serial: bool, prompt: &mut String) {
    let mut add =
        |prefix: &str, zh: &'static str, en: &'static str, z: &'static str, e: &'static str| {
            let response = ui.button(text(l, zh, en));
            #[cfg(test)]
            if en == "Correlate sources" {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(egui::Id::new("audit.goal"), response.rect));
            }
            if response.clicked() {
                let goal = format!("{}{}\n{}", prefix, text(l, zh, en), text(l, z, e));
                if prompt.trim().is_empty() {
                    *prompt = goal;
                } else {
                    *prompt = format!("{goal}\n{prompt}");
                }
                ui.close_menu();
            }
        };
    if serial {
        add(
            "",
            "排查串口异常",
            "Investigate serial log",
            "1. 统计事件并定位上下文\n2. 区分触发与重复，列行号和覆盖缺口",
            "1. Count events and inspect context\n2. Group duplicates and cite lines and gaps",
        );
        add(
            "【审阅串口任务】",
            "审阅串口快照",
            "Review serial snapshot",
            "核对保留行和异常范围，列证据",
            "Check retained rows and cite anomalies",
        );
        return;
    }
    match page {
        "waveform" => {
            add(
                "【审阅波形任务】",
                "审阅波形测量",
                "Review waveform",
                "1. 检查游标区间\n2. 测量并列出单位和误差",
                "1. Check cursor interval\n2. Measure with units and uncertainty",
            );
            add(
                "【审阅协议任务】",
                "审阅协议帧",
                "Review protocol frames",
                "1. 核对解码范围\n2. 列出异常帧和依据",
                "1. Verify decode range\n2. Cite anomalous frames",
            );
        }
        "calculator" => {
            add(
                "【审阅计算任务】",
                "审阅计算",
                "Review calculation",
                "核对公式、输入与单位",
                "Verify inputs, formula and units",
            );
            add(
                "【计算器快照】",
                "计算器快照",
                "Calculator snapshot",
                "复核计算上下文",
                "Check calculation context",
            );
        }
        "data_analysis" => {
            add(
                "【审阅数据任务】",
                "审阅曲线统计",
                "Review series",
                "1. 核对字段与单位\n2. 统计范围和缺失",
                "1. Verify fields and units\n2. Check range and gaps",
            );
            add(
                "【数据视图快照】",
                "数据快照",
                "Data snapshot",
                "核对当前视图与采样范围",
                "Check view and sample range",
            );
        }
        "test_tool" => add(
            "【测试工作区快照】",
            "工作区快照",
            "Workspace snapshot",
            "检查测试选择和预检缺口",
            "Check selection and preflight gaps",
        ),
        "test_report" => add(
            "",
            "复核测试报告",
            "Inspect test report",
            "1. 逐页读取并引用行号\n2. 列异常和缺失证据，保留原判定",
            "1. Read pages and cite lines\n2. List gaps and anomalies, preserve verdict",
        ),
        "instruments" => add(
            "",
            "核对仪器状态",
            "Inspect instrument status",
            "仅检查已连接设备，列缺失读数，禁止控制",
            "Check connected devices only. List missing values. Do not control equipment.",
        ),
        _ => add(
            "",
            "分析串口日志",
            "Analyze serial log",
            "定位异常，按时间归并并引用行号",
            "Locate and group anomalies with line references",
        ),
    }
    if matches!(page, "calculator" | "data_analysis") {
        add(
            "【计算器与数据视图】",
            "联合快照",
            "Paired snapshots",
            "核对单位换算",
            "Check unit conversions",
        );
    }
    add("","联合取证","Correlate sources","1. 读取串口日志、波形、测试报告\n2. 引用证据编号，缺失项标为部分完成\n3. 无共同时间基准不推断因果，禁止控制设备","1. Read serial log, waveform and test report\n2. Cite evidence IDs and mark missing sources as partial\n3. Avoid causal claims without a shared clock. Do not control devices.");
}

pub(crate) fn plan_row(
    ui: &mut egui::Ui,
    l: Lang,
    row: &skills::RouteCandidate,
    chosen: bool,
    routed: bool,
) {
    let id = row.skill.id;
    let name = if l == Lang::Zh {
        row.skill.title
    } else {
        skills::english_title(id)
    };
    let effect = skills::contract(id).map_or("", |c| c.effect);
    let info = if chosen {
        text(l, "已选", "Selected")
    } else if routed {
        text(l, "自动", "Auto")
    } else {
        text(l, "建议", "Suggested")
    };
    let reason = row
        .missing
        .iter()
        .map(|r| {
            if l == Lang::Zh {
                *r
            } else {
                skills::english_missing(r)
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let impact = if effect == "read" {
        text(l, "只读取证", "Read evidence")
    } else {
        text(l, "涉及操作，逐次确认", "Action · approval required")
    };
    ui.label(format!("{info} · {name} · {impact}  {reason}"));
}

pub(crate) fn no_tools(question: &str) -> bool {
    let q = question.to_lowercase();
    skills::explanatory_only(question)
        || [
            "不要使用工具",
            "禁止调用工具",
            "禁止读取任何数据",
            "do not call tools",
            "do not use tools",
            "do not read any data",
            "don't use tools",
        ]
        .iter()
        .any(|x| q.contains(x))
}

// A bare continuation inherits the last turn's restriction. An explicit new
// request is evaluated independently, including after a conceptual question.
pub(crate) fn plain_continue(q: &str) -> bool {
    matches!(
        q.trim()
            .trim_end_matches(['。', '.', '!', '！'])
            .to_ascii_lowercase()
            .as_str(),
        "继续" | "请继续" | "继续解释" | "continue" | "please continue" | "go on"
    )
}

pub(crate) fn page_label(p: &str, l: Lang) -> &'static str {
    match p {
        "test_report" => text(l, "测试报告", "Reports"),
        "test_tool" => text(l, "集成测试", "Testing"),
        "serial" => text(l, "串口", "Serial"),
        "waveform" => text(l, "波形", "Waveform"),
        "data_analysis" => text(l, "数据", "Data"),
        "calculator" => text(l, "计算器", "Calculator"),
        _ => text(l, "仪表", "Instruments"),
    }
}
