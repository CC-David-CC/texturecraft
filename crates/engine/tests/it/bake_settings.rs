use serde_json::json;
use texturecraft_engine::core::{BakeResolution, BakeSettings};
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, execute};

fn session() -> Session {
    let mut session = Session::new_project("Bake settings", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
    let second = &mut session.doc.project.texture_sets[1].bake;
    second.common.is_enabled = false;
    second.common.resolution = BakeResolution::R128;
    second.common.resolution_height = Some(BakeResolution::R256);
    second.maps.ao.is_enabled = false;
    second.maps.ao.parameters.rays.min_distance = 0.25;
    second.maps.ao.parameters.rays.rays = 16;
    second.maps.height.parameters.scaling_divisor = 2.0;
    session
}

#[test]
fn nested_settings_patch_preserves_other_fields_and_is_one_undo_step() {
    let mut session = session();
    let before = session.doc.project.clone();
    let history_steps = session.history_labels().len();
    let patch = json!({"maps": {"ao": {"parameters": {"rays": {"rays": 128}}}}});

    let result = execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": patch})).unwrap();

    let mut expected = before.clone();
    for texture_set in &mut expected.texture_sets {
        texture_set.bake.maps.ao.parameters.rays.rays = 128;
    }
    assert_eq!(session.doc.project, expected);
    assert_eq!(result.as_array().unwrap().len(), 2);
    assert_eq!(result[1]["model"], json!(expected.texture_sets[1].bake));
    assert_eq!(session.history_labels().len(), history_steps + 1);
    let reopened = Session::from_project_bytes(&session.to_project_bytes().unwrap()).unwrap();
    assert_eq!(reopened.doc.project.texture_sets, expected.texture_sets);

    session.undo().unwrap();
    assert_eq!(session.doc.project, before);
    session.redo().unwrap();
    assert_eq!(session.doc.project, expected);
}

#[test]
fn settings_patch_validates_every_target_before_changing_any() {
    let mut session = session();
    let before = session.doc.project.clone();
    let history = session.history_labels();

    // This maximum is valid for the active set but below the second set's minimum
    let patch = json!({"maps": {"ao": {"parameters": {"rays": {"max_distance": 0.1}}}}});
    let error = execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": patch})).unwrap_err();
    assert!(error.to_string().contains("minimum occluder distance"), "{error}");
    assert_eq!(session.doc.project, before);
    assert_eq!(session.history_labels(), history);
}

#[test]
fn flat_map_maximum_cannot_invert_a_later_sets_ray_interval() {
    let mut session = session();
    let before = session.doc.project.clone();
    let history = session.history_labels();
    let params = json!({"ts": "all", "maxDistance": 0.5, "ao": {"maxDistance": 0.1}});

    let error = execute(&mut session, "bake.settings", &params).unwrap_err();

    assert!(error.to_string().contains("minimum occluder distance"), "{error}");
    assert_eq!(session.doc.project, before);
    assert_eq!(session.history_labels(), history);
}

#[test]
fn a_bake_rejects_an_inverted_interval_even_on_an_unchecked_map() {
    let mut session = session();
    let before = session.doc.project.clone();
    let params = json!({"ts": "all", "resolution": 16, "cpu": true, "maps": ["opacity"], "maxDistance": 0.1});

    let error = execute(&mut session, "bake.run", &params).unwrap_err();

    assert!(error.to_string().contains("minimum occluder distance"), "{error}");
    assert_eq!(session.doc.project, before);
    assert!(session.bake_log.maps.is_empty());
}

#[test]
fn a_cage_edit_ignores_legacy_ray_intervals_outside_common_sync() {
    let mut session = session();
    execute(&mut session, "bake.sync", &json!({"group": "common", "ts": [0]})).unwrap();

    // Earlier versions could save a flat maximum below the retained minimum
    let other = &mut session.doc.project.texture_sets[1].bake;
    other.maps.ao.parameters.rays.max_distance = 0.1;
    let unchanged = other.clone();
    let previous = cage(&session).max_frontal;

    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"max_frontal": 0.03}}})).unwrap();

    assert!(cage(&session).max_frontal > previous);
    assert_eq!(session.doc.project.texture_sets[1].bake, unchanged);
}

