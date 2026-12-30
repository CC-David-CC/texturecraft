//! The generic filter rows: the scalar parameters every filter without a family of its own shows

use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::Filter;
use texturecraft_engine::filter_lib::scalar_params;

use super::shape::{intensity_row, range_fill};
use super::{FilterEdit, angle_row, slider_row, toggle_row};
use crate::i18n::tr;
use crate::seed_field::seed_field;

/// A range wider than this shows one decimal
const WIDE_RANGE: f32 = 10.0;

/// The seed of a legacy seeded filter as stored ([`scalar_params`] hands it over as an f32, which rounds seeds past 2^24)
fn legacy_seed(filter: &Filter) -> Option<u32> {
    match filter {
        Filter::Warp { seed, .. } | Filter::DirectionalWarp { seed, .. } | Filter::SlopeBlur { seed, .. } => Some(*seed),
        _ => None,
    }
}

/// The parameter a filter's Divider divides and the divider it has
fn divided_key(filter: &Filter) -> Option<(&'static str, u16)> {
    match filter {
        Filter::Warp { divider, .. } | Filter::DirectionalWarp { divider, .. } => Some(("intensity", *divider)),
        Filter::SlopeBlur { divider, .. } => Some(("radius", *divider)),
        _ => None,
    }
}

/// Decimals a parameter's value shows: whole numbers for counts, two for blur intensities, one for wide ranges
fn decimals(key: &str, min: f32, max: f32) -> usize {
    if matches!(key, "levels" | "pixelsAmount") {
        0
    } else if key == "intensity" {
        2
    } else if max - min > WIDE_RANGE {
        1
    } else {
        2
    }
}

/// Draws every filter's rows that no family claimed; always true
pub(crate) fn rows(ui: &mut Ui, edit: &mut FilterEdit<'_>, filter: &Filter) -> bool {
    let params = scalar_params(filter);

    // Invert leads its filter's rows (Invert, Height Adjust)
    let leading = match filter {
        Filter::Invert | Filter::InvertOff => Some(*filter == Filter::Invert),
        Filter::HeightAdjust { invert, .. } => Some(*invert),
        _ => None,
    };
    if let Some(on) = leading
        && let Some(on) = toggle_row(ui, tr("Invert"), on)
    {
        edit.set("invert", json!(on), false);
    }
    if let Some(&(_, label, ..)) = params.iter().find(|(key, ..)| *key == "seed")
        && let Some(seed) = legacy_seed(filter)
        && let Some(seed) = seed_field(ui, tr(label), seed)
    {
        edit.set("seed", json!(seed), false);
    }

    let divided = divided_key(filter);
    for (key, label, value, min, max) in params.into_iter().filter(|(key, ..)| *key != "seed") {
        let edited = match divided {
            Some((divided_param, divider)) if divided_param == key => {
                intensity_row(ui, edit, key, value, min..=max, divider);
                None
            }
            _ if matches!(key, "angle" | "azimuth" | "horizontalRotation" | "verticalRotation") => angle_row(ui, tr(label), value),
            _ => slider_row(ui, tr(label), value, min..=max, decimals(key, min, max), range_fill(&(min..=max))),
        };
        if let Some((value, merge)) = edited {
            edit.set(key, json!(value), merge);
        }
    }

    let trailing = match filter {
        Filter::Blur { wrap, .. } => Some(("wrap", "Blur Wrap", *wrap)),
        Filter::Bevel { wrap, .. } => Some(("wrap", "Bevel Wrap", *wrap)),
        Filter::Posterize { alpha, .. } => Some(("applyToAlpha", "Apply to Alpha", *alpha)),
        Filter::Mosaic { alpha, .. } => Some(("applyToAlpha", "Apply To Alpha", *alpha)),
        Filter::Fxaa { alpha } => Some(("affectAlphaChannel", "Affect Alpha Channel", *alpha)),
        Filter::HistogramScan { invert_position, .. } => Some(("invertPosition", "Invert Position", *invert_position)),
        _ => None,
    };
    if let Some((key, label, on)) = trailing
        && let Some(on) = toggle_row(ui, tr(label), on)
    {
        edit.set(key, json!(on), false);
    }

    if let Filter::ReplaceColor { from, to, .. } = filter {
        for (key, label, linear) in [("from", "Color to replace", *from), ("to", "Replacement color", *to)] {
            edit.color(ui, key, tr(label), linear);
        }
    }
    true
}
