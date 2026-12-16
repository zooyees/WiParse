use super::*;
use serde_json::{json, Value};
impl SerialToolPanel {
    #[cfg(test)]
    pub(crate) fn mcp_fixture(&mut self) {
        self.tabs[0].append_lines(
            [
                "Power=7W",
                "Vin=5100 Power=1.5W",
                "Vin=5000",
                "Vin=5200 Power=800mW",
            ]
            .map(String::from),
            true,
        );
    }
    pub(crate) fn api_analysis(
        &mut self,
        method: &str,
        p: &Value,
        main: &crate::data_analysis::DataAnalysisPanel,
        lang: Lang,
    ) -> Result<Value, String> {
        let tab = self
            .tabs
            .get_mut(self.active_tab)
            .ok_or("SERIAL.NO_ACTIVE_TAB")?;
        if method != "serial.view" && p["view_id"].as_u64() != Some(tab.ai_view_id()) {
            return Err("SERIAL.VIEW_CHANGED: inspect serial.view again".into());
        }
        match method {
            "serial.plot" => {
                let result = self.tab_plot.api_start(
                    tab,
                    main,
                    self.active_tab == 0,
                    self.analysis_source.0,
                    p,
                    lang,
                )?;
                self.split_open = true;
                Ok(result)
            }
            "serial.plot.status" => {
                if !self.split_open {
                    return Err("PLOT.CLOSED".into());
                }
                self.tab_plot.api_status(
                    tab,
                    main,
                    self.active_tab == 0,
                    self.analysis_source.0,
                    p,
                    lang,
                )
            }
            "serial.view" | "serial.jump" | "serial.search" => {
                let keys: &[&str] = match method {
                    "serial.search" => &["view_id", "query"],
                    "serial.jump" => &["view_id", "line"],
                    _ => &[],
                };
                if p.as_object()
                    .is_none_or(|o| o.keys().any(|k| !keys.contains(&k.as_str())))
                    || method == "serial.search"
                        && !p["query"].as_str().is_some_and(|s| s.len() <= 1024)
                {
                    return Err("SERIAL.INVALID_ARGUMENTS".into());
                }
                let mut view = tab.ai_navigate(method, p)?;
                view["tab_id"] = json!(self.active_tab);
                view["split_open"] = json!(self.split_open);
                let (base, end) = tab.plot_bounds();
                view["plot_range"] =
                    json!({"first_line":base+1,"last_line":end,"paused":tab.plot_key().1!=0});
                Ok(view)
            }
            _ => Err("SERIAL.INVALID_METHOD".into()),
        }
    }
}
