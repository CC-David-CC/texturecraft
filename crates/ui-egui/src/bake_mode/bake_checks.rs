//! Problems the next bake would have, listed above the bake bar before Bake is pressed

use craft::theme::variant::Tone;
use craft::ui::contract::{MemoProps, MemoView, Show};
use craft::ui::layout::Placed;
use craft::ui::layout_components::Stack;
use craft::ui::notices::{Notice, NoticeLayout};
use egui::Ui;
use texturecraft_engine::Session;

use crate::TextureCraftApp;
use crate::i18n::trf;

/// Share of a texture set's UV layout that may overlap before it is listed (as mesh import warns)
const UV_OVERLAP_WARNING: f32 = 0.01;

/// How many part names a warning spells out before "and N more"
const NAMES_SHOWN: usize = 3;

/// What the warnings line reads: the key stands for everything the warnings read of the session
#[derive(MemoProps)]
struct WarningInputs<'a> {
    key: String,
    #[memo_props(covered_by = "key", reason = "the key folds in every session value the warnings read, and the high poly's generation")]
    session: &'a Session,
}

/// The warnings line above the bake bar in the 3D view, until a bake starts
pub(crate) fn warnings_line<'c>(app: &'c TextureCraftApp) -> Option<Placed<'c>> {
    if app.bake_progress().is_some() {
        return None;
    }
    let key = inputs_key(&app.session);
    let session = &app.session;
    Some(Placed::container("bake_warnings", Stack::new(), move |ui, _| {
        MemoView::new("bake_warnings", WarningInputs { key: key.clone(), session }, show_warnings).show(ui);
    }))
}

/// One inline warning per problem, worked out again only when the key changes
fn show_warnings(inputs: &mut WarningInputs<'_>, ui: &mut Ui) {
    for line in warnings(inputs.session) {
        Notice::new(Tone::Warn, line).layout(NoticeLayout::Inline).show(ui);
    }
}

/// Everything the warnings read or show: the low poly, the UI language, the high poly's generation, and per included set its name, material, high-poly settings, UV tile resolutions and the tiles left out of the bake
fn inputs_key(session: &Session) -> String {
    let sets: Vec<_> = baked_sets(session)
        .filter_map(|index| {
            let set = session.doc.project.texture_sets.get(index)?;
            Some((index, &set.name, set.material, &set.bake.high_poly, &set.tile_resolutions, &set.bake_excluded_tiles))
        })
        .collect();

    format!("{}|{}|{}|{sets:?}", session.mesh_id, session.doc.bake_meshes.high_generation(), crate::i18n::current().code)
}

/// The texture sets the next bake includes
pub(crate) fn baked_sets(session: &Session) -> impl Iterator<Item = usize> + '_ {
    session.doc.project.texture_sets.iter().enumerate().filter(|(_, set)| set.bake.common.is_enabled && set.has_enabled_bake_tiles()).map(|(index, _)| index)
}

/// Overlapping UVs per included set, its low-poly parts "By Mesh Name" pairs with nothing, then the high-poly parts no included set bakes from
pub(crate) fn warnings(session: &Session) -> Vec<String> {
    let mut lines = Vec::new();
    let included: Vec<usize> = baked_sets(session).collect();
    for &index in &included {
        let Some(set) = session.doc.project.texture_sets.get(index) else { continue };

        match session.bake_uv_overlap(index) {
            Ok(overlap) if overlap > UV_OVERLAP_WARNING => {
                let percent = format!("{:.1}", overlap * 100.0);
                lines.push(trf(
                    "{set}: {percent}% of the UV layout overlaps, so those texels bake one place for several",
                    &[("set", &set.name), ("percent", &percent)],
                ));
            }
            Ok(_) => {}
            Err(_) => lines.push(trf("{set}: the UV layout could not be checked for overlaps", &[("set", &set.name)])),
        }

        let Ok(Some(pairs)) = session.bake_name_pairs(index) else { continue };

        let unpaired_low: Vec<&str> = pairs.iter().filter(|pair| pair.high.is_none()).filter_map(|pair| pair.low.as_deref()).collect();
        if !unpaired_low.is_empty() {
            lines.push(trf("{set}: no high poly part matches {names}", &[("set", &set.name), ("names", &listed(&unpaired_low))]));
        }
    }

    let unpaired_high = session.bake_unpaired_high_parts(&included).unwrap_or_default();
    if !unpaired_high.is_empty() {
        let names: Vec<&str> = unpaired_high.iter().map(String::as_str).collect();
        lines.push(trf("No low poly part matches {names}", &[("names", &listed(&names))]));
    }

    lines
}

