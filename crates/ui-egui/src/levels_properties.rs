//! Properties of a levels effect: its section named for what it remaps, the channel it remaps (content), the levels editor over the histogram, the histogram's view (colour channels), which also picks the curve edited (the combined one, or a colour component's), then Reset, Auto, Invert and Clamp for that curve and Reset all

use craft::behavior::cursor::IconId;
use craft::behavior::{EditEvent, PartKey};
use craft::imaging::ui::adjust::{Levels as LevelValues, LevelsEditor, LevelsFields, LevelsOutputs};
use craft::imaging::ui::histogram::QuarterGuides;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Bind, Entry, Politeness, Props as _, Show as _, ShowContainer as _};
use craft::ui::form::Field;
use craft::ui::layout_components::Row;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::sections::Section;
use egui::Ui;
use serde_json::json;
use texturecraft_engine::core::{Channel, ChannelKind, Layer, LayerId, Levels, LevelsCurve};
use texturecraft_engine::{HistogramRequest, PanelHistogram};

use crate::TextureCraftApp;
use crate::edit_merge::merged;
use crate::i18n::{tr, trf};
use crate::levels_display::LevelsDisplay;

/// Share of the counted texels a bucket needs to hold for Auto to keep it in the input range
const AUTO_MIN_SHARE: f64 = 0.001;

/// The step levels snap to, on a thumb and in a field
const LEVELS_STEP: f64 = 0.01;

/// How many steps apart the input ends, and the output ends on their sides, stay
const MIN_GAP_STEPS: f64 = 1.0;

/// The part key of a segment of the framework's segmented control (`craft::ui::choice::Segmented`), at its entry's index
const SEGMENT_PART: PartKey = PartKey::new("segment");

/// A button of the action row under the editor
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LevelsAction {
    Reset,
    Auto,
    Invert,
}

