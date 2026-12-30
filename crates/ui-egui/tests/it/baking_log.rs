//! The Baking Log panel: the latest bake, map by map

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_engine::bake::{BakeHighState, BakeLogHigh, BakeLogMap, BakeLogMatching, BakeMapState, NamePair};
use texturecraft_engine::core::{BakeResolution, BakedMap};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::state::Mode;

/// What a row named `name` says about its state and why, as its accessible description
fn described(harness: &Harness<'static, TextureCraftApp>, name: &str) -> String {
    harness.get_by_label(name).accesskit_node().description().map(|text| text.to_string()).unwrap_or_default()
}

fn harness() -> Harness<'static, TextureCraftApp> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    for texture_set in &mut session.doc.project.texture_sets {
        texture_set.bake = Default::default();
        texture_set.bake.common.resolution = BakeResolution::R64;
        texture_set.bake.maps.select([BakedMap::Id, BakedMap::Position]);
    }

    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.mode = Mode::Baking;
    harness.run_steps(4);
    harness
}

/// Run frames until the bake ends, then a few more for its result to show
fn run_to_the_end(harness: &mut Harness<'static, TextureCraftApp>) {
    super::step_until(harness, "the end of the bake", |app| app.bake.is_none());
    harness.run_steps(super::SETTLE_FRAMES);
}

/// Bake sets 0 and 1, where set 1 has no tile left to bake, so its bake fails
fn bake_with_set_1_failing(harness: &mut Harness<'static, TextureCraftApp>, failed_set_maps: &[BakedMap]) {
    let set = &mut harness.state_mut().session.doc.project.texture_sets[1];
    set.uv_tiles = vec![1001];
    set.bake_excluded_tiles.insert(1001);
    set.bake.maps.select(failed_set_maps.iter().copied());

    harness.state_mut().start_bake(vec![0, 1]);
    run_to_the_end(harness);
}

#[test]
fn the_baking_process_tab_lists_each_set_and_map_with_how_it_went() {
    let mut harness = harness();
    assert!(harness.state().ui.dock.is_visible(Panel::BakingLog), "the bake layout shows the Baking Log");

    bake_with_set_1_failing(&mut harness, &[BakedMap::Id]);

    let names: Vec<String> = harness.state().session.doc.project.texture_sets.iter().map(|set| set.name.clone()).collect();
    for map in ["ID", "Position"] {
        assert_eq!(described(&harness, &format!("{} {map}", names[0])), "Baked", "set 0's {map} baked");
    }
    assert!(described(&harness, &format!("{} ID", names[1])).starts_with("Not baked"), "set 1's map failed");
}

#[test]
fn a_one_map_bake_lists_only_that_map() {
    let mut harness = harness();

    harness.state_mut().start_bake_of(vec![0], Some(BakedMap::Position));
    run_to_the_end(&mut harness);

    let name = harness.state().session.doc.project.texture_sets[0].name.clone();
    assert_eq!(described(&harness, &format!("{name} Position")), "Baked", "the baked map has a row, and it baked");
    assert!(harness.query_by_label_contains(&format!("{name} ID")).is_none(), "a checked map the bake left alone has no row");
}

#[test]
fn a_canceled_bake_keeps_the_maps_it_finished_and_warns_only_on_the_rest() {
    let mut harness = harness();
    let before = harness.state().session.baked(0).cloned().unwrap_or_default();

    harness.state_mut().start_bake(vec![0, 1]);

    // Leaving Bake mode closes the preview; the bake and the maps it finishes go on
    harness.state_mut().ui.mode = Mode::Painting;
    let state = |app: &TextureCraftApp, set: usize, map: BakedMap| {
        app.session.bake_log.maps.iter().find(|row| row.texture_set == set && row.map == map).map(|row| row.state.clone())
    };
    super::step_until(&mut harness, "set 0's first map", |app| state(app, 0, BakedMap::Id) == Some(BakeMapState::Baked));
    assert!(!harness.state().session.bake_preview_active());

    harness.state_mut().cancel_bake();

    let app = harness.state();
    assert_eq!(state(app, 0, BakedMap::Id), Some(BakeMapState::Baked), "a ticked map keeps its tick");
    for map in [BakedMap::Id, BakedMap::Position] {
        assert_eq!(state(app, 1, map), Some(BakeMapState::Canceled), "set 1 was still queued, so its {map:?} warns");
    }

    // The worker may have queued Position before cancellation
    let row = state(app, 0, BakedMap::Position);
    assert!(matches!(row, Some(BakeMapState::Baked | BakeMapState::Canceled)), "set 0's Position is ticked or, unfinished, warns: {row:?}");
    let after = app.session.baked(0).cloned().unwrap_or_default();
    let changed = |map: BakedMap| match (before.maps.get(&map), after.maps.get(&map)) {
        (Some(old), Some(new)) => !std::sync::Arc::ptr_eq(old, new),
        (old, new) => old.is_some() != new.is_some(),
    };
    for map in [BakedMap::Id, BakedMap::Position] {
        let ticked = state(app, 0, map) == Some(BakeMapState::Baked);
        assert_eq!(changed(map), ticked, "set 0's {map:?} is in the document exactly when its row is ticked");
    }
}

