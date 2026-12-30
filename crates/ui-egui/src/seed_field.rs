//! A procedural's seed: a whole-number field with a Random button

use craft::behavior::IconId;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, SideLabel};
use craft::ui::form::Field;
use craft::ui::runtime::env::Label;
use craft::ui::text::NumberField;
use egui::Ui;
use texturecraft_engine::folder_cmds::next_seed;

use crate::i18n::tr;

/// A seed field `label` over `seed`: typed, stepped or scrubbed by its label, and Random picks the seed that follows
/// from it (the slot dice's rule, so replays get the same seeds). The new seed when it changed this pass; the host runs
/// the command
///
/// The field reports a typed value at its commit and a scrub at its release, so one action is one command
pub(crate) fn seed_field(ui: &mut Ui, label: impl Into<Label>, seed: u32) -> Option<u32> {
    let label: Label = label.into();
    let mut rolled = None;
    let shown = Field::new(label.clone())
        .side(SideLabel::new().scrub(true))
        .trailing(|ui, _| {
            if IconButton::new(IconId::new("random")).label(tr("Random")).tooltip(tr("Random")).show(ui).clicked() {
                rolled = Some(next_seed(seed));
            }
        })
        .show(ui, |ui, _| {
            let field = NumberField::new(label.clone(), Bind::given(Some(f64::from(seed)))).whole_only(true).range(0.0..=f64::from(u32::MAX)).show(ui);
            field.edit.events.committed().copied().flatten().map(whole_seed)
        });
    rolled.or(shown.inner.flatten()).filter(|&picked| picked != seed)
}

/// A committed field value as a seed: the field holds it whole and in range, so this only changes the type
fn whole_seed(value: f64) -> u32 {
    value.round().clamp(0.0, f64::from(u32::MAX)) as u32
}
