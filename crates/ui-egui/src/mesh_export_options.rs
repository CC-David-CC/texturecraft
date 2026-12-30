//! File > Export Mesh asks for the mesh export options first; Export then leads to the file choice

use craft::behavior::IconId;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, FieldLayout, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::dialog::Dialog;
use craft::ui::display::Icon;
use craft::ui::form::Field;
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::project_form::NOT_AVAILABLE;

/// Value of the "Without displacement/tessellation" choice, the only one TextureCraft offers.
const WITHOUT_DISPLACEMENT: u8 = 1;
/// Value of the "With displacement/tessellation" choice.
const WITH_DISPLACEMENT: u8 = 2;
/// Index of the Export button in the dialog's `buttons` array, which `DialogOutput::picked` reports.
const EXPORT: usize = 0;

/// The prompt, while File > Export Mesh waits on it
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    if app.ui.windows.mesh_export_options != Some(app.session.project_id) {
        app.ui.windows.mesh_export_options = None;
        return;
    }

    let mut open = true;
    let output = Dialog::new(tr("Mesh Export Options"))
        .opened(Bind::bound(&mut open))
        .buttons([FooterButton::new(tr("Export"), DialogRole::Accept), FooterButton::new(tr("Cancel"), DialogRole::Cancel)])
        .show(ui, |ui, _| {
            // TextureCraft exports the mesh as it is: triangulated, without displacement
            RadioGroup::new(tr("Mesh export mode"), Bind::given(WITHOUT_DISPLACEMENT)).show(ui, |ui, _| {
                Radio::new(WITHOUT_DISPLACEMENT).label(tr("Without displacement/tessellation")).show(ui);
                option(
                    ui,
                    tr("Apply triangulation"),
                    false,
                    |ui| {
                        Checkbox::new(Bind::given(true))
                            .enabled(false)
                            .tooltip(TooltipSpec::new(tr("Apply triangulation")).disabled_text(tr(NOT_AVAILABLE)))
                            .show(ui);
                    },
                    &[
                        tr("Splits every face with more than three corners into triangles; triangles stay as they are."),
                        tr("TextureCraft keeps meshes as triangles, so the exported mesh is always triangulated."),
                    ],
                );
                option(
                    ui,
                    tr("Recompute vertex normals"),
                    true,
                    |ui| {
                        Checkbox::new(Bind::bound(&mut app.ui.mesh_recompute_normals)).show(ui);
                    },
                    &[
                        tr("Replaces the mesh's vertex normals with newly computed ones in the exported file."),
                        tr("On: smooth area-weighted normals from the exported geometry. Off: the project's stored normals. The project itself is not changed."),
                    ],
                );
                Radio::new(WITH_DISPLACEMENT)
                    .label(tr("With displacement/tessellation"))
                    .enabled(false)
                    .tooltip(TooltipSpec::new(tr("With displacement/tessellation")).disabled_text(tr(NOT_AVAILABLE)))
                    .show(ui);
            });
        });

    if output.closed.is_some() || !open {
        app.ui.windows.mesh_export_options = None;
    }
    if output.picked == Some(EXPORT) {
        let ctx = ui.ctx().clone();
        crate::windows::file_action(app, &ctx, "file.exportMesh");
    }
}

/// An option row under the "Without displacement" choice, named `name`: the check box `check` shows, its name after
/// it, the row a child of the radio, and an info icon at the line's end whose tooltip holds the paragraphs `info`,
/// separated by a blank line. The icon is named for its option, so each one is told apart. A row that is not
/// `enabled` shows its name greyed with its greyed check box, as it always did.
fn option(ui: &mut Ui, name: &str, enabled: bool, mut check: impl FnMut(&mut Ui), info: &[&str]) {
    let about = trf("About {option}", &[("option", &name)]);
    let note = info.join("\n\n");
    Field::new(name.to_owned())
        .enabled(enabled)
        .level(1)
        .layout(FieldLayout::After)
        .trailing(move |ui, _| {
            Icon::new(IconSpec::svg(IconId::new("info"))).label(about.clone()).tooltip(TooltipSpec::new(note.clone())).show(ui);
        })
        .show(ui, |ui, _| check(ui));
}