#[test]
fn a_failed_maps_arrow_opens_its_settings() {
    let mut harness = harness();

    // Three rows fit the docked log without scrolling
    harness.state_mut().session.doc.project.texture_sets[0].bake.maps.select([BakedMap::Id]);
    bake_with_set_1_failing(&mut harness, &[BakedMap::Id, BakedMap::Position]);
    harness.state_mut().ui.dock.focus(Panel::CommonSettings);
    harness.run_steps(3);

    assert_eq!(harness.state().session.ts(), 0);
    assert!(harness.query_by_label("Normalization Scale").is_none(), "Position's settings are not shown yet");

    let set_name = harness.state().session.doc.project.texture_sets[1].name.clone();
    // The arrow shows while its row is hovered
    harness.get_by_role_and_label(egui::Role::ListItem, &format!("{set_name} Position")).hover();
    harness.run_steps(2);
    harness.get_by_label(&format!("Open the {set_name} Position settings")).click();
    harness.run_steps(3);

    assert_eq!(harness.state().session.ts(), 1, "the failed map's texture set is the active one");
    assert!(harness.state().ui.dock.is_visible(Panel::MeshMapSettings), "the arrow fronts Mesh Map Settings");
    harness.get_by_label("Normalization Scale");
    assert!(
        harness.query_by_label(&format!("Open the {} ID settings", harness.state().session.doc.project.texture_sets[0].name)).is_none(),
        "a baked map has no arrow"
    );
}

#[test]
fn the_baking_process_list_follows_the_map_being_baked() {
    let mut harness = harness();
    for set in 0..2 {
        harness.state_mut().session.doc.project.texture_sets[set].bake.maps.select([BakedMap::Normal, BakedMap::WorldNormal, BakedMap::Id, BakedMap::Position]);
    }

    harness.state_mut().start_bake(vec![0, 1]);
    let last_row_baking = |app: &TextureCraftApp| app.session.bake_log.maps.last().is_some_and(|row| row.state == BakeMapState::Baking);
    super::step_until(&mut harness, "the last map's bake", last_row_baking);
    harness.run_steps(super::SETTLE_FRAMES);

    let app = harness.state();
    let (first, last) = (app.session.bake_log.maps.first().cloned(), app.session.bake_log.maps.last().cloned());
    let map_name = |map| match map {
        BakedMap::Normal => "Normal",
        BakedMap::WorldNormal => "World Space Normal",
        BakedMap::Id => "ID",
        _ => "Position",
    };
    let name = |row: Option<BakeLogMap>| row.map(|row| format!("{} {}", row.set_name, map_name(row.map))).unwrap_or_default();
    let (first, last) = (name(first), name(last));
    let list = harness.get_by_label("Maps of the latest bake").rect();
    let in_view = |label: &str| harness.query_by_role_and_label(egui::Role::ListItem, label).is_some_and(|row| list.contains_rect(row.rect()));
    assert!(in_view(&last), "the list scrolled to the map being baked, below its first rows");
    assert!(!in_view(&first), "the rows are more than the list shows, so following the bake scrolled the first one away");
}

/// Put a finished bake of set 0's ID and Position maps in the log, the Position map ending as `position`
fn log_a_bake(harness: &mut Harness<'static, TextureCraftApp>, position: BakeMapState) -> String {
    let set_name = harness.state().session.doc.project.texture_sets[0].name.clone();
    let row = |map, state| BakeLogMap { texture_set: 0, set_name: set_name.clone(), map, state };
    harness.state_mut().session.bake_log.maps = vec![row(BakedMap::Id, BakeMapState::Baked), row(BakedMap::Position, position)];
    harness.run_steps(3);
    set_name
}

