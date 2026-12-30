//! The colour filters' rows: Color Balance, Color Correct and HSL.

use craft::ui::contract::{Show as _, ShowContainer as _, SideLabel};
use craft::ui::display::Text;
use craft::ui::form::{Field, FieldGroup};
use craft::ui::style::DataChannel;
use craft::ui::value_drag::SliderFill; // PLAN: assumed path of `SliderFill` (ct.C17)
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::Filter;

use super::{ChoiceLook, FilterEdit, card, choice_row, slider_in, slider_row};
use crate::i18n::tr;

/// The tone groups' names and the `effect.set` keys they edit
const SHADOWS: (&str, &str) = ("Shadows", "shadows");
const MIDTONES: (&str, &str) = ("Midtones", "midtones");
const HIGHLIGHTS: (&str, &str) = ("Highlights", "highlights");

/// Color Balance's rows: the word and data colour at each end of a component's slider
const BALANCE_ENDS: [(&str, DataChannel, &str, DataChannel); 3] = [
    ("Cyan", DataChannel::Cyan, "Red", DataChannel::Red),
    ("Magenta", DataChannel::Magenta, "Green", DataChannel::Green),
    ("Yellow", DataChannel::Yellow, "Blue", DataChannel::Blue),
];

/// How far HSL's Saturation and Lightness sliders reach each way from the middle, in stored units
const HSL_SIGNED_SCALE: f32 = 2.0;

/// The rows of Color Balance, Color Correct and HSL; false for any other filter
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    match filter {
        Filter::ColorBalance { shadows, midtones, highlights } => color_balance(ui, edit, [highlights, midtones, shadows]),
        Filter::ColorCorrect { shadows, midtones, highlights } => color_correct(ui, edit, [shadows, midtones, highlights]),
        Filter::Hsl { hue, saturation, lightness, perceptive } => hsl(ui, edit, [*hue, *saturation, *lightness], *perceptive),
        _ => return false,
    }
    true
}

/// A card per tone (Highlights, Midtones, Shadows), each with Cyan ↔ Red, Magenta ↔ Green and Yellow ↔ Blue
fn color_balance(ui: &mut Ui, edit: &mut FilterEdit<'_>, tones: [&[f32; 3]; 3]) {
    for ((name, key), values) in [HIGHLIGHTS, MIDTONES, SHADOWS].into_iter().zip(tones) {
        card(ui, name, true, |ui| {
            let mut balance = *values;
            let mut sent = None;
            // The group's fields share one trailing width, the widest right-hand word's, so the three tracks are equally long
            FieldGroup::new(tr(name).to_owned()).show(ui, |ui, _| {
                for (component, (left, left_channel, right, right_channel)) in balance.iter_mut().zip(BALANCE_ENDS) {
                    let field = Field::new(tr(left).to_owned()).side(SideLabel::new().hue(left_channel)).trailing(move |ui, _| {
                        Text::new(tr(right).to_owned()).hue(right_channel.into()).show(ui);
                    });
                    if let Some((value, merge)) = slider_in(ui, field, *component, -1.0..=1.0, 2, SliderFill::From(0.0)) {
                        *component = value;
                        sent = Some(merge);
                    }
                }
            });
            if let Some(merge) = sent {
                edit.set(key, json!(balance), merge);
            }
        });
    }
}

/// A card per tone (Shadows, Midtones, Highlights), each with Contrast, Luminosity and Saturation
fn color_correct(ui: &mut Ui, edit: &mut FilterEdit<'_>, tones: [&[f32; 3]; 3]) {
    for ((name, key), values) in [SHADOWS, MIDTONES, HIGHLIGHTS].into_iter().zip(tones) {
        card(ui, name, true, |ui| {
            let mut tone = *values;
            let mut sent = None;
            let rows = [
                ("Contrast", -1.0..=1.0, SliderFill::From(0.0)),
                ("Luminosity", -1.0..=1.0, SliderFill::From(0.0)),
                ("Saturation", 0.0..=1.0, SliderFill::Start),
            ];
            for (component, (label, range, fill)) in tone.iter_mut().zip(rows) {
                if let Some((value, merge)) = slider_row(ui, tr(label), *component, range, 2, fill) {
                    *component = value;
                    sent = Some(merge);
                }
            }
            if let Some(merge) = sent {
                edit.set(key, json!(tone), merge);
            }
        });
    }
}

/// HSL: Mode (Regular | Perceptive), then Hue, Saturation and Lightness on 0..1 with 0.5 leaving them as they are
fn hsl(ui: &mut Ui, edit: &mut FilterEdit<'_>, [hue, saturation, lightness]: [f32; 3], perceptive: bool) {
    if let Some(perceptive) =
        choice_row(ui, tr("Mode"), ChoiceLook::Segmented, &[false, true], perceptive, |perceptive| if perceptive { tr("Perceptive") } else { tr("Regular") })
    {
        edit.set("mode", json!(if perceptive { "perceptive" } else { "regular" }), false);
    }

    // Shown around 0.5: the hue as half a turn either way (a stored turn past half wraps round), saturation and lightness as −1..1 halved
    let rows = [
        ("hue", "Hue", if hue == 0.5 { 1.0 } else { (hue + 0.5).rem_euclid(1.0) }, 1.0),
        ("saturation", "Saturation", 0.5 + saturation / HSL_SIGNED_SCALE, HSL_SIGNED_SCALE),
        ("lightness", "Lightness", 0.5 + lightness / HSL_SIGNED_SCALE, HSL_SIGNED_SCALE),
    ];
    for (key, label, shown, scale) in rows {
        if let Some((value, merge)) = slider_row(ui, tr(label), shown.clamp(0.0, 1.0), 0.0..=1.0, 2, SliderFill::From(0.5)) {
            edit.set(key, json!((value - 0.5) * scale), merge);
        }
    }
}
