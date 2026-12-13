use super::design::*;
use super::*;

pub(super) fn scan(panel: &mut InstrumentControlPanel, lang: Lang) {
    #[cfg(test)]
    if std::env::var_os("WIPARSE_INSTRUMENT_AUDIT").is_some(){panic!("scan prohibited in native audit")}
    if panel.try_job(Job::Scan{library:panel.visa_library.clone(),timeout_ms:panel.timeout_ms}).is_ok(){
        panel.status=text(lang,"正在查找设备…","Looking for devices…").into();
    }
}

pub(super) fn sidebar(
    panel: &mut InstrumentControlPanel,
    ui: &mut egui::Ui,
    lang: Lang,
    t: &Tokens,
) {
    Frame::NONE
        .fill(t.panel_bg)
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ui.set_min_height(ui.available_height());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(text(lang, "仪器", "Instruments"))
                        .size(17.0)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if (panel.show_overview() && !panel.devices.is_empty() || !panel.show_overview() && panel.active_device_index().is_some()) && ui
                        .add_enabled(
                            !panel.scanning,
                            egui::Button::new(text(lang, "查找设备", "Scan devices")).stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        scan(panel, lang);
                    }
                    if panel.scanning {
                        ui.spinner();
                    }
                });
            });
            ui.add_space(4.0);
            if nav_row(
                ui,
                t,
                None,
                text(lang, "设备总览", "All instruments"),
                &format!(
                    "{} {}",
                    panel.devices.len(),
                    text(lang, "个会话", "sessions")
                ),
                panel.show_overview(),
                false,
            )
            .clicked()
            {
                panel.select_overview();
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(text(lang, "设备", "DEVICES"))
                    .size(11.0)
                    .color(t.text_muted),
            );
            ui.add_space(4.0);
            let mut picked = None;
            let height = (ui.available_height() - 46.0).max(40.0);
            egui::ScrollArea::vertical()
                .id_salt("instrument-source-list")
                .max_height((height-18.).max(40.))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let kinds=KINDS.map(|k|k.0);
                    for kind in kinds {
                        let devices: Vec<_> =
                            panel.devices.iter().filter(|d| d.kind == kind).collect();
                        if devices.is_empty() {
                            if nav_row(
                                ui,
                                t,
                                Some(kind),
                                instrument_name(lang, kind),
                                text(lang, "未连接", "Not connected"),
                                !panel.show_overview() && panel.selected_kind == kind,
                                false,
                            )
                            .clicked()
                            {
                                picked = Some((kind, None));
                            }
                        } else {
                            if ui.small_button(format!("+ {}",instrument_name(lang,kind))).clicked(){
                                panel.selected_kind=kind;panel.selected_id=None;panel.overview_open=false;panel.admission.editing=true;panel.admission.focus=None;
                            }
                            for d in devices {
                                let demo = d.resource.starts_with("DEMO::")
                                    || d.resource.contains("serial=DEMO");
                                let detail = if demo {
                                    format!("#{} · {} · {}",d.id,text(lang,"模拟","Demo"),d.identity.model)
                                } else {
                                    format!("#{} · {}",d.id,d.identity.model)
                                };
                                if nav_row(
                                    ui,
                                    t,
                                    Some(kind),
                                    instrument_name(lang, kind),
                                    &detail,
                                    !panel.show_overview()
                                        && panel.selected_kind == kind
                                        && panel.selected_id == Some(d.id),
                                    !demo,
                                ).on_hover_text(panel.display_address(d))
                                .clicked()
                                {
                                    picked = Some((kind, Some(d.id)));
                                }
                            }
                        }
                        ui.add_space(2.0);
                    }
                });
            if let Some((kind, id)) = picked {
                panel.select_kind(kind);
                if id.is_some() {
                    panel.selected_id = id;
                }
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("WiParse · {}", env!("CARGO_PKG_VERSION")))
                    .size(11.0)
                    .color(t.text_muted),
            );
            let status = format!(
                "{} {}",
                panel.devices.len(),
                text(lang, "个已连接会话", "connected sessions")
            );
            ui.add(
                egui::Label::new(RichText::new(status).size(11.0).color(t.text_muted)).truncate(),
            )
            .on_hover_text(panel.display_status(lang));
            ui.add(egui::Label::new(RichText::new(panel.display_status(lang)).size(11.).color(t.text_primary)).truncate()).on_hover_text(panel.display_status(lang));
        });
}

