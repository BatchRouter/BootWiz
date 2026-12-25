//! Small pieces the pages share.

use eframe::egui::{self, Align, Layout, Rect, RichText, Sense, Ui, UiBuilder, pos2, vec2};
use wiz_ui::{Icon, fonts, icons};

pub fn muted(ui: &Ui, text: impl Into<String>) -> RichText {
    RichText::new(text).color(wiz_ui::palette(ui.ctx()).muted)
}

pub fn strong(ui: &Ui, text: &str) -> RichText {
    fonts::weight(ui.ctx(), text, fonts::LABEL)
}

pub fn heading(ui: &mut Ui, text: &str) {
    ui.label(fonts::heading(ui.ctx(), text).size(20.0));
}

/// One line, cut when there is not room for it. Pointing at it shows it all.
pub fn one_line(ui: &mut Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).truncate())
}

/// A sentence somebody should read.
pub fn warning(ui: &mut Ui, text: &str) {
    let accent = wiz_ui::palette(ui.ctx()).accent;
    ui.horizontal(|ui| {
        icons::show(ui, Icon::Warning, 14.0, accent);
        ui.add(egui::Label::new(text).wrap());
    });
}

/// A row of buttons in the middle. The width of the buttons is only known
/// after drawing, so it is remembered from the frame before.
pub fn buttons<R>(ui: &mut Ui, id: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let id = ui.id().with(id);
    let width: f32 = ui.data(|data| data.get_temp(id)).unwrap_or(0.0);
    let (row, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), wiz_ui::CONTROL_HEIGHT),
        Sense::hover(),
    );
    let area = Rect::from_min_max(pos2(row.center().x - width / 2.0, row.top()), row.max);
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(area)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let result = contents(&mut child);
    let now = child.min_rect().width();
    if (now - width).abs() > 0.5 {
        ui.data_mut(|data| data.insert_temp(id, now));
        ui.ctx().request_repaint();
    }
    result
}
