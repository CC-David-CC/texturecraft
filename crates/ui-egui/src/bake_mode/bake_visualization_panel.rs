//! The Baking Visualization card in the top-start corner of bake mode's 3D view

use craft::behavior::cursor::IconId;
use craft::color_ui::ui::{ColorPopover, ColorPopoverKind, PickedColor, ScreenPickGesture};
use craft::theme::Srgba;
use craft::ui::buttons::{IconButton, ToggleButton};
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, BodyCx, Entry, FieldLayout, LeastWidth, Props as _, Show, ShowContainer, Sizing, TooltipSpec};
use craft::ui::display::Icon;
use craft::ui::form::{Field, FieldDecimals, SliderField};
use craft::ui::layout::Placed;
use craft::ui::layout_components::Stack;
use craft::ui::pickers::Select;
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{Panel, Section};
use egui::Ui;
use texturecraft_engine::core::{BakeResolution, BakedMap};
use texturecraft_render::BakeOverlay;

use super::BakeVisualizationToggles;
use super::map_preview_fold::MapPreviewFold;
use crate::TextureCraftApp;
use crate::i18n::{n_, tr, trf};
// PLAN: assumed path of ct.A2's `picker_setup` and `take_picked` (controls-w9).
use crate::color_bar::{picker_setup, take_picked};
use crate::state::BakeCardSections;

/// The map preview's sizes and how the list names them
const PREVIEW_SIZES: [(BakeResolution, &str); 4] =
    [(BakeResolution::R128, "128"), (BakeResolution::R256, "256"), (BakeResolution::R512, "512"), (BakeResolution::R1024, "1K")];

/// The neutral material's quality steps: samples per pixel and their names
const QUALITIES: [(u32, &str); 6] = [
    (4, n_("Very Low (4 spp)")),
    (16, n_("Low (16 spp)")),
    (32, n_("Medium (32 spp)")),
    (64, n_("High (64 spp)")),
    (128, n_("Very High (128 spp)")),
    (256, n_("Ultra (256 spp)")),
];

/// The overlays that have a colour, each the owner of its own screen pick
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overlay {
    HighPoly,
    MatchingError,
    CageSurface,
    CageWire,
    MissingSeams,
    ProjectMesh,
}

impl Overlay {
    const ALL: [Overlay; 6] = [Overlay::HighPoly, Overlay::MatchingError, Overlay::CageSurface, Overlay::CageWire, Overlay::MissingSeams, Overlay::ProjectMesh];

    /// The key the overlay's screen pick is asked and answered under
    fn id(self) -> &'static str {
        match self {
            Overlay::HighPoly => "bake_high_poly_color",
            Overlay::MatchingError => "bake_matching_error_color",
            Overlay::CageSurface => "bake_cage_surface_color",
            Overlay::CageWire => "bake_cage_wire_color",
            Overlay::MissingSeams => "bake_missing_seam_color",
            Overlay::ProjectMesh => "bake_project_mesh_color",
        }
    }

    /// The overlay's English name, as the row shows it
    fn label(self) -> &'static str {
        match self {
            Overlay::HighPoly => "Mesh",
            Overlay::MatchingError => "Matching Error",
            Overlay::CageSurface => "Cage Surface",
            Overlay::CageWire => "Cage Wireframe",
            Overlay::MissingSeams => "Missing Seams on Hard Edges",
            Overlay::ProjectMesh => "Project Mesh",
        }
    }

    /// The overlay's settings in `toggles`
    fn slot(self, toggles: &mut BakeVisualizationToggles) -> &mut BakeOverlay {
        match self {
            Overlay::HighPoly => &mut toggles.high_poly_mesh,
            Overlay::MatchingError => &mut toggles.matching_error,
            Overlay::CageSurface => &mut toggles.cage_surface,
            Overlay::CageWire => &mut toggles.cage_wire,
            Overlay::MissingSeams => &mut toggles.missing_seams,
            Overlay::ProjectMesh => &mut toggles.project_mesh,
        }
    }
}

/// What the card changed in a pass: the settings and fold states it edited, and the overlay whose eyedropper was pressed
// PLAN: the contract names an enum; a pass can report an edit and an arm together, so it is a struct.
pub(crate) struct CardEdit {
    toggles: Option<BakeVisualizationToggles>,
    sections: Option<BakeCardSections>,
    arm: Option<Overlay>,
}