#[test]
fn the_issues_filter_keeps_only_the_maps_with_a_problem() {
    let mut harness = harness();
    let set_name = log_a_bake(&mut harness, BakeMapState::Failed("The high poly file could not be read.".into()));
    harness.get_by_label(&format!("{set_name} ID"));
    harness.get_by_label("1");

    harness.get_by_label("Show only rows with an issue").click();
    harness.run_steps(3);

    assert!(harness.query_by_label(&format!("{set_name} ID")).is_none(), "a baked map is filtered out");
    assert!(described(&harness, &format!("{set_name} Position")).starts_with("Not baked"), "the failed map stays");
    assert!(harness.query_by_label("Turn off the issues filter to see every row.").is_none(), "an issue left: no empty text");
}

#[test]
fn the_issues_filter_says_so_when_nothing_went_wrong() {
    let mut harness = harness();
    let set_name = log_a_bake(&mut harness, BakeMapState::Baked);

    harness.get_by_label("Show only rows with an issue").click();
    harness.run_steps(3);

    assert!(harness.query_by_label(&format!("{set_name} ID")).is_none());
    harness.get_by_label_contains("Every map so far baked without a problem.");
    harness.get_by_label_contains("Turn off the issues filter to see every row.");

    harness.get_by_label("Show only rows with an issue").click();
    harness.run_steps(3);

    harness.get_by_label(&format!("{set_name} ID"));
    assert!(harness.query_by_label_contains("Every map so far baked without a problem.").is_none(), "off again: every row is back");
}

#[test]
fn the_high_poly_tab_counts_and_keeps_its_own_issues() {
    let mut harness = harness();
    let set_name = log_a_bake(&mut harness, BakeMapState::Baked);
    let row = |file: &str, state| BakeLogHigh { texture_set: 0, set_name: set_name.clone(), file: file.into(), state };
    harness.state_mut().session.bake_log.highs = vec![row("ball_high.obj", BakeHighState::Loaded), row("bolt_high.obj", BakeHighState::Canceled)];
    harness.get_by_label("High Poly Parameters").click();
    harness.run_steps(3);

    harness.get_by_label("Show only rows with an issue").click();
    harness.run_steps(3);

    assert!(harness.query_by_label("ball_high.obj").is_none(), "a loaded file is filtered out");
    assert_eq!(described(&harness, "bolt_high.obj").split(':').next(), Some("Canceled"), "the file kept its state on its own row");
}

#[test]
fn the_matching_tab_lists_the_pairs_and_its_filter_keeps_the_parts_with_no_partner() {
    let mut harness = harness();
    log_a_bake(&mut harness, BakeMapState::Baked);
    let pair = |low: Option<&str>, high: Option<&str>| NamePair { low: low.map(Into::into), high: high.map(Into::into) };
    harness.state_mut().session.bake_log.matching = Some(BakeLogMatching {
        low_suffix: "_low".into(),
        high_suffix: "_high".into(),
        pairs: vec![pair(Some("Barrel_low"), Some("Barrel_high")), pair(Some("Strap_low"), None)],
    });
    harness.get_by_label("Matching by Name").click();
    harness.run_steps(3);
    // Each part is a cell of the pair's row
    let low = harness.get_by_role_and_label(egui::Role::Cell, "Barrel_low").rect();
    let high = harness.get_by_role_and_label(egui::Role::Cell, "Barrel_high").rect();
    assert!((low.center().y - high.center().y).abs() < low.height(), "a pair's parts share one row");

    harness.get_by_label("Show only rows with an issue").click();
    harness.run_steps(3);

    assert!(harness.query_by_label("Barrel_low").is_none(), "a pair is filtered out");
    let strap = harness.get_by_role_and_label(egui::Role::Cell, "Strap_low").rect();
    let missing = harness.get_by_role_and_label(egui::Role::Cell, "No match").rect();
    assert!((strap.center().y - missing.center().y).abs() < strap.height(), "the missing partner is told on the part's own row");
}

#[test]
fn the_matching_tab_says_when_no_set_matched_by_name() {
    let mut harness = harness();

    harness.get_by_label("Matching by Name").click();
    harness.run_steps(3);

    assert!(harness.query_by_label("Set Match to By Mesh Name to pair parts by name.").is_none(), "nothing baked yet: nothing to say");

    log_a_bake(&mut harness, BakeMapState::Baked);

    harness.get_by_label("Set Match to By Mesh Name to pair parts by name.");
}