#[test]
fn settings_patch_rejects_unknown_fields_and_invalid_shapes() {
    let mut session = session();
    let before = session.doc.project.clone();
    let history = session.history_labels();

    for patch in [
        json!(null),
        json!([]),
        json!({"unknown": 1}),
        json!({"common": null}),
        json!({"common": {"resolution": "invalid"}}),
        json!({"common": {"antialiasing": true}}),
        json!({"maps": {"ao": {"parameters": {"rays": {"rays": 257}}}}}),
        json!({"maps": {"ao": {"parameters": {"rays": {"rayz": 128}}}}}),
    ] {
        assert!(execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": patch})).is_err(), "{patch}");
        assert_eq!(session.doc.project, before);
        assert_eq!(session.history_labels(), history);
    }
}

#[test]
fn settings_patch_can_clear_optional_height_and_keeps_target_selection() {
    let mut session = session();
    let first = session.doc.project.texture_sets[0].bake.clone();
    let mut second = session.doc.project.texture_sets[1].bake.clone();
    let patch = json!({"common": {"resolution_height": null}});

    execute(&mut session, "bake.settings", &json!({"ts": [1], "patch": patch})).unwrap();

    second.common.resolution_height = None;
    assert_eq!(session.doc.project.texture_sets[0].bake, first);
    assert_eq!(session.doc.project.texture_sets[1].bake, second);

    let history_steps = session.history_labels().len();
    execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": {}})).unwrap();
    execute(&mut session, "bake.settings", &json!({"ts": 1, "patch": patch})).unwrap();
    assert_eq!(session.history_labels().len(), history_steps);
}

#[test]
fn settings_patch_can_reset_one_section_without_replacing_other_settings() {
    let mut session = session();
    let mut expected = session.doc.project.clone();
    let defaults = BakeSettings::default().maps.ao.parameters;
    for texture_set in &mut expected.texture_sets {
        texture_set.bake.maps.ao.parameters = defaults;
    }

    execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": {"maps": {"ao": {"parameters": defaults}}}})).unwrap();

    assert_eq!(session.doc.project, expected);
}

/// A session on a material ball scaled so its longest side is `longest_side` scene units, cage in scene units
fn session_with_longest_side(longest_side: f32) -> Session {
    let mut mesh = primitives::material_ball().unwrap();
    let (bounds_min, bounds_max) = mesh.bounds();
    let scale = longest_side / (bounds_max - bounds_min).max_element();
    for position in &mut mesh.positions {
        *position *= scale;
    }

    let mut session = Session::new_project("Large mesh", mesh, "builtin:material_ball", None, 128).unwrap();
    execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": {"cage": {"relative_to_bounding_box": false}}})).unwrap();
    session
}

fn cage(session: &Session) -> texturecraft_engine::core::CageSettings {
    session.doc.project.texture_sets[0].bake.cage
}

#[test]
fn mesh_sized_cage_distance_is_kept_in_scene_units() {
    let mut session = session_with_longest_side(180.0);

    execute(&mut session, "bake.settings", &json!({"ts": 0, "maxFrontal": 5.0})).unwrap();
    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"max_rear": 5.0}}})).unwrap();

    assert_eq!((cage(&session).max_frontal, cage(&session).max_rear), (5.0, 5.0));
    let too_far = execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"max_rear": 50.0}}}));
    assert!(too_far.is_err(), "the limit still grows only with the mesh");
}