/// The properties of levels effect `effect_id` of `layer`; every edit goes through `effect.set`
pub(crate) fn levels_properties(app: &mut TextureCraftApp, ui: &mut Ui, layer: &Layer, effect_id: LayerId, levels: &Levels) {
    let is_content = layer.content_effects.iter().any(|effect| effect.id == effect_id);
    let choices = if is_content { affects_choices(app, layer, levels) } else { Vec::new() };
    let channel = levels.affects.or(choices.iter().copied().flatten().next()).unwrap_or(Channel::BaseColor);

    // The view is the UI's own, not the effect's: a pick changes what is drawn and which curve is edited, never the project
    let shows_colors = is_content && channel.kind() == ChannelKind::Color;
    let mut display = if shows_colors { app.levels_tabs.selected(&app.session, effect_id) } else { LevelsDisplay::Luminance };

    // A combined curve after component curves is fitted to the colour those curves produce
    let has_rgb_curves = shows_colors && levels.has_component_curves();
    let request_for = |view: LevelsDisplay| {
        if has_rgb_curves && view.component().is_none() {
            HistogramRequest::CombinedLevels(effect_id, channel)
        } else {
            HistogramRequest::Levels(effect_id, channel)
        }
    };
    let curve_for = |view: LevelsDisplay| view.component().map_or_else(|| levels.combined(), |component| levels.rgb[component]);

    let target = if is_content { affects_name(levels.affects) } else { tr("Mask").to_string() };
    let affects_entries: Vec<Entry<Option<Channel>>> = choices.iter().map(|choice| Entry::new(*choice, affects_name(*choice))).collect();
    let display_entries: Vec<Entry<LevelsDisplay>> = LevelsDisplay::ALL
        .iter()
        .map(|view| {
            // A colour whose own curve is changed carries the modified mark
            let modified = view.component().is_some_and(|component| levels.rgb[component] != LevelsCurve::default());
            let entry = Entry::new(*view, tr(view.word()).to_string()).marked(modified);
            match view.word_color() {
                Some(color) => entry.hue(color),
                None => entry,
            }
        })
        .collect();
    let gamma_range = f64::from(*LevelsCurve::GAMMA_RANGE.start())..=f64::from(*LevelsCurve::GAMMA_RANGE.end());

    // Effect ids can repeat when a command batch replaces the project between frames: the editor and its drafts belong to this project's effect
    let editor_salt = ("levels_editor", app.session.project_id, effect_id.0, channel.id());

    let mut edited = curve_for(display);
    let mut edit = None;
    let mut affects = None;
    let mut picked_display = None;
    let mut reset_all = false;
    Section::fixed(trf("Levels - {target}", &[("target", &target)])).show(ui, |ui, _| {
        if is_content {
            let label = tr("Affects").to_string();
            Field::new(label.clone()).show(ui, |ui, _| {
                let shown = Select::new(label.clone(), Bind::given(levels.affects), &affects_entries).show(ui);
                if let Some(picked) = shown.events.value().copied().filter(|picked| *picked != levels.affects) {
                    affects = Some(picked);
                }
            });
        }
        if affects.is_some() {
            return;
        }

        // The chart's visibility is tested where the editor is placed next, so the request comes right before it
        let shown_request = request_for(display);
        let histogram = match app.histograms.show(&app.session, app.thumbs.preview_device().current(), ui, shown_request) {
            Some(PanelHistogram::Levels(histogram)) => Some(histogram),
            _ => None,
        };
        let data = histogram.map(|histogram| display.data(histogram));
        let mut editor = LevelsEditor::new(tr("Levels").to_string(), Bind::given(level_values(edited)))
            .id_salt(editor_salt)
            .range(0.0..=1.0)
            .step(LEVELS_STEP)
            .min_gap(MIN_GAP_STEPS)
            .gamma_range(gamma_range.clone())
            .captions(false)
            .fields(LevelsFields::OnDemand)
            .outputs(LevelsOutputs::KeepSides)
            .guides(QuarterGuides::Lines);
        if let Some(data) = &data {
            editor = editor.histogram(data);
        }
        let shown = editor.show(ui);
        // A field left with text that is no number keeps it and the focus: the switch of the curve edited waits for it
        let invalid_draft = shown.invalid;
        if invalid_draft {
            Notice::new(Tone::Warn, tr("Enter a finite number").to_string()).layout(NoticeLayout::Inline).announce(Politeness::Polite).show(ui);
        }
        let events: Vec<EditEvent<LevelValues>> = shown.edit.events.iter().cloned().collect();
        if let Some((value, merge)) = merged(ui.ctx(), &events).into_iter().reduce(|(_, merge), (value, next)| (value, merge && next)) {
            edited = LevelsCurve {
                in_low: value.in_black as f32,
                in_high: value.in_white as f32,
                gamma: value.gamma as f32,
                out_low: value.out_black as f32,
                out_high: value.out_white as f32,
            };
            edit = Some(merge);
        }

        if shows_colors {
            let shown = Segmented::new(tr("Histogram view").to_string(), Bind::given(display), &display_entries).show(ui);
            if let Some(view) = shown.events.value().copied().filter(|view| *view != display && !invalid_draft) {
                picked_display = Some(view);

                // The focus follows the pick to its segment, as a keyboard pick leaves it, out of a number field the
                // pointer left: the strip's segments are its parts, one per entry in order
                if let Some(at) = LevelsDisplay::ALL.iter().position(|shown| *shown == view) {
                    focus::request(ui.ctx(), FocusTarget::Part(shown.response.id, SEGMENT_PART.at(at as u64)));
                }

                // An edit committed in this pass belongs to the curve it was made on; the pick shows from the next pass
                if edit.is_none() {
                    display = view;
                    edited = curve_for(view);
                }
            }
        }

        let request = request_for(display);

        // A pick can switch histogram stages after this pass's chart was drawn
        let histogram = histogram.filter(|_| request == shown_request);
        let auto_range = histogram.and_then(|histogram| auto_input_range(display.auto_counts(histogram)));
        let counts_pending = histogram.is_none() && app.histograms.can_request_auto(&app.session, request);

        if edit.is_some() || picked_display.is_some() {
            app.histograms.cancel_auto();
        }

        // A pending Auto writes only while the curve it fits keeps the input ends it was asked for
        let live_curve = curve_for(display);
        let destination_bounds = (live_curve.in_low, live_curve.in_high);
        let apply_auto = app.histograms.take_auto(display, destination_bounds);

        let mut clicked = None;
        let mut clamp = None;
        Row::new().show(ui, |ui, _| {
            let buttons = [
                (LevelsAction::Reset, tr("Reset"), edited != LevelsCurve::default()),
                (LevelsAction::Auto, tr("Auto"), auto_range.is_some() || counts_pending),
                (LevelsAction::Invert, tr("Invert"), true),
            ];
            for (action, label, enabled) in buttons {
                if Button::new(label.to_string()).enabled(enabled).show(ui).clicked() {
                    clicked = Some(action);
                }
            }
            let shown = Switch::new(Bind::given(levels.clamp)).label(tr("Clamp").to_string()).show(ui);
            if let Some(on) = shown.events.value().copied().filter(|on| *on != levels.clamp) {
                clamp = Some(on);
            }
        });

        // Clamp changes what the combined stage samples: counts taken before it are stale
        let input_changed = clamp.is_some() && matches!(request, HistogramRequest::CombinedLevels(..));
        if let Some(on) = clamp {
            if input_changed {
                app.histograms.cancel_auto();
            }
            // Applied in this pass, so an Auto clicked with it samples the clamped input
            app.run("effect.set", json!({"effect": effect_id.0, "clamp": on}));
        }

        // Counts that arrive after Auto was clicked apply it in the pass they arrive in; an Auto clicked with Clamp waits for the new counts
        let action = clicked.or((apply_auto && !input_changed).then_some(LevelsAction::Auto));
        let auto_range = auto_range.filter(|_| !input_changed);
        match (action, auto_range) {
            (Some(LevelsAction::Auto), None) if counts_pending || input_changed => {
                app.histograms.request_auto(&app.session, request, display, destination_bounds);
                ui.ctx().request_repaint();
            }
            (Some(LevelsAction::Reset), _) => edited = LevelsCurve::default(),
            (Some(LevelsAction::Auto), Some((low, high))) => (edited.in_low, edited.in_high) = (low, high),
            (Some(LevelsAction::Invert), _) => std::mem::swap(&mut edited.out_low, &mut edited.out_high),
            _ => {}
        }
        if action.is_some() {
            edit = Some(false);
        }

        if shows_colors {
            reset_all = Button::new(tr("Reset all").to_string()).icon(IconId::new("reset")).enabled(*levels != levels.reset()).show(ui).clicked();
        }
    });

    if let Some(view) = picked_display {
        app.levels_tabs.remember(layer.id, effect_id, view);
    }
    if let Some(Some(picked)) = affects {
        app.histograms.cancel_auto();
        app.run("effect.set", json!({"effect": effect_id.0, "affects": picked.id()}));
        return;
    }
    // Auto or Invert with nothing to change would add an empty undo step
    let (mut params, merge) = if reset_all {
        let mut params = json!(LevelsCurve::default());
        let defaults = Levels::RGB_COMPONENTS.into_iter().map(|name| (name.to_owned(), serde_json::Value::Null)).collect();
        params["rgb"] = serde_json::Value::Object(defaults);
        (params, false)
    } else if let Some(merge) = edit
        && edited != curve_for(display)
    {
        let params = match display.component() {
            Some(index) => json!({"rgb": {(Levels::RGB_COMPONENTS[index]): edited}}),
            None => json!(edited),
        };
        (params, merge)
    } else {
        return;
    };
    params["effect"] = json!(effect_id.0);
    params["merge"] = json!(merge);
    app.histograms.cancel_auto();
    app.run("effect.set", params);
}