impl CardEdit {
    /// Writes the edited copies back and arms the screen pick of the overlay whose eyedropper was pressed.
    pub(crate) fn apply(self, app: &mut TextureCraftApp) {
        if let Some(toggles) = self.toggles {
            app.ui.bake_visualization = toggles;
        }
        if let Some(sections) = self.sections {
            app.ui.bake_card = sections;
        }
        if let Some(overlay) = self.arm {
            app.screen_pick.arm(overlay.id());
        }
    }
}

/// Writes the colours the eyedropper answered into the overlays, before the card is built, so it shows them in the same pass
pub(crate) fn take_picks(app: &mut TextureCraftApp) {
    for overlay in Overlay::ALL {
        if let Some(color) = take_picked(app, overlay.id()) {
            overlay.slot(&mut app.ui.bake_visualization).color = color;
        }
    }
}

/// What the card reads of the app besides its two copies
#[derive(Clone, Copy)]
struct Inputs {
    matching_error_applies: bool,
    shown: Option<BakedMap>,
    selected: Option<BakedMap>,
    space: craft::color_ui::ui::ShownSpace,
    model: Option<&'static str>,
}

/// The Baking Visualization card for the top-start corner of the 3D view; its edits leave in `out`
pub(crate) fn card<'c>(app: &'c TextureCraftApp, out: &'c mut Option<CardEdit>) -> Option<Placed<'c>> {
    let mut toggles = app.ui.bake_visualization;
    let mut sections = app.ui.bake_card.clone();
    let inputs = Inputs {
        matching_error_applies: super::matching_error_applies(&app.session),
        shown: app.live_preview.shown(),
        selected: super::live_preview::map_settings_shown(app).map(|target| target.map),
        space: app.picker_space,
        model: app.picker_model,
    };
    let body = move |ui: &mut Ui, _: &mut BodyCx<'_>| {
        // A column of settings as wide as a dock column, as the reference's card kept one width: its rows fill the
        // width they are given, so without it the card would measure as the whole view and the corner would drop it
        let arm = Stack::new().width(LeastWidth::DockColumn).show(ui, |ui, _| card_body(ui, &mut toggles, &mut sections, inputs)).inner.flatten();
        let edit = CardEdit {
            toggles: (toggles != app.ui.bake_visualization).then_some(toggles),
            sections: (sections != app.ui.bake_card).then(|| sections.clone()),
            arm,
        };
        (edit.toggles.is_some() || edit.sections.is_some() || edit.arm.is_some()).then_some(edit)
    };
    // As wide and tall as its content; where the view is shorter than the card, the furniture gives it the room left
    // and it scrolls there
    let panel = Panel::new(tr("Baking Visualization")).framed().sizing(Sizing::Content);
    Some(Placed::container_with_output("bake_card", panel, body, out))
}

/// The card's outer section with the eye; returns the overlay whose eyedropper was pressed
fn card_body(ui: &mut Ui, toggles: &mut BakeVisualizationToggles, sections: &mut BakeCardSections, inputs: Inputs) -> Option<Overlay> {
    let mut arm = None;
    let mut hide = toggles.hide_baking_meshes;
    let BakeCardSections { card, high_poly, cage, seams, project_mesh, neutral, map_preview, fold } = sections;
    let mut opens = Opens { high_poly, cage, seams, project_mesh, neutral, map_preview, fold };

    Section::new(tr("Baking Visualization"))
        .open(Bind::bound(card))
        .controls(|ui, _| {
            ToggleButton::new(tr("Hide Baking Meshes"), Bind::bound(&mut hide)).icon(IconId::new("eye_off")).icon_only().show(ui);
        })
        .show(ui, |ui, _| {
            sections_body(ui, toggles, &mut opens, inputs, &mut arm);
        });
    if hide != toggles.hide_baking_meshes {
        toggles.toggle_hiding();
    }
    arm
}

/// The fold states of the card's inner sections
struct Opens<'a> {
    high_poly: &'a mut bool,
    cage: &'a mut bool,
    seams: &'a mut bool,
    project_mesh: &'a mut bool,
    neutral: &'a mut bool,
    map_preview: &'a mut bool,
    fold: &'a mut MapPreviewFold,
}