#[test]
fn mesh_sized_occluder_and_sampling_limits_in_scene_units() {
    let mut session = session_with_longest_side(180.0);
    let patch = json!({"maps": {
        "ao": {"parameters": {"rays": {"relative_to_bounding_box": false, "max_distance": 50.0}}},
        "curvature": {"parameters": {"mesh": {"relative_to_bounding_box": false, "sampling_radius": 5.0}}},
    }});

    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": patch})).unwrap();

    let maps = &session.doc.project.texture_sets[0].bake.maps;
    assert_eq!((maps.ao.parameters.rays.max_distance, maps.curvature.parameters.mesh.sampling_radius), (50.0, 5.0));
}

#[test]
fn ray_unit_switch_validates_the_effective_flat_maximum_for_each_map() {
    let mut session = session_with_longest_side(180.0);
    let scene_rays = json!({"relative_to_bounding_box": false, "min_distance": 0.25, "max_distance": 50.0});
    let mut patch = json!({"maps": {}});
    for map in ["ao", "thickness", "bent_normal"] {
        patch["maps"][map] = json!({"parameters": {"rays": scene_rays}});
    }
    execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": patch})).unwrap();
    for map in ["ao", "thickness", "bent_normal"] {
        patch["maps"][map]["parameters"]["rays"] = json!({"relative_to_bounding_box": true});
    }

    execute(
        &mut session,
        "bake.settings",
        &json!({"ts": 0, "patch": patch, "maxDistance": 0.75, "ao": {"maxDistance": 0.5}, "bentNormal": {"maxDistance": 1.5}}),
    )
    .unwrap();

    for set in &session.doc.project.texture_sets {
        let maps = &set.bake.maps;
        for (rays, expected) in [(maps.ao.parameters.rays, 0.5), (maps.thickness.parameters.rays, 0.75), (maps.bent_normal.parameters.rays, 1.5)] {
            assert!(rays.relative_to_bounding_box);
            assert_eq!(rays.max_distance, expected);
        }
    }
}

#[test]
fn ray_unit_switch_rejects_missing_or_incompatible_flat_maximums_atomically() {
    let mut session = session_with_longest_side(180.0);
    let scene = json!({"maps": {"ao": {"parameters": {"rays": {"relative_to_bounding_box": false, "min_distance": 0.25, "max_distance": 50.0}}}}});
    execute(&mut session, "bake.settings", &json!({"ts": "all", "patch": scene})).unwrap();
    let patch = json!({"maps": {"ao": {"parameters": {"rays": {"relative_to_bounding_box": true}}}}});
    let before = session.doc.project.clone();
    let history = session.history_labels();

    for (maximum, expected) in [(json!(null), "maximum occluder distance"), (json!(1e100), "maximum occluder distance"), (json!(0.125), "must not exceed")] {
        let error = execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": patch, "ao": {"maxDistance": maximum}})).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(session.doc.project, before);
        assert_eq!(session.history_labels(), history);
    }
}

#[test]
fn a_reimported_larger_mesh_raises_the_distance_limits() {
    let mut session = session_with_longest_side(1.0);
    let too_far = json!({"ts": 0, "patch": {"cage": {"max_rear": 5.0}}});
    assert!(execute(&mut session, "bake.settings", &too_far).is_err());
    let larger = session_with_longest_side(180.0);
    let bytes = texturecraft_engine::formats::mesh_export::obj_bytes(&larger.mesh, "larger").unwrap();

    session.reimport_mesh(Some(texturecraft_engine::formats::MeshFile { name: "larger.obj".into(), bytes, warnings: Vec::new() }), false).unwrap();

    execute(&mut session, "bake.settings", &too_far).unwrap();
    assert!(session.bake_distance_limits().cage(false) > 5.0, "the limits are the new mesh's");
}