#[test]
fn a_matching_name_cut_short_shows_in_full_on_hover() {
    // Frames past the tooltip delay
    const TOOLTIP_FRAMES: usize = 60;

    let mut harness = harness();
    log_a_bake(&mut harness, BakeMapState::Baked);

    // Wide letters overflow the first column with both the fallback and release fonts
    let long_name = format!("Left_shoulder_{}_low", "W".repeat(64));
    let pair = NamePair { low: Some(long_name.clone()), high: Some("Strap_high".into()) };
    harness.state_mut().session.bake_log.matching = Some(BakeLogMatching { low_suffix: "_low".into(), high_suffix: "_high".into(), pairs: vec![pair] });
    harness.get_by_label("Matching by Name").click();
    harness.run_steps(3);

    // The row and its first cell carry the name before any tooltip does
    let named_before = harness.query_all_by_label(&long_name).count();
    let partner_before = harness.query_all_by_label_contains("Strap_high").count();

    harness.get_by_role_and_label(Role::Cell, &long_name).hover();
    harness.run_steps(TOOLTIP_FRAMES);

    assert_eq!(harness.query_all_by_label(&long_name).count(), named_before + 1, "the tooltip carries the cut-short name in full");
    assert_eq!(harness.query_all_by_label_contains("Strap_high").count(), partner_before, "the partner keeps its own cell");
    harness.get_by_role_and_label(Role::Cell, "Strap_high");
}

#[test]
fn the_failed_maps_line_opens_the_baking_log_and_a_clean_bake_clears_it() {
    let mut harness = harness();
    bake_with_set_1_failing(&mut harness, &[BakedMap::Id]);
    let set = harness.state().session.doc.project.texture_sets[1].name.clone();
    assert!(harness.query_by_label_contains(&format!("1 map of {set} failed.")).is_some(), "the line names the failed set");

    harness.state_mut().ui.dock.close(Panel::BakingLog);
    harness.run_steps(3);
    harness.get_by_label("Open the Baking Log").click();
    harness.run_steps(3);
    assert!(harness.state().ui.dock.is_visible(Panel::BakingLog));

    harness.state_mut().start_bake(vec![0]);
    run_to_the_end(&mut harness);
    assert!(harness.query_by_label_contains(&format!("of {set} failed.")).is_none(), "a clean bake clears the line");
}

#[test]
fn the_baking_log_link_can_be_clicked_below_a_long_name_in_a_narrow_3d_pane() {
    use texturecraft_ui_egui::state::ViewLayout;

    let mut harness = harness();
    let app = harness.state_mut();
    app.ui.layout = ViewLayout::Split;
    app.ui.split_ratio = 0.3;
    let name = "Material detail ".repeat(7);
    texturecraft_engine::execute(&mut app.session, "textureSet.rename", &serde_json::json!({"ts": 1, "name": name.trim_end()})).unwrap();
    bake_with_set_1_failing(&mut harness, &[BakedMap::Id]);
    harness.state_mut().ui.dock.close(Panel::BakingLog);
    harness.run_steps(4);

    let link = harness.get_by_role_and_label(Role::Link, "Open the Baking Log");
    assert!(harness.state().viewport_rect.contains_rect(link.rect()), "the link fits in the 3D pane");
    link.click();
    harness.run_steps(3);

    assert!(harness.state().ui.dock.is_visible(Panel::BakingLog));
}

#[test]
fn the_failed_maps_line_counts_nonadjacent_sets_once() {
    use serde_json::json;
    use texturecraft_ui_egui::control::handle;

    let mut harness = harness();
    harness.state_mut().ui.dock.close(Panel::BakingLog);
    for set in &mut harness.state_mut().session.doc.project.texture_sets {
        set.uv_tiles = vec![1001];
        set.bake_excluded_tiles.insert(1001);
        set.bake.maps.select([BakedMap::Id]);
    }

    let context = harness.ctx.clone();
    let result = handle(harness.state_mut(), &context, "ui.bake.start", &json!({"ts": [0, 1, 0]}));
    assert!(result.get("error").is_none(), "{result}");
    run_to_the_end(&mut harness);

    harness.get_by_label_contains("3 maps of 2 texture sets failed.");

    harness.get_by_role_and_label(Role::Link, "Open the Baking Log").click();
    harness.run_steps(3);
    let name = harness.state().session.doc.project.texture_sets[0].name.clone();
    let action = format!("Open the {name} ID settings");
    // The port's arrow shows (and is exposed) on its hovered row, so each of set 0's two failed rows is hovered in turn
    let rows: Vec<egui::Rect> = harness.query_all_by_role_and_label(Role::ListItem, &format!("{name} ID")).map(|row| row.rect()).collect();
    assert_eq!(rows.len(), 2, "set 0's ID is listed once per request");
    for row in rows {
        harness.hover_at(row.center());
        harness.run_steps(2);
        let arrows = harness.query_all_by_label(&action).filter(|arrow| row.contains(arrow.rect().center())).count();
        assert_eq!(arrows, 1, "both failed rows expose their settings button");
    }
}