/// `curve` as the editor's values
fn level_values(curve: LevelsCurve) -> LevelValues {
    LevelValues::new(f64::from(curve.in_low), f64::from(curve.gamma), f64::from(curve.in_high), f64::from(curve.out_low), f64::from(curve.out_high))
}

/// What a content levels can remap: its texture set's channels but normal maps (levels pass them through); levels from before the choice first, remapping all of them
fn affects_choices(app: &TextureCraftApp, layer: &Layer, levels: &Levels) -> Vec<Option<Channel>> {
    let project = &app.session.doc.project;
    let channels = project.locate(layer.id).and_then(|(set, _, _)| project.texture_set(set).ok()).map(|set| set.channel_list()).unwrap_or_default();
    let remappable = channels.into_iter().filter(|channel| channel.kind() != ChannelKind::NormalMap).map(Some);
    levels.affects.is_none().then_some(None).into_iter().chain(remappable).collect()
}

/// The name of what a levels remaps
fn affects_name(affects: Option<Channel>) -> String {
    affects.map_or_else(|| tr("All channels").to_string(), |channel| tr(channel.label()).to_string())
}

/// The input range Auto picks: the first to the last bucket holding more than [`AUTO_MIN_SHARE`] of the texels
fn auto_input_range(counts: &[u32]) -> Option<(f32, f32)> {
    let total: u64 = counts.iter().map(|&count| u64::from(count)).sum();
    let holds_enough = |count: &u32| f64::from(*count) > total as f64 * AUTO_MIN_SHARE;
    let first = counts.iter().position(holds_enough)?;
    let last = counts.iter().rposition(holds_enough)?;
    let bucket_count = counts.len() as f32;
    Some((first as f32 / bucket_count, (last + 1) as f32 / bucket_count))
}

#[cfg(test)]
mod tests {
    use super::auto_input_range;
    use crate::histogram_cache::HISTOGRAM_BUCKETS;

    #[test]
    fn auto_skips_buckets_under_the_share() {
        let mut counts = vec![0u32; HISTOGRAM_BUCKETS];
        counts[3] = 1;
        counts[10] = 5_000;
        counts[40] = 5_000;
        counts[60] = 1;

        assert_eq!(auto_input_range(&counts), Some((10.0 / HISTOGRAM_BUCKETS as f32, 41.0 / HISTOGRAM_BUCKETS as f32)));
    }

    #[test]
    fn auto_has_nothing_to_fit_in_an_empty_histogram() {
        assert_eq!(auto_input_range(&[0; HISTOGRAM_BUCKETS]), None);
        assert_eq!(auto_input_range(&[]), None);
    }
}