pub(super) fn header(
    panel: &mut InstrumentControlPanel,
    ui: &mut egui::Ui,
    lang: Lang,
    t: &Tokens,
    index: usize,
) {
    let d = &panel.devices[index];
    let id = d.id;
    let width = ui.available_width();
    let (r, _) = ui.allocate_exact_size(egui::vec2(width, 76.0), egui::Sense::hover());
    let has_tabs = d.kind != InstrumentKind::DcSource;
    let tabs_width = (width * 0.46).min(370.0);
    let tabs_left = (r.right() - 100.0 - tabs_width).max(r.left());
    let title_rect = Rect::from_min_max(
        r.min + egui::vec2(6.0, 2.0),
        egui::pos2(
            (if has_tabs {
                tabs_left - 12.0
            } else {
                r.right() - 90.0
            })
            .max(r.left() + 1.0),
            r.bottom(),
        ),
    );
    theme::scope_in_allocated_rect(
        ui,
        egui::UiBuilder::new()
            .max_rect(title_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_clip_rect(title_rect.intersect(ui.clip_rect()));
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(
                RichText::new(instrument_name(lang, d.kind))
                    .size(12.0)
                    .color(t.text_muted),
            );
            ui.add(
                egui::Label::new(RichText::new(format!("#{} · {}",d.id,d.identity.model)).size(20.0).strong()).truncate(),
            );
            let demo = d.resource.starts_with("DEMO::") || d.resource.contains("serial=DEMO");
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{}  ·  {}",
                        panel.display_address(d),
                        if demo {
                            text(lang, "模拟设备", "Simulated device")
                        } else {
                            text(lang, "会话已连接", "Session connected")
                        }
                    ))
                    .size(11.0)
                    .color(t.text_muted),
                )
                .truncate(),
            )
            .on_hover_text(format!("{}\n{}", d.resource, d.identity.serial));
        },
    );
    if has_tabs {
        let key = egui::Id::new(("instrument-task", id));
        let mut tab = ui.ctx().data_mut(|d| d.get_temp::<u8>(key).unwrap_or(0));
        let old = tab;
        let rect = Rect::from_min_size(
            egui::pos2(tabs_left, r.top() + 18.0),
            egui::vec2(tabs_width, 34.0),
        );
        theme::scope_in_allocated_rect(
            ui,
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                ui.push_id(("instrument-header-tabs", id), |ui| {
                    segments(
                        ui,
                        t,
                        "workspace-mode",
                        &mut tab,
                        &[
                            text(lang, "控制台", "Console"),
                            text(lang, "采集记录", "Capture"),
                            text(lang, "设备信息", "Device"),
                        ],
                    );
                });
            },
        );
        ui.ctx().data_mut(|d| d.insert_temp(key, tab));
        if tab != old && panel.devices[index].kind == InstrumentKind::Oscilloscope {
            panel.scope_heavy_defer_frames = 2;
        }
    }
    let actions = Rect::from_min_max(
        egui::pos2((r.right() - 84.0).max(r.left()), r.top() + 18.0),
        r.max,
    );
    theme::scope_in_allocated_rect(
        ui,
        egui::UiBuilder::new()
            .max_rect(actions)
            .layout(egui::Layout::top_down(egui::Align::Max)),
        |ui| {
            if ui.add_enabled(!panel.admission.closing.contains(&id),egui::Button::new(text(lang,"断开","Disconnect"))).clicked(){
                let _=panel.try_job(Job::Disconnect(id));
            }
        },
    );
}

