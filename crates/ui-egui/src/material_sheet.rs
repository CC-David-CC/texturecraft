//! The Material section of a brush tool's Properties: the channel strip, then one card per channel that is on with the value the brush paints there

use std::cell::Cell;
use std::ops::RangeInclusive;

use craft::behavior::IconId;
use craft::color_ui::ui::{ColorPopoverKind, TrackRamp};
use craft::theme::Srgba;
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, clicked};
use craft::ui::display::{Picture, Shade, Text};
use craft::ui::form::{Field, FieldDecimals, SliderField, SliderFieldLayout};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::runtime::env::Label;
use craft::ui::value_drag::TrackFace;
use egui::{CornerRadius, Shape, Ui};
use serde_json::json;
use texturecraft_engine::Tool;
use texturecraft_engine::core::{Channel, ChannelKind};

use crate::TextureCraftApp;
use crate::edit_merge::merged;
use crate::fill_material_panel::shown_color;
use crate::i18n::tr;
use crate::source_slot::SourceSlot;

/// The channel strip (the tool's pills), then a card per channel that is on; the eraser only picks channels
pub(crate) fn material_section(app: &mut TextureCraftApp, ui: &mut Ui) {
    // PLAN: assumed show(app, ui, label, caption: Option<Label>) (decision 11, tools-w4); the strip has no caption here
    let enabled = crate::tool_channel_pills::show(app, ui, tr("Channels"), None);
    if app.session.tool.tool == Tool::Eraser {
        return;
    }
    for channel in enabled {
        channel_card(app, ui, channel);
    }
}

/// One channel's card: its swatch, name and source, the reset to the channel's default, then its colour bar or gray ramp (a normal paints flat and has none)
fn channel_card(app: &mut TextureCraftApp, ui: &mut Ui, channel: Channel) {
    let slot = SourceSlot::Channel(channel);
    let default = channel.default_value();
    let value = if channel.kind() == ChannelKind::NormalMap { default } else { app.session.tool.values.get(&channel).copied().unwrap_or(default) };
    let line = if channel.kind() == ChannelKind::NormalMap { tr("Flat") } else { tr("Uniform") };

    let mut reset = false;
    Row::new().fill_width().show(ui, |ui, _| {
        Picture::painter("", ThumbAspect::new(1, 1), |cx, rect| {
            cx.data_shapes(vec![Shape::rect_filled(rect, CornerRadius::ZERO, shown_color(value))]);
        })
        .show(ui);
        Stack::new().fill_width().show(ui, |ui, _| {
            Text::new(slot.name()).show(ui);
            Text::new(line).shade(Shade::Muted).show(ui);
        });
        let button = IconButton::new(IconId::new("reset")).label(tr("Restore defaults")).enabled(value != default).show(ui);
        reset |= clicked(&button);
    });
    if reset {
        app.run("tool.material", json!({"channel": channel.id(), "value": default}));
    }
    channel_value(app, ui, channel);
}

/// The control of one channel's value: a colour bar for a colour, a gray ramp with an invert button for a scalar; a normal paints flat and has none
pub(crate) fn channel_value(app: &mut TextureCraftApp, ui: &mut Ui, channel: Channel) {
    let slot = SourceSlot::Channel(channel);
    let kind = channel.kind();
    let default = channel.default_value();
    let value = app.session.tool.values.get(&channel).copied().unwrap_or(default);
    match kind {
        ChannelKind::Color => {
            if let Some(changed) = crate::color_bar::color_bar(app, ui, slot.name(), None, value, ColorPopoverKind::Hanging) {
                app.run("tool.material", json!({"channel": channel.id(), "color": changed.color, "merge": changed.merge}));
            }
        }
        ChannelKind::Scalar | ChannelKind::Signed => {
            if let Some((gray, merge)) = gray_ramp(ui, slot.name(), value[0], slot.range()) {
                app.run("tool.material", json!({"channel": channel.id(), "value": gray, "merge": merge}));
            }
        }
        ChannelKind::NormalMap => {
            Text::new(tr("Normal: painting uses the flat normal")).shade(Shade::Muted).show(ui);
        }
    }
}

/// A black-to-white slider over `range` with an invert button at its end; the value an edit or the invert gives, if either happened, with whether it continues the undo step its gesture opened (the invert is a step of its own). The invert mirrors the value inside the range: `1 - v` over 0..1, `-v` over -1..1.
pub(crate) fn gray_ramp(ui: &mut Ui, label: impl Into<Label>, value: f32, range: RangeInclusive<f32>) -> Option<(f32, bool)> {
    let label: Label = label.into();
    let (low, high) = (*range.start(), *range.end());
    let edited = Cell::new(None);
    Field::new(label.clone())
        .trailing(|ui, _| {
            let invert = IconButton::new(IconId::new("contrast")).label(tr("Invert")).show(ui);
            if clicked(&invert) {
                edited.set(Some((low + high - value, false)));
            }
        })
        .show(ui, |ui, _| {
            let ramp = TrackFace::new(TrackRamp::new(vec![Srgba::rgb(0.0, 0.0, 0.0), Srgba::rgb(1.0, 1.0, 1.0)], false));
            let shown = SliderField::new(label.clone(), Bind::given(f64::from(value)), f64::from(low)..=f64::from(high))
                .layout(SliderFieldLayout::Inline)
                .step(0.01)
                .field_decimals(FieldDecimals::Fixed(2))
                .track_face(ramp)
                .show(ui);
            let events: Vec<_> = shown.events.iter().cloned().collect();
            let steps = merged(ui.ctx(), &events);
            if let Some(&(last, _)) = steps.last() {
                edited.set(Some((last as f32, steps.iter().all(|&(_, merge)| merge))));
            }
        });
    edited.get()
}
