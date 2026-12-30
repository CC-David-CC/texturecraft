//! A generator's preview enlarged in a tool window, following its settings while they change

use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::PictureSize;
use egui::{Align2, Ui};
use texturecraft_engine::core::{EffectKind, LayerId};

use crate::TextureCraftApp;
use crate::generator_panel::window_picture;
use crate::i18n::tr;

/// The open enlarged preview, if any: closed by its close action, and when its effect is gone or no longer a generator
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let Some(preview) = app.ui.windows.generator_preview.as_ref() else { return };
    let (effect, beside) = (preview.effect, preview.beside);
    let generator = match app.session.doc.project.effect(LayerId(effect)).map(|(_, effect)| &effect.kind) {
        Some(EffectKind::Generator(generator)) => generator.clone(),
        _ => {
            app.ui.windows.generator_preview = None;
            return;
        }
    };

    // It first opens beside the small preview it was asked from, then stays where it is moved
    let mut open = true;
    let shown: &TextureCraftApp = app;
    Dialog::new(tr(generator.kind.label())).modeless().resizable(true).first_place(beside, Align2::RIGHT_CENTER).opened(Bind::bound(&mut open)).show(
        ui,
        |ui, _| {
            window_picture(shown, effect, &generator).extent(PictureSize::Fill).show(ui);
        },
    );

    if !open {
        app.ui.windows.generator_preview = None;
    }
}
