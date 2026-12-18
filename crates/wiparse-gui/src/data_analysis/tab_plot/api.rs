use super::*;
use serde_json::{json, Value};

impl TabPlot {
    pub(super) fn source_key(
        page: &LogTabPage,
        main: &DataAnalysisPanel,
        primary: bool,
        generation: u64,
    ) -> (u64, usize, bool, u64) {
        let (id, history) = page.plot_key();
        let builtin = primary
            && main.wants_live_serial()
            && main.filters[..main.series_count]
                .iter()
                .any(|s| !s.trim().is_empty());
        (id, history, builtin, if primary { generation } else { 0 })
    }

    pub(crate) fn api_start(
        &mut self,
        page: &LogTabPage,
        main: &DataAnalysisPanel,
        primary: bool,
        generation: u64,
        p: &Value,
        lang: Lang,
    ) -> Result<Value, String> {
        if self.picker || self.job.as_ref().is_some_and(|j| j.mode != Mode::Append) {
            return Err("PLOT.BUSY".into());
        }
        if p.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "view_id" | "scope" | "first_line" | "last_line" | "fields"
                )
            })
        }) {
            return Err("PLOT.INVALID_ARGUMENTS".into());
        }
        let scope = match p["scope"].as_str() {
            Some("all") => Scope::All,
            Some("selection") => Scope::Selection,
            Some("range") => Scope::Range,
            Some("search") => Scope::Search,
            _ => return Err("PLOT.EXPLICIT_SCOPE_REQUIRED".into()),
        };
        if scope != Scope::Range && (p.get("first_line").is_some() || p.get("last_line").is_some())
        {
            return Err("PLOT.RANGE_SCOPE_REQUIRED".into());
        }
        let range = (
            p["first_line"].as_u64().unwrap_or(0) as usize,
            p["last_line"].as_u64().unwrap_or(0) as usize,
        );
        let mut fields = Vec::new();
        if let Some(items) = p.get("fields") {
            for f in items
                .as_array()
                .filter(|a| (1..=MAX_SERIES).contains(&a.len()))
                .ok_or("PLOT.INVALID_FIELDS")?
            {
                if f.as_object().is_none_or(|o| {
                    o.keys()
                        .any(|k| !matches!(k.as_str(), "name" | "rule" | "unit"))
                }) {
                    return Err("PLOT.INVALID_FIELD".into());
                }
                let rule = f["rule"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 512)
                    .ok_or("PLOT.MISSING_SELECTOR")?;
                let name = f["name"]
                    .as_str()
                    .filter(|s| {
                        !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
                    })
                    .ok_or("PLOT.INVALID_NAME")?;
                let mut field = Field::detected(name, rule);
                if let Some(u) = f.get("unit") {
                    field.kind = match u.as_str() {
                        Some("mV") => DataKind::Voltage,
                        Some("mA") => DataKind::Current,
                        Some("mW" | "mw") => DataKind::Power,
                        Some("C" | "°C") => DataKind::Temperature,
                        Some("Hz") => DataKind::Frequency,
                        Some("") => DataKind::Scalar,
                        _ => return Err("PLOT.INVALID_NATIVE_UNIT".into()),
                    };
                }
                fields.push(field);
            }
        }
        let zh = lang == Lang::Zh;
        let rows = page.plot_rows(scope, range, zh)?;
        let n = rows.len();
        if n == 0 {
            return Err("PLOT.EMPTY".into());
        }
        let input = page.plot_input(rows).ok_or("PLOT.UNREADABLE")?;
        let mut next = Self {
            key: Some(Self::source_key(page, main, primary, generation)),
            epoch: self.epoch.wrapping_add(1),
            worker: self.worker.take(),
            custom: true,
            user_choices: true,
            scope,
            range,
            ..Self::default()
        };
        next.start(input, fields, scope, Mode::Replace, zh);
        if next.job.is_none() {
            return Err(next.error);
        }
        *self = next;
        Ok(
            json!({"pending":true,"plot_id":self.plot_id,"view_id":page.ai_view_id(),"requested_rows":n,"poll":"serial.plot.status"}),
        )
    }

    pub(crate) fn api_status(
        &mut self,
        page: &LogTabPage,
        main: &DataAnalysisPanel,
        primary: bool,
        generation: u64,
        p: &Value,
        lang: Lang,
    ) -> Result<Value, String> {
        let key = Self::source_key(page, main, primary, generation);
        if page.loading
            || page.is_editing()
            || self.key.is_none_or(|k| {
                k.0 != key.0 || k.3 != key.3 || self.scope == Scope::All && k != key
            })
            || p.get("plot_id").is_some_and(|id| {
                !self
                    .plot_id
                    .is_some_and(|v| id.as_str() == Some(&v.to_string()))
            })
        {
            return Err("PLOT.SOURCE_OR_REQUEST_CHANGED".into());
        }
        if p.as_object().is_none_or(|o| {
            o.iter().any(|(k, v)| match k.as_str() {
                "view_id" | "plot_id" => false,
                "channel" | "offset" => !v.is_u64(),
                "limit" => !v.as_u64().is_some_and(|n| (1..=128).contains(&n)),
                _ => true,
            })
        }) {
            return Err("PLOT.INVALID_PAGE".into());
        }
        self.receive(lang);
        if self.stopped || !self.error.is_empty() {
            return Err(format!("PLOT.STOPPED: {}", self.error));
        }
        let mut result = json!({"plot_id":self.plot_id,"view_id":page.ai_view_id(),"scope":scope_label(self.scope,false),"pending":self.job.as_ref().is_some_and(|j|j.mode==Mode::Replace),"appending":self.job.as_ref().is_some_and(|j|j.mode==Mode::Append)});
        if result["pending"] == true {
            return Ok(result);
        }
        let d = self.local.as_deref().ok_or("PLOT.NO_MATCHING_DATA")?;
        let rows = d.split.rows.as_ref().ok_or("PLOT.MISSING_ROW_MAP")?;
        result["rows"] = json!(rows.len());
        result["series"]=json!(d.series.iter().enumerate().map(|(i,s)|json!({"index":i,"name":self.fields[i].name,"origin":self.fields[i].origin.label(),"unit":s.kind.unit(),"count":s.points.len(),"min":(!s.points.is_empty()).then_some(s.y_min),"max":(!s.points.is_empty()).then_some(s.y_max)})).collect::<Vec<_>>());
        let off = p["offset"].as_u64().unwrap_or(0) as usize;
        let limit = p["limit"].as_u64().unwrap_or(32) as usize;
        if let Some(channel) = p["channel"].as_u64() {
            let s = d
                .series
                .get(channel as usize)
                .ok_or("PLOT.INVALID_CHANNEL")?;
            let end = off.saturating_add(limit).min(s.points.len());
            result["samples"] = json!((off..end)
                .map(|i| {
                    let [x, y] = s.points[i];
                    json!([rows.at(x as usize).map(|r| r + 1), y])
                })
                .collect::<Vec<_>>());
            result["next_offset"] = json!((end < s.points.len()).then_some(end));
        } else {
            result["detected_fields"] = json!(self
                .catalog
                .fields
                .iter()
                .skip(off)
                .take(limit)
                .collect::<Vec<_>>());
            result["discovery_sampled"] = json!(true);
            result["catalog_truncated"] = json!(self.catalog.truncated);
            result["next_offset"] =
                json!((off.saturating_add(limit) < self.catalog.fields.len()).then(|| off + limit));
        }
        Ok(result)
    }
}