#[test]
fn small_mesh_keeps_the_scene_unit_limits() {
    let mut session = session_with_longest_side(1.0);

    execute(&mut session, "bake.settings", &json!({"ts": 0, "maxFrontal": 5.0})).unwrap();

    let beyond_model_limit = 0.06;
    let short_form_distance = cage(&session).max_frontal;
    assert!(short_form_distance > beyond_model_limit && short_form_distance <= 1.0);
    let too_far = execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"max_frontal": beyond_model_limit}}}));
    assert!(too_far.is_err());
}

#[test]
fn ignored_flat_cage_values_leave_both_distances_to_be_converted() {
    let mut session = session_with_longest_side(128.0);
    let exact_cage = |session: &mut Session, cage| {
        execute(session, "bake.settings", &json!({"ts": 0, "exactTargets": true, "patch": {"cage": cage}})).unwrap();
    };
    exact_cage(&mut session, json!({"relative_to_bounding_box": true, "max_frontal": 0.015625, "max_rear": 0.03125}));
    let before = cage(&session);
    let limits = session.bake_distance_limits();

    execute(
        &mut session,
        "bake.settings",
        &json!({"ts": 0, "exactTargets": true, "patch": {"cage": {"relative_to_bounding_box": false}}, "maxFrontal": null, "maxRear": 1e100}),
    )
    .unwrap();

    let after = cage(&session);
    assert!(!after.relative_to_bounding_box);
    assert_eq!((after.max_frontal, after.max_rear), (limits.convert(before.max_frontal, false), limits.convert(before.max_rear, false)));
}

#[test]
fn synced_cage_unit_changes_share_explicit_distances_even_when_the_target_number_matches() {
    let mut session = session_with_longest_side(128.0);
    for (ts, distance) in [(0, 0.015625), (1, 0.03125)] {
        execute(
            &mut session,
            "bake.settings",
            &json!({"ts": ts, "exactTargets": true, "patch": {"cage": {
                "max_frontal": distance, "max_rear": distance
            }}}),
        )
        .unwrap();
    }
    let original = cage(&session);

    execute(
        &mut session,
        "bake.settings",
        &json!({"ts": 0, "maxRear": original.max_rear, "patch": {"cage": {
            "relative_to_bounding_box": true, "max_frontal": original.max_frontal
        }}}),
    )
    .unwrap();

    let partner = session.doc.project.texture_sets[1].bake.cage;
    assert!(partner.relative_to_bounding_box);
    assert_eq!((partner.max_frontal, partner.max_rear), (original.max_frontal, original.max_rear));
}

#[test]
fn a_flat_cage_override_is_validated_in_the_destination_unit() {
    let mut session = session_with_longest_side(128.0);
    execute(&mut session, "bake.settings", &json!({"ts": 0, "maxFrontal": 2.0})).unwrap();

    execute(&mut session, "bake.settings", &json!({"ts": 0, "maxFrontal": 0.5, "patch": {"cage": {"relative_to_bounding_box": true}}})).unwrap();

    let current = cage(&session);
    assert!(current.relative_to_bounding_box);
    assert!(current.max_frontal > session.bake_distance_limits().cage(true), "the flat form keeps its legacy range");
    assert!(current.max_frontal < 2.0, "the flat value replaces the old distance");
    assert_eq!(session.doc.project.texture_sets[1].bake.cage.max_frontal, current.max_frontal);
}

#[test]
fn flat_cage_distances_take_precedence_over_nested_distances() {
    let outcomes = [("max_frontal", "maxFrontal"), ("max_rear", "maxRear")].map(|(nested, flat)| {
        let mut session = session_with_longest_side(1.0);
        let relative = json!({"patch": {"cage": {"relative_to_bounding_box": true}}});
        execute(&mut session, "bake.settings", &relative).unwrap();
        execute(&mut session, "bake.settings", &json!({(flat): 0.5})).unwrap();
        let patch = json!({"cage": {"relative_to_bounding_box": false, (nested): 0.5}});
        let before = session.doc.project.clone();

        for ignored in [json!(null), json!(1e100)] {
            let result = execute(&mut session, "bake.settings", &json!({"patch": patch, (flat): ignored}));
            assert!(result.is_err());
            assert_eq!(session.doc.project, before);
        }

        let result = execute(&mut session, "bake.settings", &json!({"patch": patch, (flat): 0.02}));
        result.map(|_| {
            for set in &session.doc.project.texture_sets {
                assert!(!set.bake.cage.relative_to_bounding_box);
                assert_eq!(json!(set.bake.cage)[nested], json!(0.02_f32));
            }
        })
    });

    assert!(outcomes.iter().all(Result::is_ok), "valid flat frontal and rear overrides must both apply: {outcomes:?}");
}