pub(super) fn connection(
    panel: &mut InstrumentControlPanel,
    ui: &mut egui::Ui,
    lang: Lang,
    t: &Tokens,
) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(instrument_name(lang, panel.selected_kind))
            .size(24.0)
            .strong(),
    );
    ui.label(
        RichText::new(text(
            lang,
            "选择设备，建立仪表会话。",
            "Choose a device to establish a session.",
        ))
        .color(t.text_muted),
    );
    ui.add_space(4.0);
    egui::ScrollArea::vertical().show(ui, |ui| {
        let width = ui.available_width().min(640.);
        ui.allocate_ui_with_layout(egui::vec2(width, 0.), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(width);
            section(
                ui,
                t,
                text(lang, "连接设备", "Connect an instrument"),
                "",
                |ui| {
                    let slot = instrument_kind_slot(panel.selected_kind);
                    property(ui, t, text(lang, "设备地址", "Resource"), |ui| {
                        if field(
                            ui,
                            &mut panel.resource_inputs[slot],
                            "USB / TCPIP / probe:// …",
                        ).changed(){panel.admission.focus=None;}

                    });
                    ui.add_space(4.0);
                    action_group(ui, 2, |ui| {
                        let ready=panel.resolve_card_resource(panel.selected_kind).is_some_and(|a|panel.target_state(&a).is_none())&&!panel.admission.offline;
                        let connect=action_enabled(ui,t,text(lang,"连接","Connect"),true,ready);
                        #[cfg(test)] ui.ctx().data_mut(|d|d.insert_temp(egui::Id::new("audit.connect"),connect.rect));
                        if connect.clicked() {
                            panel.begin_connect(panel.selected_kind, lang);
                        }
                        if action_enabled(ui, t, text(lang, "查找设备", "Discover"), false, !panel.scanning).clicked() {
                            scan(panel, lang);
                        }
                    });
                },
            );
        });
        let slot=instrument_kind_slot(panel.selected_kind);
        let typed=panel.resource_inputs[slot].trim().to_owned();
        let choices:Vec<_>=panel.resources.iter().filter(|r|r.kind==Some(panel.selected_kind)||r.kind.is_none()||r.kind==Some(InstrumentKind::Generic)).cloned().collect();
        let tip=match panel.target_state(&typed){
            Some("pending")=>text(lang,"正在连接","Connecting"),
            Some("closing")=>text(lang,"正在断开","Disconnecting"),
            Some(_)=>text(lang,"此地址已连接","Already connected"),
            None if typed.is_empty()=>text(lang,"请点选下方地址或手动输入","Select a resource below or enter an address"),
            None=>text(lang,"连接目标","Target"),
        };
        ui.allocate_ui_with_layout(egui::vec2(width,0.),egui::Layout::top_down(egui::Align::Min),|ui|{
            ui.set_width(width);
            ui.add(egui::Label::new(RichText::new(format!("{tip}  {typed}")).color(t.text_primary)).wrap());
            if !choices.is_empty(){
                section(ui,t,text(lang,"已发现","Discovered"),"",|ui|{
                    for (index,r) in choices.iter().enumerate(){
                        let state=match panel.target_state(&r.address){
                            Some("pending")=>text(lang,"连接中","Connecting"),
                            Some("closing")=>text(lang,"断开中","Disconnecting"),
                            Some(_)=>text(lang,"已连接","Connected"),
                            None if r.probe_error.is_some()=>text(lang,"探测失败","Probe failed"),
                            None if r.kind.is_none()||r.kind==Some(InstrumentKind::Generic)=>text(lang,"未识别","Unidentified"),
                            None=>text(lang,"可选择","Available"),
                        };
                        let name=r.identity.as_ref().map_or(r.transport.as_str(),|i|i.model.as_str());
                        let mut label=format!("{name}  ·  {state}
{}",r.address);
                        if let Some(e)=&r.probe_error{label.push_str(&format!("
{e}"));}
                        let selected=dispatch::key(&typed)==dispatch::key(&r.address);
                        let resp=ui.push_id(index,|ui|ui.add(egui::Button::new(RichText::new(label).color(t.text_primary)).wrap().min_size(egui::vec2(ui.available_width(),44.)).fill(if selected{t.accent_soft}else{t.button_bg}).stroke(Stroke::NONE).corner_radius(6))).inner;
                        #[cfg(test)] ui.ctx().data_mut(|d|d.insert_temp(egui::Id::new(("audit.target",index)),resp.rect));
                        if resp.clicked(){panel.resource_inputs[slot]=r.address.trim().to_string();panel.admission.focus=None;}
                    }
                });
            }
            ui.add(egui::Label::new(panel.display_status(lang)).wrap());
        });
    });
}

pub(super) fn overview(
    panel: &mut InstrumentControlPanel,
    ui: &mut egui::Ui,
    lang: Lang,
    t: &Tokens,
) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(text(lang, "设备总览", "All instruments"))
            .size(24.0)
            .strong(),
    );
    ui.label(
        RichText::new(format!(
            "{} {}",
            panel.devices.len(),
            text(lang, "个设备会话", "instrument sessions")
        ))
        .color(t.text_muted),
    );
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui|{
        if ui.button(text(lang,"添加连接","Add connection")).clicked(){
            panel.overview_open=false;panel.selected_id=None;panel.admission.editing=true;panel.admission.focus=None;
        }
        let count=panel.resources.iter().filter(|r|panel.candidate(r)).count();
        if count>0 && ui.button(format!("{} ({count})",text(lang,"连接已识别设备","Connect identified"))).clicked(){
            panel.queue_connect_all(lang);
        }
    });
    let mut picked = None;
    egui::ScrollArea::vertical()
        .id_salt("instrument-overview-list")
        .show(ui, |ui| {
            panel.export_history_ui(ui,lang);
            if !panel.admission.connecting.is_empty(){for (id,addr) in &panel.admission.connecting{ui.label(format!("#{id} · {} · {addr}",text(lang,"正在连接","Connecting")));}}
            for r in &panel.resources{
                if panel.candidate(r){ui.label(format!("{} · {}",instrument_name(lang,r.kind.unwrap()),r.address));}
            }
            if panel.devices.is_empty(){
                section(
                    ui,
                    t,
                    text(lang, "开始连接", "Get connected"),
                    text(
                        lang,
                        "通过 USB 或网络连接实验室设备。",
                        "Connect your lab instruments over USB or the network.",
                    ),
                    |ui| {
                        if action_enabled(ui, t, text(lang, "查找设备", "Discover instruments"), true, !panel.scanning)
                            .clicked()
                        {
                            scan(panel, lang);
                        }
                    },
                );
            }
            let cols = if ui.available_width() >= 1050.0 {
                3
            } else if ui.available_width() >= 650.0 {
                2
            } else {
                1
            };
            for row in panel.devices.chunks(cols) {
                ui.columns(cols, |columns| {
                    for (d, ui) in row.iter().zip(columns.iter_mut()) {
                        section(
                            ui,
                            t,
                            &d.identity.model,
                            instrument_name(lang, d.kind),
                            |ui| {
                                ui.add_space(4.0);
                                let demo=dispatch::is_demo(&d.resource);
                                let label=if demo{text(lang,"模拟","Demo")}else{text(lang,"会话","Session")};
                                ui.add(egui::Label::new(format!("{label} #{} · {}",d.id,panel.display_address(d))).wrap());
                                let state=if panel.admission.closing.contains(&d.id){text(lang,"正在断开","Disconnecting")}
                                    else if d.last_error.is_some(){text(lang,"上次操作失败","Last operation failed")}
                                    else if panel.measurement_pending.contains(&d.id){text(lang,"读取中","Reading")}
                                    else if d.acquiring&&d.paused{text(lang,"已暂停","Paused")}
                                    else if d.acquiring{text(lang,"采集中","Sampling")}
                                    else if panel.samples.count(d.id)>0{text(lang,"已停止 · 历史值","Stopped · history")}
                                    else{text(lang,"尚未采集","No samples")};
                                ui.label(RichText::new(state).color(if d.last_error.is_some(){t.stop_bg}else{t.text_muted}));
                                if let Some(s)=panel.samples.last(d.id){
                                    ui.label(format!("{} · {}",s.timestamp.format("%T%.3f"),s.channel));
                                    if let Some(v)=s.value{ui.label(RichText::new(format!("{v:.4} {}",s.unit)).monospace().size(21.));}
                                    else{ui.label(&s.status);}
                                }
                                if let Some(e)=&d.last_error{ui.add(egui::Label::new(e).truncate()).on_hover_text(e);}
                                if d.kind==InstrumentKind::DcSource{
                                    for (n,e) in d.controls.output_request.iter().enumerate().take(d.capabilities.channels as usize){ui.label(format!("CH{} · {}",n+1,e.label(lang)));}
                                }else if d.kind==InstrumentKind::ElectronicLoad{ui.label(d.controls.input_request.label(lang));}
                                ui.add_space(4.);
                                if action(ui, t, text(lang, "打开控制台", "Open console"), false)
                                    .clicked()
                                {
                                    picked = Some((d.kind, d.id));
                                }
                            },
                        );
                    }
                });
            }
        });
    if let Some((kind, id)) = picked {
        panel.select_kind(kind);
        panel.selected_id = Some(id);
    }
}