/// The card's sections below its header; the Matching Error row greys unless `matching_error_applies`
fn sections_body(ui: &mut Ui, toggles: &mut BakeVisualizationToggles, opens: &mut Opens<'_>, inputs: Inputs, arm: &mut Option<Overlay>) {
    // The help sits behind an info icon at the row's end, so the card stays as short as the reference's. The
    // checkbox also carries it, as its tooltip and description: the icon is no Tab stop, so keyboard focus on the
    // checkbox shows it after the tooltip delay, and a screen reader reads it there
    let about = trf("About {option}", &[("option", &tr("Show for Selected Texture Set Only"))]);
    let help = tr("Only the cage and the high poly meshes of the selected texture set show.");
    Field::new(tr("Show for Selected Texture Set Only"))
        .layout(FieldLayout::After)
        .trailing(move |ui, _| {
            Icon::new(IconSpec::svg(IconId::new("info"))).label(about.clone()).tooltip(TooltipSpec::new(help)).show(ui);
        })
        .show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut toggles.selected_set_only)).tooltip(TooltipSpec::new(help)).description(help).show(ui);
        });

    // The eye greys what it hides, and holds the project mesh shown
    let meshes_editable = !toggles.hide_baking_meshes;

    let mut reset = false;
    section(ui, tr("High Definition Mesh (HP)"), opens.high_poly, Some(&mut reset), meshes_editable, |ui, editable| {
        overlay_row(ui, Overlay::HighPoly, toggles, editable, inputs, arm);
        overlay_row(ui, Overlay::MatchingError, toggles, editable && inputs.matching_error_applies, inputs, arm);
    });
    if reset {
        toggles.reset_high_poly();
    }

    let mut reset = false;
    section(ui, tr("Cage"), opens.cage, Some(&mut reset), meshes_editable, |ui, editable| {
        overlay_row(ui, Overlay::CageSurface, toggles, editable, inputs, arm);
        let on = editable && toggles.cage_surface.shown;
        slider(ui, tr("Cage Surface Opacity"), &mut toggles.cage_surface.opacity, on);
        overlay_row(ui, Overlay::CageWire, toggles, editable, inputs, arm);
        let on = editable && toggles.cage_wire.shown;
        slider(ui, tr("Cage Wireframe Opacity"), &mut toggles.cage_wire.opacity, on);
    });
    if reset {
        toggles.reset_cage();
    }

    let mut reset = false;
    section(ui, tr("UV Seams"), opens.seams, Some(&mut reset), true, |ui, editable| {
        overlay_row(ui, Overlay::MissingSeams, toggles, editable, inputs, arm);
    });
    if reset {
        toggles.reset_seams();
    }

    let mut reset = false;
    section(ui, tr("Project Mesh (LP)"), opens.project_mesh, Some(&mut reset), true, |ui, editable| {
        overlay_row(ui, Overlay::ProjectMesh, toggles, editable && meshes_editable, inputs, arm);
        let neutral_editable = editable && toggles.project_mesh.shown && toggles.neutral_shown;
        section(ui, tr("Neutral Material"), opens.neutral, None, neutral_editable, |ui, editable| neutral_material(ui, &mut toggles.neutral, editable));
    });
    if reset {
        toggles.reset_project_mesh();
    }

    // It opens by itself while a preview shows
    if let Some(open) = opens.fold.follow(inputs.shown, inputs.selected, !toggles.map_preview) {
        *opens.map_preview = open;
    }
    let open_before = *opens.map_preview;
    let mut reset = false;
    section(ui, tr("Map Preview"), opens.map_preview, Some(&mut reset), true, |ui, _| {
        Checkbox::new(Bind::bound(&mut toggles.map_preview)).label(tr("Preview the Selected Map")).show(ui);
        let entries: Vec<_> = PREVIEW_SIZES.iter().map(|(size, name)| Entry::new(*size, *name)).collect();
        let size = &mut toggles.map_preview_size;
        let on = toggles.map_preview;
        Field::new(tr("Resolution")).sizing(Sizing::FillWidth).enabled(on).show(ui, |ui, _| {
            Select::new(tr("Resolution"), Bind::bound(size), &entries).enabled(on).show(ui);
        });
    });
    if *opens.map_preview != open_before {
        opens.fold.toggled(*opens.map_preview);
    }
    if reset {
        toggles.reset_map_preview();
    }
}