#[test]
fn synced_distance_edits_validate_each_partners_destination_units() {
    let cases = [
        ("bake.settings", "/cage", "max_frontal", "frontal distance", 5.0, 0.02),
        ("bake.settings", "/cage", "max_rear", "rear distance", 5.0, 0.02),
        ("bake.settings", "/maps/ao/parameters/rays", "max_distance", "maximum occluder distance", 50.0, 0.5),
        ("bake.settings", "/maps/thickness/parameters/rays", "max_distance", "maximum occluder distance", 50.0, 0.5),
        ("bake.settings", "/maps/bent_normal/parameters/rays", "max_distance", "maximum occluder distance", 50.0, 0.5),
        ("bake.run", "/maps/curvature/parameters/mesh", "sampling_radius", "sampling radius", 50.0, 5.0),
    ];
    let outcomes = cases.map(|(command, path, field, expected_error, too_far, fits_both)| {
        let mut session = session_with_longest_side(180.0);
        let patch_for = |session: &Session, ts: usize| {
            let model = json!(session.doc.project.texture_sets[ts].bake);
            model.pointer(path).unwrap().clone()
        };
        let patch = |relative, distance| {
            let mut patch = json!({});
            let mut section = &mut patch;
            for key in path.split('/').skip(1) {
                section = &mut section[key];
            }
            *section = json!({(field): distance});
            if let Some(relative) = relative {
                section["relative_to_bounding_box"] = json!(relative);
            }
            patch
        };
        for (ts, relative) in [(0, false), (1, true)] {
            let params = json!({"ts": ts, "exactTargets": true, "patch": patch(Some(relative), fits_both / 2.0)});
            execute(&mut session, "bake.settings", &params).unwrap();
        }
        let before = session.doc.project.clone();
        let history = session.history_labels();

        let params = |distance| json!({"ts": 0, "resolution": 16, "maps": ["opacity"], "cpu": true, "patch": patch(None, distance)});
        let result = execute(&mut session, command, &params(too_far));
        let Err(error) = result else { return Some(format!("{path}/{field}: {command} accepted {too_far}")) };

        assert!(error.to_string().contains(expected_error), "{error}");
        assert_eq!(session.doc.project, before);
        assert_eq!(session.history_labels(), history);
        assert!(session.bake_log.maps.is_empty());

        execute(&mut session, command, &params(fits_both)).unwrap();
        for (ts, relative) in [(0, false), (1, true)] {
            let section = patch_for(&session, ts);
            assert_eq!(section[field], json!(fits_both as f32));
            assert_eq!(section["relative_to_bounding_box"], json!(relative));
        }
        None
    });

    assert!(outcomes.iter().all(Option::is_none), "out-of-range sync writes: {outcomes:?}");
}

