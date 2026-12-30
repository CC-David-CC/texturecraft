//! Properties of a compare mask: its channel, both sources and their operator, constant, tolerance, hardness and histograms

use craft::imaging::ui::histogram::{ChannelColor, Histogram, HistogramData, QuarterGuides};
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Show as _, ShowContainer as _};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::sections::Section;
use craft::ui::style::DataChannel;
use craft::ui::value_drag::SliderFill;
use egui::Ui;
use serde_json::{Value, json};
use texturecraft_engine::core::{Channel, CompareOp, CompareSource, Layer, LayerId};
use texturecraft_engine::{HistogramRequest, PanelHistogram};

use crate::TextureCraftApp;
use crate::compare_settings::CompareSettings;
use crate::filter_rows::{ChoiceLook, choice_row, slider_row};
use crate::i18n::{n_, tr};

/// The data colours that tag the left and the right source: on the picked source's word, its histogram and its constant's line
const SOURCE_TAGS: [DataChannel; 2] = [DataChannel::Green, DataChannel::Blue];

/// The operator switch's words, in [`CompareOp::ALL`] order
const OPERATOR_WORDS: [&str; 3] = ["<", "≈", ">"];

/// Decimals the Constant, Tolerance and Hardness rows show
const ROW_DECIMALS: usize = 2;

/// The properties of compare mask `effect_id` on `layer`; every edit goes through `effect.set`
pub(crate) fn compare_properties(app: &mut TextureCraftApp, ui: &mut Ui, layer: &Layer, effect_id: LayerId, settings: CompareSettings) {
    let project = &app.session.doc.project;
    let channels = project.locate(layer.id).and_then(|(set, _, _)| project.texture_set(set).ok()).map(|set| set.channel_list()).unwrap_or_default();
    let id = effect_id.0;
    let CompareSettings { op, constant, tolerance, left, right, channel, hardness } = settings;

    let sides = [left, right];
    let [left_tag, right_tag] = SOURCE_TAGS;
    let (left_entries, right_entries) = (source_entries(left, left_tag), source_entries(right, right_tag));
    let operator_entries: Vec<Entry<CompareOp>> = CompareOp::ALL.iter().zip(OPERATOR_WORDS).map(|(op, word)| Entry::new(*op, word.to_string())).collect();

    // Every edit of the pass, run once the sheet is drawn
    let mut edits: Vec<Value> = Vec::new();
    Section::fixed(tr("Compare mask").to_string()).show(ui, |ui, _| {
        FieldGroup::new(tr("Comparison").to_string()).show(ui, |ui, _| {
            if let Some(picked) = choice_row(ui, tr("Channel"), ChoiceLook::Select, &channels, channel, Channel::label) {
                edits.push(json!({"effect": id, "compareChannel": picked.id()}));
            }

            Field::new(tr("Sources").to_string()).show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    let shown = Select::new(tr("Left source").to_string(), Bind::given(left), &left_entries).show(ui);
                    if let Some(source) = shown.events.value().copied().filter(|source| *source != left) {
                        edits.push(json!({"effect": id, "left": source.id()}));
                    }
                    let shown = Segmented::new(tr("Operator").to_string(), Bind::given(op), &operator_entries).show(ui);
                    if let Some(chosen) = shown.events.value().copied().filter(|chosen| *chosen != op) {
                        edits.push(json!({"effect": id, "op": chosen.id()}));
                    }
                    let shown = Select::new(tr("Right source").to_string(), Bind::given(right), &right_entries).show(ui);
                    if let Some(source) = shown.events.value().copied().filter(|source| *source != right) {
                        edits.push(json!({"effect": id, "right": source.id()}));
                    }
                });
            });

            if sides.contains(&CompareSource::Constant)
                && let Some((value, merge)) = slider_row(ui, tr("Constant"), constant, 0.0..=1.0, ROW_DECIMALS, SliderFill::Start)
            {
                edits.push(json!({"effect": id, "value": value, "merge": merge}));
            }
            if op == CompareOp::WithinTolerance
                && let Some((value, merge)) = slider_row(ui, tr("Tolerance"), tolerance, 0.0..=1.0, ROW_DECIMALS, SliderFill::Start)
            {
                edits.push(json!({"effect": id, "tolerance": value, "merge": merge}));
            }
            if let Some((value, merge)) = slider_row(ui, tr("Hardness"), hardness, 0.0..=1.0, ROW_DECIMALS, SliderFill::Start) {
                edits.push(json!({"effect": id, "hardness": value, "merge": merge}));
            }
        });
    });

    Section::new(tr("Source histograms").to_string()).show(ui, |ui, _| {
        // A constant has no spread: no count is asked for when both sides read one
        let constants = sides.map(|side| side == CompareSource::Constant);
        let counts = if constants.contains(&false)
            && let Some(PanelHistogram::Compare(counts)) =
                app.histograms.show(&app.session, app.thumbs.preview_device().current(), ui, HistogramRequest::Compare(effect_id))
        {
            Some(counts)
        } else {
            None
        };
        let (data, lines) = source_plot(counts, constants, constant);
        Histogram::new(tr("Spread of both sources").to_string(), &data).bordered().guides(QuarterGuides::Labelled).cuts(&lines).show(ui);
    });

    for params in edits {
        app.run("effect.set", params);
    }
}

/// The entries of a source list showing `picked`: every source by name, the picked one's word in its side's `tag`
fn source_entries(picked: CompareSource, tag: DataChannel) -> Vec<Entry<CompareSource>> {
    CompareSource::ALL
        .iter()
        .map(|source| {
            let entry = Entry::new(*source, source_name(*source));
            if *source == picked { entry.hue(tag) } else { entry }
        })
        .collect()
}

/// The plot of both sources: each side's bins in its tag (`counts`, left then right; a side reading a constant, `constants`, has empty bins so the colours keep their sides) and a full-height line at `constant` per constant side
fn source_plot(counts: Option<&[Vec<u32>; 2]>, constants: [bool; 2], constant: f32) -> (HistogramData, Vec<(f32, ChannelColor)>) {
    let bins = counts.map_or(0, |both| both.iter().map(Vec::len).max().unwrap_or(0));
    let zeros = vec![0u32; bins];
    let spreads = match counts {
        Some([left, right]) => [Some(left), Some(right)],
        None => [None, None],
    };
    let sides: Vec<(&[u32], ChannelColor)> = constants
        .iter()
        .zip(spreads)
        .zip(SOURCE_TAGS)
        .filter_map(|((is_constant, spread), tag)| {
            let tag = ChannelColor::Channel(tag);
            if *is_constant { Some((zeros.as_slice(), tag)) } else { spread.map(|spread| (spread.as_slice(), tag)) }
        })
        .collect();
    let data = HistogramData::channels(&sides);

    // A cut stands at bin position `level`, `(level + 0.5) / bins` of the width (one bin when there are none), so a constant `v` is `v * bins - 0.5`
    let slots = data.bin_count().max(1) as f32;
    let at = constant.clamp(0.0, 1.0) * slots - 0.5;
    let lines = constants.iter().zip(SOURCE_TAGS).filter(|(is_constant, _)| **is_constant).map(|(_, tag)| (at, ChannelColor::Channel(tag))).collect();
    (data, lines)
}

/// A source's name in its list
fn source_name(source: CompareSource) -> String {
    tr(match source {
        CompareSource::LayersBelow => n_("Layers below"),
        CompareSource::ThisLayer => n_("This layer"),
        CompareSource::ThisMask => n_("This mask"),
        CompareSource::Constant => n_("Constant"),
    })
    .to_string()
}
