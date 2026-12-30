//! Mask with height: the layer's height shapes its mask's transitions

use std::ops::RangeInclusive;

use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::{FieldDecimals, SliderField};
use craft::ui::sections::Section;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::LayerId;

use crate::TextureCraftApp;
use crate::i18n::tr;

/// How sharply the height splits partial mask values, over the slider; a typed or scripted value may reach the engine's 64
const CONTRAST_RANGE: RangeInclusive<f64> = 0.0..=16.0;

/// How far the height threshold moves up or down
const OFFSET_RANGE: RangeInclusive<f64> = -1.0..=1.0;

/// The step of both sliders and the decimals their fields show
const STEP: f64 = 0.01;
const DECIMALS: usize = 2;

/// The "Mask with height" section of `layer`'s mask: whether the layer's height shapes its mask, and how
pub(super) fn section(app: &mut TextureCraftApp, ui: &mut Ui, layer: LayerId) {
    let height_mask = app.session.project().content_layer(layer).map(|source| source.height_mask).unwrap_or_default();

    let _ = Section::new(tr("Mask with height")).show(ui, |ui, _| {
        let mut on = height_mask.enabled;
        let toggled = Checkbox::new(Bind::bound(&mut on))
            .label(tr("Combine with the layer's height"))
            .tooltip(tr("Partial mask values follow the layer's height: high parts show first"))
            .show(ui);
        if let Some(&enabled) = toggled.events.committed() {
            app.run("layer.set", json!({"layer": layer.0, "heightMask": {"enabled": enabled}}));
        }

        let contrast = SliderField::new(tr("Contrast"), Bind::given(f64::from(height_mask.contrast)), CONTRAST_RANGE)
            .step(STEP)
            .field_decimals(FieldDecimals::Fixed(DECIMALS))
            .enabled(height_mask.enabled)
            .show(ui);
        let events: Vec<_> = contrast.edit.events.iter().cloned().collect();
        for (value, merge) in crate::edit_merge::merged(ui.ctx(), &events) {
            app.run("layer.set", json!({"layer": layer.0, "heightMask": {"contrast": value}, "merge": merge}));
        }

        let offset = SliderField::new(tr("Height offset"), Bind::given(f64::from(height_mask.offset)), OFFSET_RANGE)
            .step(STEP)
            .field_decimals(FieldDecimals::Fixed(DECIMALS))
            .enabled(height_mask.enabled)
            .show(ui);
        let events: Vec<_> = offset.edit.events.iter().cloned().collect();
        for (value, merge) in crate::edit_merge::merged(ui.ctx(), &events) {
            app.run("layer.set", json!({"layer": layer.0, "heightMask": {"offset": value}, "merge": merge}));
        }
    });
}