#[test]
fn mcp_plot_bound_to_rows_and_request() {
    let mut tab = LogTabPage::live_tab(Lang::Zh);
    tab.append_lines(
        ["Power=9.9W", "Power=1.5W", "Vin=5000", "Power=800mW"].map(String::from),
        true,
    );
    let main = DataAnalysisPanel::empty_panel(&AppConfig::default());
    let mut plot = TabPlot::default();
    let lang = Lang::Zh;
    let receipt=plot.api_start(&tab,&main,true,7,&json!({"scope":"range","first_line":2,"last_line":4,"fields":[{"name":"Power","rule":"key:Power"}]}),lang).unwrap();
    let mut p = json!({"plot_id":receipt["plot_id"],"channel":0,"limit":1});
    let until = std::time::Instant::now() + Duration::from_secs(3);
    let first = loop {
        let r = plot.api_status(&tab, &main, true, 7, &p, lang).unwrap();
        if r["pending"] == false {
            break r;
        }
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(first["series"][0]["unit"], "mW");
    assert_eq!(first["samples"], json!([[2, 1500.]]));
    p["offset"] = first["next_offset"].clone();
    assert_eq!(
        plot.api_status(&tab, &main, true, 7, &p, lang).unwrap()["samples"],
        json!([[4, 800.]])
    );
    assert!(plot.api_status(&tab, &main, true, 8, &p, lang).is_err());
    p["plot_id"] = json!("stale");
    assert!(plot.api_status(&tab, &main, true, 7, &p, lang).is_err());
}