/// `names` joined, the first few spelled out and the rest counted
fn listed(names: &[&str]) -> String {
    let shown = names.iter().take(NAMES_SHOWN).copied().collect::<Vec<_>>().join(", ");
    match names.len().checked_sub(NAMES_SHOWN).filter(|more| *more > 0) {
        Some(more) => trf("{names} and {count} more", &[("names", &shown), ("count", &more)]),
        None => shown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_engine::core::MeshMatchMode;

    /// Part `index` named `name` (an OBJ object): a quad at x offset `x` whose UVs span `u` to `u` + 0.2
    fn quad(name: &str, index: usize, x: f32, u: f32) -> String {
        let first = index * 4 + 1;
        format!(
            "o {name}\nv {x} 0 0\nv {} 0 0\nv {} 1 0\nv {x} 1 0\nvt {u} 0\nvt {} 0\nvt {} 1\nvt {u} 1\nf {first}/{first} {}/{} {}/{} {}/{}\n",
            x + 1.0,
            x + 1.0,
            u + 0.2,
            u + 0.2,
            first + 1,
            first + 1,
            first + 2,
            first + 2,
            first + 3,
            first + 3
        )
    }

    fn session(overlapping: bool) -> Session {
        let names = ["Box_low", "Lid_low", "Bolt_low", "Nut_low", "Pin_low"];
        let obj: String =
            names.iter().enumerate().map(|(index, name)| quad(name, index, index as f32 * 2.0, if overlapping { 0.0 } else { index as f32 * 0.2 })).collect();
        Session::from_mesh_bytes("parts.obj", obj.as_bytes(), 128, "parts").unwrap()
    }

    #[test]
    fn a_clean_setup_lists_nothing() {
        let mut session = session(false);
        assert_eq!(warnings(&session), Vec::<String>::new());
        session.add_high_poly_bytes("high.obj", b"o Box_high\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec()).unwrap();
        assert_eq!(warnings(&session), Vec::<String>::new(), "\"Always\" pairs every part");
    }

    #[test]
    fn renaming_a_set_changes_the_warning_inputs_and_the_lines() {
        let mut session = session(true);
        let key = inputs_key(&session);
        let before = warnings(&session);
        assert!(before.iter().any(|line| line.starts_with(&session.doc.project.texture_sets[0].name)), "{before:?}");

        session.doc.project.texture_sets[0].name = "Renamed".into();
        assert_ne!(inputs_key(&session), key, "the name is part of the key");
        let after = warnings(&session);
        assert!(after.iter().any(|line| line.starts_with("Renamed:")), "{after:?}");
    }

    #[test]
    fn leaving_the_overlapping_tile_out_changes_the_warning_inputs_and_the_lines() {
        // One quad in tile 1001, two on the same UVs in tile 1002
        let obj = [quad("First_low", 0, 0.0, 0.0), quad("Second_low", 1, 2.0, 1.0), quad("Third_low", 2, 4.0, 1.0)].concat();
        let mut session = Session::from_mesh_bytes("tiles.obj", obj.as_bytes(), 128, "tiles").unwrap();
        let key = inputs_key(&session);
        assert_eq!(warnings(&session).len(), 1, "tile 1002 overlaps");

        session.doc.project.texture_sets[0].bake_excluded_tiles.insert(1002);
        assert_ne!(inputs_key(&session), key, "the left-out tiles are part of the key");
        assert_eq!(warnings(&session), Vec::<String>::new(), "tile 1001 alone has no overlap");
    }

    #[test]
    fn a_rebuilt_high_poly_gives_new_warning_inputs() {
        let high = b"o Box_high\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec();
        let mut session = session(false);

        session.add_high_poly_bytes("high.obj", high.clone()).unwrap();
        let first = inputs_key(&session);

        let _ = session.undo();
        let undone = inputs_key(&session);
        session.add_high_poly_bytes("high.obj", high).unwrap();
        let again = inputs_key(&session);

        assert_ne!(first, undone, "removing the high poly changes the key");
        assert_ne!(again, first, "an equal high poly added again is a new one, though undo went back in between");
        assert_ne!(again, undone);
    }

    #[test]
    fn overlapping_uvs_and_unpaired_parts_are_listed() {
        let mut session = session(true);
        session
            .add_high_poly_bytes("high.obj", b"o Box_high\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\no Spare_high\nv 2 0 0\nv 3 0 0\nv 2 1 0\nf 4 5 6\n".to_vec())
            .unwrap();
        session.doc.project.texture_sets[0].bake.high_poly.match_mode = MeshMatchMode::ByMeshName;
        let set = session.doc.project.texture_sets[0].name.clone();

        assert_eq!(
            warnings(&session),
            [
                format!("{set}: 100.0% of the UV layout overlaps, so those texels bake one place for several"),
                format!("{set}: no high poly part matches Lid_low, Bolt_low, Nut_low and 1 more"),
                "No low poly part matches Spare_high".to_owned(),
            ]
        );

        session.doc.project.texture_sets[0].bake.common.is_enabled = false;
        assert_eq!(warnings(&session), Vec::<String>::new(), "a set the bake leaves out is not checked");
    }
}