#[test]
fn synced_short_form_distances_keep_the_wider_destination_limits() {
    let mut session = session_with_longest_side(180.0);
    for (ts, relative) in [(0, false), (1, true)] {
        let params = json!({"ts": ts, "exactTargets": true, "patch": {
            "cage": {"relative_to_bounding_box": relative},
            "maps": {"ao": {"parameters": {"rays": {"relative_to_bounding_box": relative}}}},
        }});
        execute(&mut session, "bake.settings", &params).unwrap();
    }
    let before = session.doc.project.clone();

    for (params, field) in
        [(json!({"ts": 0, "maxFrontal": 2.0}), "frontal distance"), (json!({"ts": 0, "ao": {"maxDistance": 50.0}}), "maximum occluder distance")]
    {
        let error = execute(&mut session, "bake.settings", &params).unwrap_err();
        assert!(error.to_string().contains(field), "{error}");
        assert_eq!(session.doc.project, before);
    }

    let short = json!({"ts": 0, "maxFrontal": 0.5, "ao": {"maxDistance": 5.0, "rays": 300}, "dilation": 192});
    execute(&mut session, "bake.settings", &short).unwrap();

    let partner = &session.doc.project.texture_sets[1].bake;
    assert_eq!(partner.cage.max_frontal, 0.5);
    assert_eq!(partner.maps.ao.parameters.rays.max_distance, 5.0);
    assert_eq!(partner.maps.ao.parameters.rays.rays, 300);
    assert_eq!(partner.common.dilation, 192);
}

#[test]
fn a_curvature_unit_switch_clamps_only_radii_outside_the_destination_range() {
    let mut session = session_with_longest_side(180.0);
    for (ts, radius) in [(0, 50.0), (1, 2.0)] {
        execute(
            &mut session,
            "bake.settings",
            &json!({"ts": ts, "exactTargets": true, "patch": {"maps": {"curvature": {"parameters": {"mesh": {
                "relative_to_bounding_box": false, "sampling_radius": radius
            }}}}}}),
        )
        .unwrap();
    }
    let relative = json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": true}}}}});
    let expected = session.bake_distance_limits().sampling_radius(true);
    let radius = |session: &Session, ts: usize| session.doc.project.texture_sets[ts].bake.maps.curvature.parameters.mesh.sampling_radius;
    let partner_before = radius(&session, 1);

    execute(&mut session, "bake.settings", &json!({"ts": "all", "exactTargets": true, "patch": relative})).unwrap();

    assert_eq!(radius(&session, 0), expected);
    assert_eq!(radius(&session, 1), partner_before);
    let scene = json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": false}}}}});
    execute(&mut session, "bake.settings", &json!({"ts": "all", "exactTargets": true, "patch": scene})).unwrap();
    assert_eq!(radius(&session, 0), expected, "the radius already fits in scene units");
    assert_eq!(radius(&session, 1), partner_before);
}

#[test]
fn a_synced_curvature_unit_switch_clamps_the_partners_own_radius() {
    let mut session = session_with_longest_side(180.0);
    for (ts, radius) in [(0, 2.0), (1, 50.0)] {
        execute(
            &mut session,
            "bake.settings",
            &json!({"ts": ts, "exactTargets": true, "patch": {"maps": {"curvature": {"parameters": {"mesh": {
                "relative_to_bounding_box": false, "sampling_radius": radius
            }}}}}}),
        )
        .unwrap();
    }
    let relative = json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": true}}}}});
    let expected = session.bake_distance_limits().sampling_radius(true);

    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": relative})).unwrap();

    let target = session.doc.project.texture_sets[0].bake.maps.curvature.parameters.mesh;
    let partner = session.doc.project.texture_sets[1].bake.maps.curvature.parameters.mesh;
    assert!(target.relative_to_bounding_box && partner.relative_to_bounding_box);
    assert_eq!(target.sampling_radius, 2.0);
    assert_eq!(partner.sampling_radius, expected);
}

