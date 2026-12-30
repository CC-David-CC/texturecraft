//! The Export panel on the rail: Export Mesh and Export Textures

use craft::theme::variant::Variant;
use craft::ui::buttons::Button;
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _};
use craft::ui::sections::Section;
use egui::Ui;

use crate::TextureCraftApp;
use crate::i18n::tr;

/// The Export panel body (a rail popup or dock tab). Both buttons are the commands themselves, so their labels, their
/// enabled state and the reason they are disabled without a project come from the command catalog.
pub(crate) fn body(_app: &mut TextureCraftApp, ui: &mut Ui) {
    Section::fixed(tr("Export")).show(ui, |ui, _| {
        Button::command("file.exportMesh").variant(Variant::SECONDARY).show(ui);
        Button::command("ui.export").variant(Variant::PRIMARY).show(ui);
    });
}
