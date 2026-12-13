//! Shared alignment and controls for the serial sidebar.
use super::*;

// Draw the disclosure indicator ourselves: the bundled fonts do not cover
// every variant of the Unicode triangles on Windows.
pub(super) fn disclosure(
    ui: &mut egui::Ui,
    t: &Tokens,
    width: f32,
    expanded: bool,
    label: &str,
) -> egui::Response {
    let response = ui.add_sized(
        [width, 26.0],
        egui::Button::new(egui::RichText::new(label).size(13.0))
            .frame(false)
            .truncate(),
    );
    let center = egui::pos2(response.rect.left() + 10.0, response.rect.center().y);
    let points = if expanded {
        [(-4., -2.), (0., 2.), (4., -2.)]
    } else {
        [(-2., -4.), (2., 0.), (-2., 4.)]
    };
    ui.painter().add(egui::Shape::line(
        points.map(|(x, y)| center + egui::vec2(x, y)).to_vec(),
        Stroke::new(1.5_f32, t.text_muted),
    ));
    response
}

pub(super) fn refresh_button(
    ui: &mut egui::Ui,
    t: &Tokens,
    size: f32,
    label: String,
) -> egui::Response {
    // The normal text button adds horizontal padding to this glyph, which
    // would expand the entire column even when add_sized requests a square.
    let response = ui.add_sized([size, size], egui::Button::new("").stroke(Stroke::NONE));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label));
    ui.painter().text(
        response.rect.center(),
        egui::Align2::CENTER_CENTER,
        "⟳",
        egui::FontId::proportional(15.0),
        t.text_primary,
    );
    response.on_hover_text(label)
}

pub(super) use crate::sidebar_file_tree::view::action_pair;

#[cfg(test)]
mod tests;