#[test]
fn a_bake_propagates_an_explicit_radius_that_matches_the_targets_previous_number() {
    let mut session = session_with_longest_side(180.0);
    for (ts, radius) in [(0, 2.0), (1, 50.0)] {
        let patch = json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": false, "sampling_radius": radius}}}}});
        execute(&mut session, "bake.settings", &json!({"ts": ts, "exactTargets": true, "patch": patch})).unwrap();
    }
    let patch = json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": true, "sampling_radius": 2.0}}}}});

    let result = execute(&mut session, "bake.run", &json!({"ts": 0, "resolution": 16, "maps": ["opacity"], "cpu": true, "patch": patch})).unwrap();

    assert_eq!(result["baked"], json!([0]));
    for set in &session.doc.project.texture_sets {
        let mesh = set.bake.maps.curvature.parameters.mesh;
        assert!(mesh.relative_to_bounding_box);
        assert_eq!(mesh.sampling_radius, 2.0);
    }
}

#[test]
fn a_synced_partner_converts_its_own_cage_distances_when_the_unit_switches() {
    let mut session = session_with_longest_side(180.0);
    for (set, rear) in [(0, 0.0), (1, 0.01)] {
        let cage = &mut session.doc.project.texture_sets[set].bake.cage;
        (cage.relative_to_bounding_box, cage.max_frontal, cage.max_rear) = (true, 0.02, rear);
    }

    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"relative_to_bounding_box": false}}})).unwrap();

    let partner = session.doc.project.texture_sets[1].bake.cage;
    assert!(!partner.relative_to_bounding_box, "the partner shares the switch");
    assert!((partner.max_rear - 0.01 * 180.0).abs() < 1e-3, "the partner's rear cage stays where it was: {}", partner.max_rear);
}

#[test]
fn a_synced_partner_already_in_the_destination_unit_keeps_omitted_cage_distances() {
    let mut session = session_with_longest_side(128.0);
    let source = json!({"relative_to_bounding_box": true, "max_frontal": 0.015625, "max_rear": 0.03125});
    let partner = json!({"max_frontal": 3.0, "max_rear": 1.0});
    for (ts, cage) in [(0, source), (1, partner)] {
        execute(&mut session, "bake.settings", &json!({"ts": ts, "exactTargets": true, "patch": {"cage": cage}})).unwrap();
    }
    let before = session.doc.project.texture_sets[1].bake.cage;

    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"relative_to_bounding_box": false}}})).unwrap();

    assert!(!cage(&session).relative_to_bounding_box);
    assert_eq!((cage(&session).max_frontal, cage(&session).max_rear), (2.0, 4.0));
    assert_eq!(session.doc.project.texture_sets[1].bake.cage, before);
}

#[test]
fn synced_sets_accept_distances_supplied_by_a_legacy_preset_when_units_change() {
    let mut session = session_with_longest_side(128.0);
    for (ts, distance) in [(0, 0.5), (1, 2.0)] {
        execute(&mut session, "bake.settings", &json!({"ts": ts, "exactTargets": true, "maxFrontal": distance})).unwrap();
    }
    let target = &session.doc.project.texture_sets[0].bake;
    let mut preset = target.clone();
    preset.cage.relative_to_bounding_box = true;
    preset.cage.max_rear = 0.5;
    assert!(preset.cage.max_frontal > session.bake_distance_limits().cage(true));

    execute(&mut session, "bake.settings", &json!({"ts": 0, "model": preset, "preserveEnabled": true, "preset": true})).unwrap();

    for set in &session.doc.project.texture_sets {
        assert_eq!(set.bake.cage, preset.cage);
    }
}

#[test]
fn switching_relative_to_bounding_box_converts_the_cage_distances() {
    let mut session = session_with_longest_side(180.0);
    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"relative_to_bounding_box": true, "max_frontal": 0.02, "max_rear": 0.01}}}))
        .unwrap();
    let history_steps = session.history_labels().len();

    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"relative_to_bounding_box": false}}})).unwrap();

    let scene_units = cage(&session);
    assert!((scene_units.max_frontal - 0.02 * 180.0).abs() < 1e-3, "the cage stays where it was: {}", scene_units.max_frontal);
    assert!(scene_units.max_frontal > scene_units.max_rear);
    assert_eq!(session.history_labels().len(), history_steps + 1, "the switch and its conversion are one undo step");
    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"relative_to_bounding_box": true}}})).unwrap();
    assert!((cage(&session).max_frontal - 0.02).abs() < 1e-6);
}