/// The project mesh's neutral material (picked in the 3D view's view menu): its quality, roughness, metallic, occlusion strength and bent normal,
/// greyed unless `editable`
fn neutral_material(ui: &mut Ui, neutral: &mut texturecraft_render::NeutralMaterial, editable: bool) {
    let entries: Vec<_> = QUALITIES.iter().map(|(samples, name)| Entry::new(*samples, tr(name))).collect();
    Select::new(tr("Quality"), Bind::bound(&mut neutral.samples_per_pixel), &entries).enabled(editable).show(ui);
    slider(ui, tr("Roughness"), &mut neutral.roughness, editable);
    slider(ui, tr("Metallic"), &mut neutral.metallic, editable);
    slider(ui, tr("AO intensity"), &mut neutral.ao_intensity, editable);
    Checkbox::new(Bind::bound(&mut neutral.bent_normal)).label(tr("Bent Normal")).enabled(editable).show(ui);
    let on = editable && neutral.bent_normal;
    slider(ui, tr("Bent Normal Diffuse Amount"), &mut neutral.bent_normal_diffuse, on);
    slider(ui, tr("Bent Normal Specular Amount"), &mut neutral.bent_normal_specular, on);
}

/// A section `title` bound to `open`, with a reset button on its header when `reset` is given (set when it is clicked) and its contents greyed unless `editable`:
/// `body` gets `editable` and greys its rows by it, while the header still opens and closes, as the reference's did
fn section(ui: &mut Ui, title: &'static str, open: &mut bool, reset: Option<&mut bool>, editable: bool, mut body: impl FnMut(&mut Ui, bool)) {
    // Dimmed while the section is closed, as the reference draws it
    let was_open = *open;
    let mut section = Section::new(title).open(Bind::bound(open));
    if let Some(reset) = reset {
        let name = trf("Reset {section}", &[("section", &title)]);
        section = section.controls(move |ui, _| {
            let button = IconButton::new(IconId::new("reset")).label(name.clone()).enabled(was_open && editable).show(ui);
            if button.clicked() {
                *reset = true;
            }
        });
    }
    section.show(ui, |ui, _| body(ui, editable));
}

/// A slider over 0 to 1 with two decimals; `value` changes only when the slider moved it
fn slider(ui: &mut Ui, label: &'static str, value: &mut f32, on: bool) {
    let mut shown = f64::from(*value);
    SliderField::new(label, Bind::bound(&mut shown), 0.0..=1.0).step(0.01).field_decimals(FieldDecimals::Fixed(2)).enabled(on).show(ui);
    let moved = shown as f32;
    if moved != *value {
        *value = moved;
    }
}

/// A checkbox for whether `overlay` shows, with an eyedropper and the color swatch at the end of the row; `on` is whether the row is editable
fn overlay_row(ui: &mut Ui, overlay: Overlay, toggles: &mut BakeVisualizationToggles, on: bool, inputs: Inputs, arm: &mut Option<Overlay>) {
    let slot = overlay.slot(toggles);
    let label = tr(overlay.label());
    let shown = slot.shown;
    let before = PickedColor::rgb(Srgba::from_linear_rgb(slot.color));
    let mut picked = before;
    let mut armed = false;

    Field::new(label)
        .layout(FieldLayout::After)
        .enabled(on)
        .trailing(|ui, _| {
            let pick_name = trf("Pick the {overlay} Color from the Screen", &[("overlay", &label)]);
            if IconButton::new(IconId::new("eyedropper")).label(pick_name).enabled(shown).show(ui).clicked() {
                armed = true;
            }
            let swatch = trf("{overlay} Color", &[("overlay", &label)]);
            let popover =
                ColorPopover::new(swatch, Bind::bound(&mut picked)).kind(ColorPopoverKind::Hanging).picker(picker_setup(inputs.space, inputs.model)).show(ui);
            if matches!(popover.screen_pick, Some(ScreenPickGesture::Clicked)) {
                armed = true;
            }
        })
        .show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut slot.shown)).show(ui);
        });

    if picked.color != before.color {
        slot.color = picked.color.to_linear_rgb();
    }
    if armed {
        *arm = Some(overlay);
    }
}