#[test]
fn the_largest_relative_cage_survives_a_round_trip_through_scene_units() {
    // This side length rounds the converted endpoint up when divided back
    let mut session = Session::new_project("Cage", primitives::plane(13.0, 1), "builtin:plane", None, 128).unwrap();
    let limit = session.bake_distance_limits().cage(true);
    let start = json!({"patch": {"cage": {"relative_to_bounding_box": true, "max_frontal": limit, "max_rear": limit}}});
    execute(&mut session, "bake.settings", &start).unwrap();
    let before = cage(&session);

    for relative in [false, true] {
        execute(&mut session, "bake.settings", &json!({"patch": {"cage": {"relative_to_bounding_box": relative}}})).unwrap();
    }

    assert_eq!(cage(&session), before);
}

#[test]
fn a_cage_unit_switch_cannot_silently_shorten_the_cage() {
    let mut session = session_with_longest_side(0.5);
    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"max_frontal": 0.04}}})).unwrap();
    let before = cage(&session);
    let history = session.history_labels();

    let incompatible = execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"relative_to_bounding_box": true}}}));

    assert!(incompatible.unwrap_err().to_string().contains("frontal distance"), "the request identifies the distance that cannot fit");
    assert_eq!(cage(&session), before);
    assert_eq!(session.history_labels(), history);
}

#[test]
fn a_kept_cage_distance_is_checked_again_when_its_unit_changes() {
    let mut session = session_with_longest_side(180.0);
    execute(&mut session, "bake.settings", &json!({"ts": 0, "maxFrontal": 5.0})).unwrap();

    let five_mesh_sizes = execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": {"cage": {"relative_to_bounding_box": true, "max_frontal": 5.0}}}));

    assert!(five_mesh_sizes.is_err(), "the same number now means five times the mesh");
}

#[test]
fn a_kept_sampling_radius_stays_valid_when_other_curvature_settings_change_after_the_mesh_shrinks() {
    let mut session = session_with_longest_side(180.0);
    let radius = json!({"maps": {"curvature": {"parameters": {"mesh": {"relative_to_bounding_box": false, "sampling_radius": 500.0}}}}});
    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": radius})).unwrap();
    let smaller = session_with_longest_side(1.8);
    let bytes = texturecraft_engine::formats::mesh_export::obj_bytes(&smaller.mesh, "smaller").unwrap();
    session.reimport_mesh(Some(texturecraft_engine::formats::MeshFile { name: "smaller.obj".into(), bytes, warnings: Vec::new() }), false).unwrap();
    assert!(session.bake_distance_limits().sampling_radius(false) < 500.0, "the kept radius is now past the limit");

    let rays = json!({"maps": {"curvature": {"parameters": {"mesh": {"rays": 8}}}}});
    execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": rays})).unwrap();

    assert_eq!(session.doc.project.texture_sets[0].bake.maps.curvature.parameters.mesh.sampling_radius, 500.0);
}

#[test]
fn invert_enabled_flips_each_set_in_one_undo_step() {
    let mut session = session();
    let enabled = |session: &Session| session.doc.project.texture_sets.iter().map(|set| set.bake.common.is_enabled).collect::<Vec<_>>();
    let before = enabled(&session);
    let history_steps = session.history_labels().len();

    execute(&mut session, "bake.settings", &json!({"ts": "all", "invertEnabled": true})).unwrap();

    let after = enabled(&session);
    assert!(before.iter().zip(&after).all(|(was, now)| was != now), "{before:?} -> {after:?}");
    assert_eq!(session.history_labels().len(), history_steps + 1);
    assert!(execute(&mut session, "bake.settings", &json!({"ts": "all", "invertEnabled": "yes"})).is_err());
}
