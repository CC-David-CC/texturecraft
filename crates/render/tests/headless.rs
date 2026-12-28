use texturecraft_compose::{DisplayKind, ImageRes};
use texturecraft_core::{DisplaySettings, HeightToNormalMethod};
use texturecraft_geom::glam::{Quat, Vec3};
use texturecraft_geom::{OrbitCamera, primitives};
use texturecraft_render::headless::Headless;
use texturecraft_render::renderer::{TAA_SAMPLES, ViewportHeight};
use texturecraft_render::{BakeOverlay, BakeVisualization, CageGeometry, Frame, NeutralMaterial, Shade, ViewKind};

/// The UI's key light (`viewport::shade`).
const LIGHT: [f32; 4] = [0.5, 0.8, 0.4, 2.5];

struct Img {
    w: u32,
    px: Vec<u8>,
}

/// Two renders of the same image: equal within one 8-bit level per channel (software
/// adapters such as llvmpipe round some shader paths differently from hardware).
#[track_caller]
fn assert_same(a: &Img, b: &Img, msg: &str) {
    assert_eq!(a.px.len(), b.px.len(), "{msg}: sizes differ");
    let worst = a.px.iter().zip(&b.px).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
    assert!(worst <= 1, "{msg}: pixels differ by up to {worst} levels");
}

impl Img {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.px[i], self.px[i + 1], self.px[i + 2]]
    }

    fn luma(&self, x: u32, y: u32) -> f32 {
        let [r, g, b] = self.at(x, y);
        0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32
    }

    /// Mean luma over a rectangle.
    fn mean(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
        let mut sum = 0.0;
        for y in y0..y1 {
            for x in x0..x1 {
                sum += self.luma(x, y);
            }
        }
        sum / ((x1 - x0) * (y1 - y0)) as f32
    }
}

/// The id `setup` uploads the material ball under
const MESH_ID: u64 = 1;

const TEST_TEXTURE_RESOLUTION: u32 = 256;

fn headless_renderer() -> Option<Headless> {
    test_renderer(Headless::for_tests)
}

fn test_renderer(create: impl FnOnce() -> Result<Headless, String>) -> Option<Headless> {
    let Ok(headless) = create() else {
        eprintln!("skipping: no GPU adapter");
        return None;
    };

    eprintln!("headless adapter: {:?}", headless.device.adapter_info());
    Some(headless)
}

/// A headless renderer with the material ball framed in a 480×360 view (None without a GPU).
fn setup() -> Option<(Headless, Frame)> {
    setup_with(Headless::for_tests)
}

fn setup_with(create: impl FnOnce() -> Result<Headless, String>) -> Option<(Headless, Frame)> {
    test_renderer(create).map(setup_scene)
}

fn setup_scene(mut h: Headless) -> (Headless, Frame) {
    let mesh = primitives::material_ball().unwrap();
    h.renderer.set_mesh(&h.device, &h.queue, &mesh, MESH_ID);
    let dimensions = (TEST_TEXTURE_RESOLUTION, TEST_TEXTURE_RESOLUTION);
    h.renderer.set_texture_sets(&h.device, &h.queue, &[(dimensions, 0), (dimensions, 1)], 2);

    let mut cam = OrbitCamera { yaw: 0.6, pitch: 0.25, ..OrbitCamera::default() };
    let (lo, hi) = mesh.bounds();
    cam.frame(lo, hi);
    let frame =
        Frame { view_id: 1, size: [480, 360], kind: ViewKind::Scene, camera: cam, shade: Shade::default(), visible: vec![true, true], overlay: Vec::new() };
    (h, frame)
}

fn render(h: &mut Headless, frame: &Frame, name: &str) -> Img {
    let (w, hgt, px) = h.render(frame).expect("readback");
    assert_eq!((w, hgt), (frame.size[0], frame.size[1]));
    if let Ok(dir) = std::env::var("TC_SNAPSHOT_DIR") {
        image::save_buffer(format!("{dir}/{name}.png"), &px, w, hgt, image::ColorType::Rgba8).expect("save snapshot");
    }
    Img { w, px }
}

fn render_with_heights(headless: &mut Headless, frame: &Frame, set_heights: &[ViewportHeight]) -> Img {
    headless.renderer.submit_view_with_heights(&headless.device, &headless.queue, frame, set_heights);
    let (w, height, px) = headless.renderer.read_view(&headless.device, &headless.queue, frame.view_id).expect("readback");

    assert_eq!([w, height], frame.size);
    Img { w, px }
}

#[test]
fn mixed_tile_sizes_keep_the_uv_surface_and_wire_at_the_same_position() {
    let Some((mut h, mut frame)) = setup() else { return };
    frame.kind = ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0; 2], rotation: 0.0 };
    frame.shade.wireframe = true;
    let mut baseline = None;
    for (id, scales) in [(2, [1.0, 1.0]), (3, [0.5, 1.0]), (4, [1.0, 0.5])] {
        let mut mesh = primitives::udim_plane().unwrap();
        mesh.map_material_uvs_with(0, |center, mut uv| {
            let tile = usize::from(center.x >= 1.0);
            uv.x = (tile as f32 + (uv.x - tile as f32) * scales[tile]) * 0.5;
            uv.y *= scales[tile];
            uv
        })
        .unwrap();
        let vertices: Vec<_> = primitives::udim_plane().unwrap().uvs.iter().zip(&mesh.uvs).map(|(uv, p)| [uv.x * 0.5, uv.y, p.x, p.y]).collect();
        h.renderer.set_mesh_with_uv_view(&h.device, &h.queue, &mesh, id, (id != 2).then_some(vertices.as_slice()));
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((512, 256), 0)], 1);
        let image = render(&mut h, &frame, "mixed_tiles");
        if let Some(expected) = &baseline {
            assert_same(expected, &image, "the wire and surface fill both squares");
        } else {
            assert_ne!(image.px, render(&mut h, &shaded(&frame, |s| s.wireframe = false), "mixed_tiles_flat").px);
            baseline = Some(image);
        }
    }
}

#[test]
fn a_resized_view_survives_a_discarded_presentation_frame() {
    let Some((mut h, mut frame)) = setup() else { return };
    frame.kind = ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0; 2], rotation: 0.0 };
    let original = h.render(&frame).unwrap();
    frame.size = [137, 91];
    let presentation = h.device.create_command_encoder(&Default::default());
    h.renderer.submit_view(&h.device, &h.queue, &frame);
    drop(presentation);
    let displayed = h.render(&frame).unwrap();
    assert_ne!((displayed.0, displayed.1), (original.0, original.1));
    assert!(displayed.2.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
    frame.view_id += 1;
    assert_eq!(displayed, h.render(&frame).unwrap());
}

fn shaded(frame: &Frame, f: impl FnOnce(&mut Shade)) -> Frame {
    let mut out = frame.clone();
    f(&mut out.shade);
    out
}

#[test]
fn renders_the_material_ball() {
    let Some((mut h, frame)) = setup() else { return };
    let img = render(&mut h, &frame, "headless_ball");
    assert_ne!(img.at(240, 140), img.at(5, 5), "mesh should differ from background");

    // UV view of set 0
    let uv = Frame { view_id: 2, kind: ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0, 0.0], rotation: 0.0 }, ..frame.clone() };
    let uv_img = render(&mut h, &uv, "headless_uv");
    assert_eq!(uv_img.px.len(), img.px.len());
    let wire = render(&mut h, &shaded(&uv, |s| s.wireframe = true), "headless_uv_wire");
    assert_ne!(wire.px, uv_img.px, "the UV wireframe draws");
}

#[test]
fn exposure_brightens_the_material_but_not_data_views() {
    let Some((mut h, frame)) = setup() else { return };
    let base = render(&mut h, &frame, "exposure_0");
    let bright = render(&mut h, &shaded(&frame, |s| s.exposure_ev = 1.0), "exposure_plus1");
    let (b0, b1) = (base.mean(200, 100, 280, 180), bright.mean(200, 100, 280, 180));
    assert!(b1 > b0 + 10.0, "exposure +1 brightens the ball ({b0} → {b1})");
    assert_eq!(base.at(5, 5), bright.at(5, 5), "the flat backdrop ignores exposure");
    let ch = shaded(&frame, |s| {
        s.view_mode = 1;
        s.channel = 0;
    });
    let a = render(&mut h, &ch, "channel_base_color");
    let b = render(&mut h, &shaded(&ch, |s| s.exposure_ev = 2.0), "channel_base_color_ev2");
    assert_eq!(a.px, b.px, "data views ignore exposure");

    // Default base color 188 (sRGB) shows unchanged in the channel view
    let [r, ..] = a.at(240, 140);
    assert!(r.abs_diff(188) <= 1, "base color channel shows the raw value, got {r}");
}

/// A lit single-channel view shades the channel on a neutral material: the ball shows light and shadow
/// sides and follows exposure, where the flat view shows one value everywhere.
#[test]
fn a_lit_channel_view_is_shaded_and_the_flat_one_is_not() {
    let Some((mut h, frame)) = setup() else { return };
    let flat = shaded(&frame, |s| {
        s.view_mode = 1;
        s.channel = 0;
    });
    let lit = shaded(&flat, |s| s.solo_lit = true);
    let flat_img = render(&mut h, &flat, "solo_flat");
    let lit_img = render(&mut h, &lit, "solo_lit");
    assert_ne!(flat_img.px, lit_img.px, "the lit view differs from the flat one");
    assert_eq!(flat_img.at(240, 140), flat_img.at(260, 150), "the flat view shows one value");
    let shades: std::collections::BTreeSet<u8> = (100..260).step_by(8).map(|x| lit_img.at(x, 180)[0]).collect();
    assert!(shades.len() > 4, "the lit ball shows light and shadow sides ({shades:?})");
    let bright = render(&mut h, &shaded(&lit, |s| s.exposure_ev = 1.0), "solo_lit_ev1");
    assert!(bright.mean(200, 100, 280, 180) > lit_img.mean(200, 100, 280, 180) + 5.0, "a lit channel view follows exposure");

    // Channels past Height have no lit form: they stay flat
    let emissive = shaded(&flat, |s| s.channel = 5);
    let a = render(&mut h, &emissive, "solo_emissive_flat");
    let b = render(&mut h, &shaded(&emissive, |s| s.solo_lit = true), "solo_emissive_lit_switch");
    assert_eq!(a.px, b.px, "the emissive channel stays flat");

    // The 2D view shows the texture itself either way
    let uv = Frame { view_id: 2, kind: ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0, 0.0], rotation: 0.0 }, ..flat.clone() };
    let flat_uv = render(&mut h, &uv, "solo_uv_flat");
    let lit_uv = render(&mut h, &shaded(&uv, |s| s.solo_lit = true), "solo_uv_lit");
    assert_eq!(flat_uv.px, lit_uv.px, "the 2D view is not shaded");
}

/// At Environment Opacity 0 the view shows the plain background of Settings > General: #242425 by
/// default, a gradient when the top and the bottom color differ.
#[test]
fn the_plain_background_follows_the_chosen_colors() {
    let Some((mut h, frame)) = setup() else { return };
    let plain = render(&mut h, &frame, "background_default");
    for (x, y) in [(5, 5), (474, 5), (5, 354), (474, 354)] {
        let [r, g, b] = plain.at(x, y);
        assert!(
            r.abs_diff(0x24) <= 1 && g.abs_diff(0x24) <= 1 && b.abs_diff(0x25) <= 1,
            "the default background is #242425, got {r:02x}{g:02x}{b:02x} at ({x}, {y})"
        );
    }

    let gradient = render(&mut h, &shaded(&frame, |s| s.background = [[0.5, 0.0, 0.0], [0.0, 0.0, 0.5]]), "background_gradient");
    let (top, bottom) = (gradient.at(5, 5), gradient.at(5, 354));
    assert!(top[0] > 100 && top[2] < 40, "the top shows the top color: {top:?}");
    assert!(bottom[2] > 100 && bottom[0] < 40, "the bottom shows the bottom color: {bottom:?}");

    // The 2D view shows the same plain background
    let uv = Frame { view_id: 2, kind: ViewKind::Uv { ts: 0, zoom: 0.3, pan: [0.0, 0.0], rotation: 0.0 }, ..frame.clone() };
    let uv_gradient = render(&mut h, &shaded(&uv, |s| s.background = [[0.5, 0.0, 0.0], [0.0, 0.0, 0.5]]), "background_uv_gradient");
    let (top, bottom) = (uv_gradient.at(5, 5), uv_gradient.at(5, 354));
    assert!(top[0] > 100 && bottom[2] > 100, "the 2D view follows the colors: {top:?} {bottom:?}");

    let environment = render(&mut h, &shaded(&frame, |s| s.env_opacity = 1.0), "background_environment");
    assert_ne!(environment.at(5, 5), plain.at(5, 5), "the environment replaces the plain color at Opacity 100");
}

/// Sum of the luma over the whole view: shadows take light away, so a darker shadow lowers it.
fn total_luma(img: &Img) -> f32 {
    img.mean(0, 0, 480, 360) * 480.0 * 360.0
}

/// Shadows opacity 0 leaves the key light unshadowed, 100 blocks it as before and values between
/// give shadows in between; the computation mode changes the shadow map's resolution.
#[test]
fn shadow_opacity_and_computation_mode() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let off = render(&mut h, &lit, "shadow_opacity_off");
    let opacity = |h: &mut Headless, value: f32, name: &str| {
        render(
            h,
            &shaded(&lit, |s| {
                s.shadows = true;
                s.shadow_opacity = value;
            }),
            name,
        )
    };
    let none = opacity(&mut h, 0.0, "shadow_opacity_0");
    let half = opacity(&mut h, 0.5, "shadow_opacity_50");
    let full = opacity(&mut h, 1.0, "shadow_opacity_100");
    assert_same(&off, &none, "opacity 0 leaves the key light unshadowed");
    let (l_off, l_half, l_full) = (total_luma(&off), total_luma(&half), total_luma(&full));
    assert!(l_full < l_half - 1000.0 && l_half < l_off - 1000.0, "the shadows deepen with opacity ({l_off} > {l_half} > {l_full})");

    let size = |h: &mut Headless, edge: u32, name: &str| {
        render(
            h,
            &shaded(&lit, |s| {
                s.shadows = true;
                s.shadow_size = edge;
            }),
            name,
        )
    };
    let light = size(&mut h, 512, "shadow_size_512");
    let fine = size(&mut h, 4096, "shadow_size_4096");
    assert_ne!(light.px, fine.px, "the computation mode changes the shadow edges");
    assert!(total_luma(&light) < total_luma(&off) - 1000.0 && total_luma(&fine) < total_luma(&off) - 1000.0, "both still shadow the pedestal");
}

/// Environment Alignment: Camera keeps the lighting the same while the camera orbits (the ball looks the same from
/// every side); World lets it change.
#[test]
fn the_environment_follows_the_camera_when_aligned_to_it() {
    let Some((mut h, frame)) = setup() else { return };
    let mut at_yaw = |yaw: f32, camera_aligned: bool, name: &str| {
        let mut f = shaded(&frame, |s| s.env_camera = camera_aligned);
        f.camera.set_angles(yaw, f.camera.pitch);
        render(&mut h, &f, name)
    };

    // The mean difference of the ball's pixels between two views
    let difference = |a: &Img, b: &Img| {
        let mut sum = 0.0;
        for y in 100..180 {
            for x in 200..280 {
                sum += (a.luma(x, y) - b.luma(x, y)).abs();
            }
        }
        sum / (80.0 * 80.0)
    };
    let (world_a, world_b) = (at_yaw(0.0, false, "align_world_a"), at_yaw(1.8, false, "align_world_b"));
    let (camera_a, camera_b) = (at_yaw(0.0, true, "align_camera_a"), at_yaw(1.8, true, "align_camera_b"));
    assert_same(&world_a, &camera_a, "the two alignments agree looking along the world's Z axis");
    let (world, camera) = (difference(&world_a, &world_b), difference(&camera_a, &camera_b));
    assert!(world > 2.0, "World: the lighting changes while orbiting ({world})");
    assert!(camera < world / 3.0, "Camera: the lighting stays with the view ({camera} against {world})");
}

#[test]
fn the_combined_normal_view_shows_the_shading_normal_unlit() {
    let Some((mut h, frame)) = setup() else { return };
    let base = render(&mut h, &frame, "normal_view_material");
    let combined = shaded(&frame, |s| s.view_mode = 4);
    let a = render(&mut h, &combined, "normal_height_mesh");
    let b = render(&mut h, &shaded(&combined, |s| s.exposure_ev = 2.0), "normal_height_mesh_ev2");
    assert_ne!(a.px, base.px, "the view differs from the lit material");
    assert_eq!(a.px, b.px, "a data view ignores exposure");
}

#[test]
fn each_3d_material_keeps_its_own_height_shading() {
    let Some(gpu) = Headless::for_required_tests() else { return };
    let (mut h, frame) = setup_scene(gpu);
    let frame = shaded(&frame, |shade| {
        shade.view_mode = 4;
        shade.taa = false;
    });

    // The corners give the Sharp and Smooth kernels different slopes
    upload_height(&mut h, |x, y| [if (x / 8 + y / 8) % 2 == 0 { 0.6 } else { -0.6 }, 0.0, 0.0, 0.0]);
    let smooth = ViewportHeight { strength: 0.25, y_factor: 1.0, in_normal: true, method: HeightToNormalMethod::Smooth };
    let replace = ViewportHeight { strength: 0.75, y_factor: 1.0, in_normal: false, method: HeightToNormalMethod::Sharp };
    let heights = [smooth, replace];
    let mut draw = |frame: &Frame, heights: [ViewportHeight; 2]| render_with_heights(&mut h, frame, &heights);
    let first_selected = shaded(&frame, |shade| shade.height_strength = smooth.strength);
    let other_selected = shaded(&frame, |shade| {
        shade.height_in_normal = false;
        shade.height_to_normal = HeightToNormalMethod::Sharp;
        shade.height_strength = replace.strength;
    });

    let mixed = draw(&frame, heights);
    assert_same(&mixed, &draw(&first_selected, heights), "the active material's fallback does not override the drawn sets");
    assert_same(&mixed, &draw(&other_selected, heights), "changing the fallback does not change either drawn set");

    // Compare each set's response while its neighbour keeps the same settings
    let first_flat = draw(&frame, [ViewportHeight { in_normal: false, ..smooth }, replace]);
    let second_raised = draw(&frame, [smooth, ViewportHeight { in_normal: true, ..replace }]);
    let pixel_changed = |before: &[u8; 4], after: &[u8; 4]| before.iter().zip(after).any(|(before, after)| before.abs_diff(*after) > 1);
    let mut changed_only = [false; 2];
    for ((base, first), second) in mixed.px.as_chunks::<4>().0.iter().zip(first_flat.px.as_chunks::<4>().0).zip(second_raised.px.as_chunks::<4>().0) {
        let first_changed = pixel_changed(base, first);
        let second_changed = pixel_changed(base, second);
        changed_only[0] |= first_changed && !second_changed;
        changed_only[1] |= second_changed && !first_changed;
    }

    assert!(changed_only.into_iter().all(|changed| changed), "each material responds independently to its own mixing mode");

    let hidden = Frame { visible: vec![false, true], ..frame.clone() };
    let other_material = draw(&hidden, heights);
    for settings in [
        ViewportHeight { method: HeightToNormalMethod::Sharp, ..smooth },
        ViewportHeight { strength: 0.05, ..smooth },
        ViewportHeight { y_factor: 0.5, ..smooth },
    ] {
        // Restore the full view before editing so the height change alone must invalidate it
        draw(&frame, heights);
        let edited = draw(&frame, [settings, replace]);

        assert!(mixed.px.iter().zip(&edited.px).any(|(before, after)| before.abs_diff(*after) > 1), "the height setting affects its set in an unchanged frame");
        assert_same(&other_material, &draw(&hidden, [settings, replace]), "the other material keeps its normal");
    }
}

#[test]
fn a_height_edit_updates_the_shadow_on_the_other_material() {
    let Some(gpu) = Headless::for_required_tests() else { return };
    let (mut headless, frame) = setup_scene(gpu);
    upload_height_to_sets(&mut headless, &[0], |_, _| [0.8, 0.0, 0.0, 0.0]);
    let unshadowed = shaded(&frame, |shade| {
        shade.light = LIGHT;
        shade.taa = false;
        shade.displacement = true;
        shade.height_strength = 0.0;
    });
    let shadowed = shaded(&unshadowed, |shade| shade.shadows = true);
    let flat = ViewportHeight { strength: 0.0, y_factor: 1.0, in_normal: false, method: HeightToNormalMethod::Sharp };
    let raised = ViewportHeight { strength: 1.0, ..flat };

    let flat_unshadowed = render_with_heights(&mut headless, &unshadowed, &[flat, flat]);
    let flat_shadowed = render_with_heights(&mut headless, &shadowed, &[flat, flat]);
    let raised_shadowed = render_with_heights(&mut headless, &shadowed, &[raised, flat]);
    let raised_unshadowed = render_with_heights(&mut headless, &unshadowed, &[raised, flat]);

    // On pixels unchanged by the geometry edit, only the shadow can cause the extra darkening
    let pixels = |image: &Img, offset| image.px[offset..offset + 3].iter().map(|&channel| i32::from(channel)).sum::<i32>();
    let shadow_grew = (0..flat_unshadowed.px.len()).step_by(4).any(|offset| {
        let flat_lit = pixels(&flat_unshadowed, offset);
        let raised_lit = pixels(&raised_unshadowed, offset);
        (flat_lit - raised_lit).abs() <= 1 && pixels(&flat_shadowed, offset) - pixels(&raised_shadowed, offset) > 12
    });
    assert!(shadow_grew, "raising the ball changes its shadow on the unmoved pedestal");
}

#[test]
fn the_height_y_factor_steepens_slopes_down_the_texture_only() {
    let Some(mut headless) = headless_renderer() else { return };

    // An orthographic plane gives both ramps a uniform UV footprint
    let resolution = TEST_TEXTURE_RESOLUTION;
    let mesh = primitives::plane(2.0, 1);
    headless.renderer.set_mesh(&headless.device, &headless.queue, &mesh, MESH_ID);
    headless.renderer.set_texture_sets(&headless.device, &headless.queue, &[((resolution, resolution), 0)], 1);
    let camera = OrbitCamera { free: true, orient: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2), ortho: true, distance: 2.0, ..OrbitCamera::default() };
    let normal_view = Frame {
        view_id: 1,
        size: [resolution; 2],
        kind: ViewKind::Scene,
        camera,
        shade: Shade { view_mode: 4, ..Shade::default() },
        visible: vec![true],
        overlay: Vec::new(),
    };
    let doubled = shaded(&normal_view, |shade| shade.height_y_factor = 2.0);
    let center = resolution / 2;
    let flat = render(&mut headless, &normal_view, "height_flat").at(center, center);

    upload_height_to_sets(&mut headless, &[0], |x, _| [x as f32 / resolution as f32, 0.0, 0.0, 0.0]);
    let across = render(&mut headless, &normal_view, "height_across");
    let across_doubled = render(&mut headless, &doubled, "height_across_y_doubled");

    assert_ne!(across.at(center, center)[0], flat[0], "the horizontal ramp tilts the normal");
    assert_same(&across, &across_doubled, "a slope across the texture keeps its tilt");

    upload_height_to_sets(&mut headless, &[0], |_, y| [y as f32 / resolution as f32, 0.0, 0.0, 0.0]);
    let vertical_tilt = |image: Img| image.at(center, center)[2].abs_diff(flat[2]);
    let down = vertical_tilt(render(&mut headless, &normal_view, "height_down"));
    let down_doubled = vertical_tilt(render(&mut headless, &doubled, "height_down_y_doubled"));

    assert!(down > 0 && down_doubled > down, "the vertical ramp tilts farther from flat ({down} → {down_doubled})");
}

#[test]
fn post_effects() {
    let Some((mut h, frame)) = setup() else { return };
    let base = render(&mut h, &frame, "post_off");
    // Strengths without the master switch change nothing.
    let gated = render(
        &mut h,
        &shaded(&frame, |s| {
            s.vignette = 1.0;
            s.bloom = 1.0;
            s.grain = 1.0;
            s.sharpen = 1.0;
        }),
        "post_gated",
    );
    assert_eq!(base.px, gated.px, "effects are off without post_effects");
    let on = |f: fn(&mut Shade)| {
        shaded(&frame, |s| {
            s.post_effects = true;
            f(s);
        })
    };
    let vignette = render(&mut h, &on(|s| s.vignette = 1.0), "post_vignette");
    assert!(vignette.mean(0, 0, 20, 20) < base.mean(0, 0, 20, 20) - 5.0, "vignette darkens the corners");
    assert!((vignette.luma(240, 180) - base.luma(240, 180)).abs() < 1.5, "vignette keeps the center");
    // A bright environment and +2 EV so highlights pass the bloom threshold.
    let hot = |s: &mut Shade| {
        s.exposure_ev = 2.0;
        s.env_opacity = 1.0;
    };
    let hot_base = render(&mut h, &shaded(&frame, hot), "post_hot");
    let bloom = render(
        &mut h,
        &on(|s| {
            s.exposure_ev = 2.0;
            s.env_opacity = 1.0;
            s.bloom = 1.0;
        }),
        "post_bloom",
    );
    assert!(bloom.mean(0, 0, 480, 360) > hot_base.mean(0, 0, 480, 360) + 0.5, "bloom adds light");
    let sharpen = render(&mut h, &on(|s| s.sharpen = 1.0), "post_sharpen");
    assert_ne!(sharpen.px, base.px, "sharpen changes edges");
    let grain = render(&mut h, &on(|s| s.grain = 1.0), "post_grain");
    assert_ne!(grain.px, base.px, "grain adds noise");
    let all = render(
        &mut h,
        &on(|s| {
            s.bloom = 0.6;
            s.vignette = 0.5;
            s.sharpen = 0.4;
            s.grain = 0.3;
        }),
        "post_all",
    );
    assert_eq!(all.px.len(), base.px.len());
}

/// The shadow pass draws the displaced (dense) mesh when the view displaces: with flat height it
/// casts the same shadows as the plain mesh.
#[test]
fn displaced_shadows_match_flat_height() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| {
        s.light = LIGHT;
        s.shadows = true;
    });
    let plain = render(&mut h, &lit, "shadows_plain");
    let displaced = render(&mut h, &shaded(&lit, |s| s.displacement = true), "shadows_displaced");
    let off = plain.px.chunks(4).zip(displaced.px.chunks(4)).filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 8)).count();
    assert!(off < 480 * 360 / 100, "{off} pixels differ");
}

#[test]
fn shadows_darken_the_key_light() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let a = render(&mut h, &lit, "shadows_off");
    let b = render(&mut h, &shaded(&lit, |s| s.shadows = true), "shadows_on");
    let (mut darker, mut brighter) = (0, 0);
    for y in 0..360 {
        for x in 0..480 {
            let d = b.luma(x, y) - a.luma(x, y);
            darker += (d < -8.0) as u32;
            brighter += (d > 2.0) as u32;
        }
    }
    assert!(darker > 1000, "the ball shadows its pedestal ({darker} darker pixels)");
    assert_eq!(brighter, 0, "shadows never brighten");
    // From above, where the pedestal top shows the ball's shadow.
    let mut top = shaded(&lit, |s| s.shadows = true);
    top.camera.pitch = 0.9;
    render(&mut h, &top, "shadows_on_top");
    // Rotating the environment turns the key light and its shadow.
    let turned = render(
        &mut h,
        &shaded(&lit, |s| {
            s.shadows = true;
            s.env_rotation_deg = 120.0;
        }),
        "shadows_env_rotated",
    );
    assert_ne!(turned.px, b.px);
}

#[test]
fn wireframe_3d_overlays_the_mesh() {
    let Some((mut h, frame)) = setup() else { return };
    let a = render(&mut h, &frame, "wire3d_off");
    let b = render(&mut h, &shaded(&frame, |s| s.wireframe_3d = true), "wire3d_on");
    assert_ne!(a.mean(200, 100, 280, 180), b.mean(200, 100, 280, 180), "edges draw over the ball");
    assert_eq!(a.at(5, 5), b.at(5, 5), "the background stays clean");
}

/// `overlay` shown
fn shown(overlay: BakeOverlay) -> BakeOverlay {
    BakeOverlay { shown: true, ..overlay }
}

#[test]
fn bake_neutral_material_shades_the_low_poly_in_its_settings() {
    const COLOR_LEAD: i32 = 30;
    let Some((mut h, frame)) = setup() else { return };

    let neutral = NeutralMaterial { roughness: 0.5, metallic: 0.0, ao_intensity: 1.0, samples_per_pixel: 16, ..NeutralMaterial::default() };
    let low_poly = BakeOverlay { color: [0.0, 0.0, 0.8], ..shown(BakeVisualization::default().low_poly) };
    let painted_parts = BakeVisualization { low_poly, ..BakeVisualization::default() };
    let neutral_parts = BakeVisualization { neutral: Some(neutral), ..painted_parts };
    let painted = render(&mut h, &shaded(&frame, |s| s.bake = Some(painted_parts)), "bake_neutral_off");
    let blue = render(&mut h, &shaded(&frame, |s| s.bake = Some(neutral_parts)), "bake_neutral_blue");
    let center = (frame.size[0] / 2, frame.size[1] / 2);
    let [red, green, blue_channel] = blue.at(center.0, center.1).map(i32::from);
    assert!(
        blue_channel > red + COLOR_LEAD && blue_channel > green + COLOR_LEAD,
        "the neutral material takes the project mesh's color: {:?}",
        [red, green, blue_channel]
    );
    assert_ne!(blue.px, painted.px, "the painted material is replaced");

    let metal = BakeVisualization { neutral: Some(NeutralMaterial { metallic: 1.0, roughness: 0.1, ..neutral }), ..neutral_parts };
    assert_ne!(render(&mut h, &shaded(&frame, |s| s.bake = Some(metal)), "bake_neutral_metal").px, blue.px, "roughness and metallic reach the shader");

    let hidden_low_poly = BakeVisualization { low_poly: BakeOverlay { shown: false, ..low_poly }, ..neutral_parts };
    let background = render(&mut h, &Frame { visible: vec![false, false], ..frame.clone() }, "bake_neutral_background");
    assert_same(
        &render(&mut h, &shaded(&frame, |s| s.bake = Some(hidden_low_poly)), "bake_neutral_hidden"),
        &background,
        "a hidden project mesh draws nothing",
    );
}

#[test]
fn bake_neutral_material_reads_the_bent_normal_in_the_tangent_frame() {
    let Some((mut h, frame)) = setup() else { return };
    let upload_bent = |h: &mut Headless, texel: [u8; 4]| {
        let extent = texturecraft_render::aux_extent((256, 256), 0);
        let rgba = texel.repeat((extent.0 * extent.1) as usize);
        for ts in 0..2 {
            h.renderer.upload_aux(&h.device, &h.queue, ts, extent, &rgba);
        }
    };

    // Only the diffuse turn: reflections dim near grazing angles even along the normal
    let neutral = NeutralMaterial { bent_normal_diffuse: 1.0, bent_normal_specular: 0.0, ..NeutralMaterial::default() };
    let off = BakeVisualization { low_poly: shown(BakeVisualization::default().low_poly), neutral: Some(neutral), ..BakeVisualization::default() };
    let on = BakeVisualization { neutral: Some(NeutralMaterial { bent_normal: true, ..neutral }), ..off };
    let plain = render(&mut h, &shaded(&frame, |s| s.bake = Some(off)), "bake_bent_off");

    // (0.5, 0.5, 1.0) is the surface normal on every face of the ball, not one world direction
    upload_bent(&mut h, [128, 128, 255, 255]);
    let straight_up = render(&mut h, &shaded(&frame, |s| s.bake = Some(on)), "bake_bent_straight_up");
    assert_same(&straight_up, &plain, "a bent normal along the surface normal lights like no bent normal");

    upload_bent(&mut h, [255, 128, 128, 255]);
    let along_tangent = render(&mut h, &shaded(&frame, |s| s.bake = Some(on)), "bake_bent_along_tangent");
    assert_ne!(along_tangent.px, plain.px, "a tilted bent normal turns the light");
}

#[test]
fn bake_neutral_material_looks_the_same_moving_as_still() {
    // Full quality keeps the first frame near settled; one sample missed by 6.6 levels
    const MAX_MEAN_LEVELS: f32 = 4.0;
    let Some((mut h, frame)) = setup() else { return };

    let neutral = NeutralMaterial { roughness: 0.5, metallic: 1.0, ..NeutralMaterial::default() };
    let parts = BakeVisualization { low_poly: shown(BakeVisualization::default().low_poly), neutral: Some(neutral), ..BakeVisualization::default() };
    let still = shaded(&frame, |s| {
        s.taa = true;
        s.bake = Some(parts);
    });
    let first = render(&mut h, &still, "bake_neutral_first_frame");
    for _ in 1..TAA_SAMPLES {
        render(&mut h, &still, "bake_neutral_settling");
    }
    let settled = render(&mut h, &still, "bake_neutral_settled");

    // Compared on the ball in the middle of the view, where the reflections are
    let (width, height) = (frame.size[0], frame.size[1]);
    let ball = (width * 3 / 8..width * 5 / 8).flat_map(|x| (height / 4..height / 2).map(move |y| (x, y)));
    let differences: Vec<f32> = ball.map(|(x, y)| (first.luma(x, y) - settled.luma(x, y)).abs()).collect();
    let mean_difference = differences.iter().sum::<f32>() / differences.len() as f32;
    assert!(mean_difference < MAX_MEAN_LEVELS, "the first frame is {mean_difference} levels off the settled one on average");
}

#[test]
fn bake_neutral_material_stays_lit_at_any_roughness_once_settled() {
    // Near roughness 0 a bad sample gave NaN, and the settled average of all frames went black
    const MIN_BALL_LUMA: f32 = 20.0;
    let Some((mut h, frame)) = setup() else { return };

    for roughness in [0.0, 0.05, 0.1] {
        let neutral = NeutralMaterial { roughness, ..NeutralMaterial::default() };
        let parts = BakeVisualization { low_poly: shown(BakeVisualization::default().low_poly), neutral: Some(neutral), ..BakeVisualization::default() };
        let still = shaded(&frame, |s| {
            s.taa = true;
            s.bake = Some(parts);
        });
        for _ in 0..TAA_SAMPLES {
            render(&mut h, &still, "bake_neutral_mirror_settling");
        }
        let settled = render(&mut h, &still, "bake_neutral_mirror_settled");
        let (width, height) = (frame.size[0], frame.size[1]);
        let ball = settled.mean(width * 3 / 8, height / 4, width * 5 / 8, height / 2);
        assert!(ball > MIN_BALL_LUMA, "roughness {roughness}: the settled ball is black ({ball})");
    }
}

#[test]
fn bake_visualization_draws_the_high_poly_and_the_cage() {
    // A high poly inside the material ball, a cage around it, and how far a color must lead the others to count as that color
    const HIGH_POLY_RADIUS_PER_SIZE: f32 = 0.3;
    const CAGE_SCALE: f32 = 2.5;
    const HIGH_POLY_ID: u64 = 7;
    const CAGE_TOPOLOGY: u64 = 1;
    const CAGE_EDGES: [[u32; 2]; 2] = [[0, 1], [1, 2]];
    const COLOR_LEAD: i32 = 30;

    let Some((mut h, frame)) = setup() else { return };
    let ball = primitives::material_ball().unwrap();
    let (low_min, low_max) = ball.bounds();
    let ball_center = (low_min + low_max) * 0.5;
    let mut high = primitives::sphere((low_max - low_min).max_element() * HIGH_POLY_RADIUS_PER_SIZE, 32, 16);
    for position in &mut high.positions {
        *position += ball_center;
    }
    h.renderer.set_bake_high(&h.device, &h.queue, Some(&high), HIGH_POLY_ID).unwrap();
    let corners: Vec<Vec3> = high.indices.iter().map(|index| (high.positions[*index as usize] - ball_center) * CAGE_SCALE + ball_center).collect();
    h.renderer.set_bake_cage(&h.device, &h.queue, 0, Some(CageGeometry { corners: &corners, edges: &CAGE_EDGES, missing_seams: &CAGE_EDGES }), CAGE_TOPOLOGY);
    let bake = BakeVisualization { low_poly: shown(BakeVisualization::default().low_poly), ..BakeVisualization::default() };
    let center = (frame.size[0] / 2, frame.size[1] / 2);

    let only = |h: &mut Headless, parts: BakeVisualization, name: &str| render(h, &shaded(&frame, |s| s.bake = Some(parts)), name);
    let low_only = only(&mut h, bake, "bake_low_only");
    let high_only = BakeVisualization { high_poly: shown(bake.high_poly), matching_error: shown(bake.matching_error), ..BakeVisualization::default() };
    let caged_parts = BakeVisualization { cage_surface: shown(bake.cage_surface), cage_wire: shown(bake.cage_wire), ..bake };
    let hidden = only(&mut h, BakeVisualization::default(), "bake_low_hidden");
    let high_poly = only(&mut h, high_only, "bake_high_poly");
    let caged = only(&mut h, caged_parts, "bake_cage");
    assert_same(&low_only, &render(&mut h, &frame, "bake_off"), "every part off draws only the low poly");
    let background = render(&mut h, &Frame { visible: vec![false, false], ..frame.clone() }, "bake_background");
    assert_same(&hidden, &background, "without the low poly only the background is left");
    let [red, green, blue] = high_poly.at(center.0, center.1).map(i32::from);
    assert!(blue > red + COLOR_LEAD && blue > green, "the high poly inside the low poly draws blue: {:?}", [red, green, blue]);
    let ([low_red, low_green, low_blue], [caged_red, caged_green, caged_blue]) = (low_only.at(center.0, center.1), caged.at(center.0, center.1));
    assert!(
        caged_blue < low_blue && caged_red >= caged_blue && caged_green >= caged_blue,
        "the cage tints the ball tan: {:?} → {:?}",
        [low_red, low_green, low_blue],
        [caged_red, caged_green, caged_blue]
    );

    // Vertices the bake's rays miss turn red
    h.renderer.set_bake_high_missed(&h.queue, HIGH_POLY_ID, &vec![1.0; high.positions.len()]).unwrap();
    let missed = only(&mut h, high_only, "bake_high_missed");
    let [red, green, blue] = missed.at(center.0, center.1).map(i32::from);
    assert!(red > blue + COLOR_LEAD && red > green + COLOR_LEAD, "missed vertices draw red: {:?}", [red, green, blue]);
    let no_error = only(&mut h, BakeVisualization { matching_error: bake.matching_error, ..high_only }, "bake_high_missed_hidden");
    assert_same(&no_error, &high_poly, "with the matching error hidden the missed vertices keep the high poly's color");
    let green_error = BakeOverlay { color: [0.0, 1.0, 0.0], ..high_only.matching_error };
    let [red, green, blue] =
        only(&mut h, BakeVisualization { matching_error: green_error, ..high_only }, "bake_high_missed_green").at(center.0, center.1).map(i32::from);
    assert!(green > red + COLOR_LEAD && green > blue + COLOR_LEAD, "the matching error's color reaches the shader: {:?}", [red, green, blue]);

    // Show for selected texture set only filters the cage (only set 0 has one here), never the low poly
    let first_set = only(&mut h, BakeVisualization { only_set: Some(0), ..caged_parts }, "bake_only_first_set");
    let second_set = only(&mut h, BakeVisualization { only_set: Some(1), ..caged_parts }, "bake_only_second_set");
    assert_same(&first_set, &caged, "set 0's cage stays and both sets' low poly draws");
    assert_same(&second_set, &low_only, "set 0's cage drops out, the low poly stays");

    // The cage's surface and wireframe show apart, in their own color and opacity
    let surface_only = only(&mut h, BakeVisualization { cage_surface: shown(bake.cage_surface), ..bake }, "bake_cage_surface");
    let wire_only = only(&mut h, BakeVisualization { cage_wire: shown(bake.cage_wire), ..bake }, "bake_cage_wire");
    assert!(surface_only.px != low_only.px && wire_only.px != low_only.px && surface_only.px != wire_only.px, "each part of the cage draws on its own");
    let opaque_blue = BakeOverlay { color: [0.0, 0.0, 1.0], opacity: 1.0, ..caged_parts.cage_surface };
    let [red, green, blue] =
        only(&mut h, BakeVisualization { cage_surface: opaque_blue, ..bake }, "bake_cage_surface_blue").at(center.0, center.1).map(i32::from);
    assert!(blue > red + COLOR_LEAD && blue > green + COLOR_LEAD, "an opaque blue cage hides the ball: {:?}", [red, green, blue]);
    let clear = only(&mut h, BakeVisualization { cage_surface: BakeOverlay { opacity: 0.0, ..opaque_blue }, ..bake }, "bake_cage_surface_clear");
    assert_same(&clear, &low_only, "a fully transparent cage leaves the ball as it is");

    // High-poly vertices another set owns are left out
    h.renderer.set_bake_high_missed(&h.queue, HIGH_POLY_ID, &vec![-1.0; high.positions.len()]).unwrap();
    let background = render(&mut h, &Frame { visible: vec![false, false], ..frame.clone() }, "bake_high_hidden_background");
    assert_same(&only(&mut h, high_only, "bake_high_other_set"), &background, "a high poly owned by other sets draws nothing");
    h.renderer.set_bake_high_missed(&h.queue, HIGH_POLY_ID, &vec![0.0; high.positions.len()]).unwrap();

    // The missing seams draw over the low poly in their color
    h.renderer.set_missing_seams(&h.device, &h.queue, MESH_ID, &ball.wire_edges());
    let seams = only(&mut h, BakeVisualization { missing_seams: shown(bake.missing_seams), ..bake }, "bake_missing_seams");
    assert_ne!(seams.px, low_only.px, "the seams show");
    let green_seams = BakeOverlay { color: [0.0, 1.0, 0.0], ..shown(bake.missing_seams) };
    assert_ne!(
        only(&mut h, BakeVisualization { missing_seams: green_seams, ..bake }, "bake_missing_seams_green").px,
        seams.px,
        "the seams' color reaches the shader"
    );
    let uv = Frame { view_id: 2, kind: ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0, 0.0], rotation: 0.0 }, ..frame.clone() };
    let uv_plain = render(&mut h, &shaded(&uv, |s| s.bake = Some(bake)), "bake_missing_seams_uv_off");
    let uv_seams = render(&mut h, &shaded(&uv, |s| s.bake = Some(BakeVisualization { missing_seams: green_seams, ..bake })), "bake_missing_seams_uv");
    assert_ne!(uv_seams.px, uv_plain.px, "the seams show in the 2D view too");
    let caged_seams = only(&mut h, BakeVisualization { missing_seams: green_seams, ..caged_parts }, "bake_missing_seams_cage");
    let uncaged_seams = only(&mut h, BakeVisualization { missing_seams: green_seams, ..bake }, "bake_missing_seams_no_cage");
    let caged_plain = only(&mut h, caged_parts, "bake_cage_no_seams");
    assert_ne!(caged_seams.px, caged_plain.px, "the seams show with the cage");
    assert_ne!(caged_seams.px, uncaged_seams.px);

    // A new distance with the same topology only moves the corners
    let grown: Vec<Vec3> = corners.iter().map(|corner| (*corner - ball_center) * 2.0 + ball_center).collect();
    h.renderer.set_bake_cage(&h.device, &h.queue, 0, Some(CageGeometry { corners: &grown, edges: &CAGE_EDGES, missing_seams: &CAGE_EDGES }), CAGE_TOPOLOGY);
    let bigger = only(&mut h, caged_parts, "bake_cage_grown");
    assert_ne!(caged.px, bigger.px, "the cage grew");
}

#[test]
fn large_bake_preview_uploads_leave_staging_room_for_the_ui() {
    let Some(mut gpu) = Headless::for_required_tests() else { return };
    let allocated = || gpu.device.generate_allocator_report().map(|report| report.total_allocated_bytes);
    if allocated().is_none() {
        eprintln!("the adapter does not report GPU allocations");
        return;
    }

    let staged = || {
        let queued = allocated().unwrap();
        let submission = gpu.queue.submit([]);
        gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).unwrap();
        queued.saturating_sub(allocated().unwrap())
    };
    staged();

    // Both the indices and the later matching-error colors exceed a native staging window
    let vertex_count = 3 * 750_000;
    let mesh = texturecraft_geom::Mesh { positions: vec![Vec3::ZERO; vertex_count], indices: (0..vertex_count as u32).collect(), ..Default::default() };
    gpu.renderer.set_bake_high(&gpu.device, &gpu.queue, Some(&mesh), 1).unwrap();
    let geometry_staged = staged();
    let missed = vec![1.0; vertex_count];
    gpu.renderer.set_bake_high_missed(&gpu.queue, 1, &missed).unwrap();
    let colors_staged = staged();

    assert_eq!(geometry_staged, 0, "geometry left staging memory for the next UI frame");
    assert_eq!(colors_staged, 0, "matching errors left staging memory for the next UI frame");
}

#[test]
fn oversized_bake_high_poly_leaves_the_view_renderable() {
    // A small device limit exercises rejection without a large CPU allocation
    const BUFFER_LIMIT: u64 = 8 << 20;
    let Some((mut headless, frame)) = setup_with(|| {
        Headless::for_tests_with_limits(|_| wgpu::Limits { max_buffer_size: BUFFER_LIMIT, max_storage_buffer_binding_size: BUFFER_LIMIT, ..Default::default() })
    }) else {
        return;
    };

    let high = primitives::sphere(0.5, 16, 8);
    headless.renderer.set_bake_high(&headless.device, &headless.queue, Some(&high), 1).unwrap();
    let limit = headless.device.limits().max_buffer_size;

    // Even the positions alone exceed the buffer limit
    let vertex_count = limit as usize / size_of::<Vec3>() + 1;
    let oversized = texturecraft_geom::Mesh { positions: vec![Vec3::ZERO; vertex_count], ..Default::default() };
    let error = headless.renderer.set_bake_high(&headless.device, &headless.queue, Some(&oversized), 2).unwrap_err();
    assert!(error.contains("GPU buffer limit"), "{error}");

    headless.renderer.set_bake_high_missed(&headless.queue, 2, &[]).unwrap();
    let bake = BakeVisualization { high_poly: shown(BakeVisualization::default().high_poly), ..BakeVisualization::default() };
    let cleared = render(&mut headless, &shaded(&frame, |shade| shade.bake = Some(bake)), "bake_oversized_cleared");
    let background = render(&mut headless, &Frame { visible: vec![false, false], ..frame.clone() }, "bake_oversized_background");
    assert_same(&cleared, &background, "an oversized replacement must not leave the previous high poly visible");
    headless.renderer.set_bake_high(&headless.device, &headless.queue, Some(&high), 3).unwrap();
    let recovered = render(&mut headless, &shaded(&frame, |shade| shade.bake = Some(bake)), "bake_oversized_recovered");
    assert_ne!(recovered.px, background.px, "a later valid high poly still draws");
}

#[test]
fn bake_low_poly_visibility_also_filters_its_wireframe_but_not_by_selected_set() {
    let Some((mut headless, frame)) = setup() else { return };

    let bake = BakeVisualization::default();
    let hidden = shaded(&frame, |shade| {
        shade.bake = Some(bake);
        shade.wireframe_3d = true;
        shade.highlight = Some(texturecraft_render::SetHighlight { set: 0, color: [1.0, 0.5, 0.0] });
    });
    let background = render(&mut headless, &Frame { visible: vec![false, false], ..frame.clone() }, "bake_wire_background");
    let hidden_wire = render(&mut headless, &hidden, "bake_wire_hidden");
    assert_same(&hidden_wire, &background, "hiding the project mesh also hides its wireframe and highlight");

    for texture_set in [0, 1] {
        let selected = shaded(&hidden, |shade| {
            shade.bake = Some(BakeVisualization { low_poly: shown(bake.low_poly), only_set: Some(texture_set), ..bake });
            shade.highlight = Some(texturecraft_render::SetHighlight { set: 1 - texture_set, color: [1.0, 0.5, 0.0] });
        });
        let expected = shaded(&selected, |shade| shade.bake = Some(BakeVisualization { only_set: None, ..shade.bake.unwrap_or(bake) }));
        let actual = render(&mut headless, &selected, &format!("bake_wire_selected_{texture_set}"));
        let expected = render(&mut headless, &expected, &format!("bake_wire_expected_{texture_set}"));
        assert_same(&actual, &expected, "the selected-set filter leaves the low poly, its wireframe and highlight alone");
    }
}

#[test]
fn ortho_background_matches_perspective() {
    let Some((mut h, frame)) = setup() else { return };
    let env = shaded(&frame, |s| s.env_opacity = 1.0);
    let persp = render(&mut h, &env, "env_perspective");
    let ortho = render(&mut h, &Frame { camera: OrbitCamera { ortho: true, ..env.camera }, ..env.clone() }, "env_ortho");
    for (x, y) in [(5, 5), (474, 5), (5, 354), (474, 354), (240, 5)] {
        assert_eq!(persp.at(x, y), ortho.at(x, y), "background at {x},{y}");
    }
    assert_ne!(ortho.at(5, 5), ortho.at(240, 5), "the environment varies across the view");
}

/// Frame cost at 1920×1080: `cargo test -p texturecraft-render --release -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_1080p() {
    let Some((mut h, frame)) = setup() else { return };
    h.renderer.set_texture_sets(&h.device, &h.queue, &[((2048, 2048), 0), ((2048, 2048), 1)], 2);
    let frame = Frame { size: [1920, 1080], ..frame };
    let run = |h: &mut Headless, frame: &Frame| {
        for _ in 0..5 {
            h.render(frame);
        }
        let t = std::time::Instant::now();
        for _ in 0..100 {
            let mut enc = h.device.create_command_encoder(&Default::default());
            h.renderer.prepare(&h.device, &h.queue, &mut enc, frame);
            h.queue.submit([enc.finish()]);
            let _ = h.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None });
        }
        t.elapsed().as_secs_f64() * 1000.0 / 100.0
    };
    println!("adapter: {}", h.adapter_name);
    println!("default: {:.3} ms/frame", run(&mut h, &frame));
    let effects = shaded(&frame, |s| {
        s.post_effects = true;
        s.bloom = 0.5;
        s.vignette = 0.5;
        s.sharpen = 0.5;
        s.grain = 0.5;
    });
    println!("post effects: {:.3} ms/frame", run(&mut h, &effects));
    let shadows = shaded(&frame, |s| {
        s.light = LIGHT;
        s.shadows = true;
    });
    println!("shadows (cached map): {:.3} ms/frame", run(&mut h, &shadows));
    let wire = shaded(&frame, |s| s.wireframe_3d = true);
    println!("3D wireframe: {:.3} ms/frame", run(&mut h, &wire));
    let all = shaded(&effects, |s| {
        s.light = LIGHT;
        s.shadows = true;
        s.wireframe_3d = true;
    });
    println!("everything: {:.3} ms/frame", run(&mut h, &all));
    println!("parallax occlusion: {:.3} ms/frame", run(&mut h, &shaded(&frame, |s| s.parallax = true)));
    println!("depth of field: {:.3} ms/frame", run(&mut h, &shaded(&frame, |s| s.dof = Some([0.0, 0.1]))));
    println!("subsurface blur: {:.3} ms/frame", run(&mut h, &shaded(&frame, |s| s.sss_blur = Some([0.1, 0.04, 0.025]))));
    let both = shaded(&frame, |s| {
        s.dof = Some([0.0, 0.1]);
        s.sss_blur = Some([0.1, 0.04, 0.025]);
    });
    println!("depth of field + subsurface blur: {:.3} ms/frame", run(&mut h, &both));
    println!("displacement (dense copy): {:.3} ms/frame", run(&mut h, &shaded(&frame, |s| s.displacement = true)));
    println!("screen-space refraction: {:.3} ms/frame", run(&mut h, &shaded(&frame, |s| s.refraction = true)));
    // Every extra lobe painted (full-size lobe textures), with the key light.
    fill_res(&mut h, 2048, &[0, 1], DisplayKind::Lobes, &[255, 25, 200, 60]);
    fill_res(&mut h, 2048, &[0, 1], DisplayKind::Sheen, &[200, 150, 255, 200]);
    fill_res(&mut h, 2048, &[0, 1], DisplayKind::Emissive, &[0, 0, 0, 200]);
    println!("all lobes: {:.3} ms/frame", run(&mut h, &frame));
    println!("all lobes + key light: {:.3} ms/frame", run(&mut h, &shaded(&frame, |s| s.light = LIGHT)));
    let taa = shaded(&frame, |s| s.taa = true);
    h.render(&taa);
    let t = std::time::Instant::now();
    for _ in 1..TAA_SAMPLES {
        let mut enc = h.device.create_command_encoder(&Default::default());
        h.renderer.prepare(&h.device, &h.queue, &mut enc, &taa);
        h.queue.submit([enc.finish()]);
        let _ = h.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None });
    }
    println!("TAA accumulation: {:.3} ms/sample", t.elapsed().as_secs_f64() * 1000.0 / f64::from(TAA_SAMPLES - 1));
    // Shadow map re-rendered every frame (light moving).
    let t = std::time::Instant::now();
    for i in 0..100 {
        let f = shaded(&shadows, |s| s.env_rotation_deg = i as f32);
        let mut enc = h.device.create_command_encoder(&Default::default());
        h.renderer.prepare(&h.device, &h.queue, &mut enc, &f);
        h.queue.submit([enc.finish()]);
        let _ = h.device.poll(texturecraft_render::wgpu::PollType::Wait { submission_index: None, timeout: None });
    }
    println!("shadows, light moving: {:.3} ms/frame", t.elapsed().as_secs_f64() * 1000.0 / 100.0);
}

/// Fill the height texture of both 256² sets: `f(x, y)` → (height, F0 r, g, b).
fn upload_height(h: &mut Headless, f: impl Fn(u32, u32) -> [f32; 4]) {
    upload_height_to_sets(h, &[0, 1], f);
}

fn upload_height_to_sets(headless: &mut Headless, sets: &[usize], texel: impl Fn(u32, u32) -> [f32; 4]) {
    use texturecraft_texel::TILE;

    let tiles_per_side = TEST_TEXTURE_RESOLUTION / TILE;
    for (tile_x, tile_y) in (0..tiles_per_side.pow(2)).map(|index| (index % tiles_per_side, index / tiles_per_side)) {
        let bytes: Vec<u8> = (0..TILE * TILE)
            .flat_map(|index| texel(tile_x * TILE + index % TILE, tile_y * TILE + index / TILE))
            .flat_map(|value| half::f16::from_f32(value).to_le_bytes())
            .collect();

        for &texture_set in sets {
            headless.renderer.upload_tile(&headless.device, &headless.queue, texture_set, DisplayKind::Height, tile_x, tile_y, &bytes);
        }
    }
}

/// Mean of red minus blue over the ball.
fn warmth(img: &Img) -> f32 {
    let mut sum = 0.0;
    for y in 100..180 {
        for x in 200..280 {
            let [r, _, b] = img.at(x, y);
            sum += r as f32 - b as f32;
        }
    }
    sum / 6400.0
}

#[test]
fn imported_hdr_environment_lights_the_ball() {
    let Some((mut h, frame)) = setup() else { return };
    let base = render(&mut h, &frame, "env_default");

    // A procedural HDR: a hot orange sky over a dim blue ground (values far above 1)
    let (w, hh) = (256u32, 128u32);
    let rgba = (0..w * hh).map(|i| if i / w < hh / 2 { [12.0, 4.0, 1.0, 1.0] } else { [0.02, 0.05, 0.2, 1.0] }).collect();
    let sky = ImageRes::new(w, hh, rgba, false);
    h.renderer.set_environment(&h.device, &h.queue, "resource:sky.hdr", Some(&sky));
    let lit = render(&mut h, &frame, "env_hdr_resource");

    assert_ne!(lit.px, base.px, "the imported environment changes the lighting");
    assert!(warmth(&lit) > warmth(&base) + 10.0, "the orange sky tints the ball");
    assert!(lit.mean(200, 100, 280, 180) > 20.0, "lit, finite shading (NaNs would render black)");

    h.renderer.set_environment(&h.device, &h.queue, "Studio Soft", None);

    assert_eq!(render(&mut h, &frame, "env_default_again").px, base.px, "built-ins come back");
}

#[test]
fn specular_glossiness_takes_f0_from_the_specular_color() {
    let Some((mut h, frame)) = setup() else { return };
    upload_height(&mut h, |_, _| [0.0, 1.0, 0.6, 0.1]);
    let mr = render(&mut h, &frame, "shader_metal_rough");
    let sg = render(&mut h, &shaded(&frame, |s| s.spec_gloss = true), "shader_spec_gloss_gold");
    assert!(warmth(&sg) > warmth(&mr) + 10.0, "a gold F0 tints the reflections ({} vs {})", warmth(&sg), warmth(&mr));
    assert!(sg.mean(200, 100, 280, 180) > 20.0);
}

#[test]
fn ior_specular_changes_dielectric_reflections_in_the_viewport_only_for_metallic_roughness() {
    let Some((mut h, frame)) = setup() else { return };

    // A dark, glossy dielectric at full Specular Level shows mostly its F0
    fill(&mut h, &[0, 1], DisplayKind::BaseColor, &[5, 5, 5, 255]);
    fill(&mut h, &[0, 1], DisplayKind::Orm, &[255, 38, 0, 255]);
    let mut view = |ior: f32, ior_specular: bool, spec_gloss: bool, name: &str| {
        // Without temporal anti-aliasing each frame is the same still image
        let display = DisplaySettings { ior, ior_specular, spec_gloss, taa: false, ..DisplaySettings::default() };
        render(&mut h, &Frame { shade: Shade::from_display(&display), ..frame.clone() }, name)
    };

    let legacy = view(1.8, false, false, "ior_specular_off");
    let opt_in = view(1.8, true, false, "ior_specular_on");
    let default_ior = view(1.5, true, false, "ior_specular_default_ior");
    let spec_gloss_off = view(1.8, false, true, "ior_specular_spec_gloss_off");
    let spec_gloss_on = view(1.8, true, true, "ior_specular_spec_gloss_on");

    let (brighter, darker) = (opt_in.mean(200, 100, 280, 180), legacy.mean(200, 100, 280, 180));
    assert!(brighter > darker + 2.0, "IOR 1.8 reflects more than the legacy F0 ({brighter} vs {darker})");
    assert_same(&default_ior, &legacy, "IOR 1.5 keeps the legacy reflectance");
    assert_eq!(spec_gloss_on.px, spec_gloss_off.px, "Specular/Glossiness takes F0 from the Specular color");
}

#[test]
fn a_lit_metallic_view_ignores_the_specular_channel() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| {
        s.view_mode = 1;
        s.channel = 1;
        s.solo_lit = true;
    });
    upload_height(&mut h, |_, _| [0.0, 1.0, 0.6, 0.1]);
    let off = render(&mut h, &lit, "solo_lit_metallic_gold_specular");
    let on = render(&mut h, &shaded(&lit, |s| s.spec_gloss = true), "solo_lit_metallic_gold_spec_gloss");
    assert_eq!(off.px, on.px, "spec/gloss does not turn the neutral lit material into the specular colour");
}

#[test]
fn parallax_follows_the_height_channel() {
    let Some((mut h, frame)) = setup() else { return };
    let pom = shaded(&frame, |s| s.parallax = true);
    // A flat height field: parallax changes nothing.
    let (off, on) = (render(&mut h, &frame, "parallax_flat_off"), render(&mut h, &pom, "parallax_flat_on"));
    assert!(off.px.iter().zip(&on.px).all(|(a, b)| a.abs_diff(*b) <= 2), "flat heights keep the UVs");
    upload_height(&mut h, |x, y| [if (x / 16 + y / 16) % 2 == 0 { 0.8 } else { -0.8 }, 0.04, 0.04, 0.04]);
    let (off, on) = (render(&mut h, &frame, "parallax_off"), render(&mut h, &pom, "parallax_on"));
    assert_ne!(off.px, on.px, "a checker height field shifts the textures");
    assert!(on.mean(200, 100, 280, 180) > 20.0);
}

#[test]
fn idle_accumulation_converges_then_stops() {
    let Some((mut h, frame)) = setup() else { return };
    let taa = shaded(&frame, |s| s.taa = true);
    let first = render(&mut h, &taa, "taa_first");
    assert_eq!(first.px, render(&mut h, &frame, "taa_off").px, "the first sample is the plain frame");

    h.renderer.defer_temporal_samples(true);
    render(&mut h, &taa, "taa_overview");
    assert_eq!(render(&mut h, &taa, "taa_overview_idle").px, first.px, "an unchanged overview holds its sample");
    let mut moved = taa.clone();
    moved.camera.distance *= 1.2;
    assert_ne!(render(&mut h, &moved, "taa_overview_zoom").px, first.px, "zoom still updates the overview");
    render(&mut h, &taa, "taa_first_again");

    h.renderer.defer_temporal_samples(false);
    for _ in 1..TAA_SAMPLES {
        assert!(h.renderer.accumulating(1));
        render(&mut h, &taa, "taa_sample");
    }
    assert!(!h.renderer.accumulating(1), "converged after {TAA_SAMPLES} samples");
    let last = render(&mut h, &taa, "taa_converged");
    assert_ne!(last.px, first.px, "jittered samples smooth the edges");
    assert_eq!(render(&mut h, &taa, "taa_idle").px, last.px, "a converged view keeps its image");
    render(&mut h, &shaded(&taa, |s| s.env_rotation_deg = 30.0), "taa_changed");
    assert!(h.renderer.accumulating(1), "a change restarts accumulation");
}

fn solid_base_tiles(color: [u8; 4]) -> Vec<(usize, DisplayKind, u32, u32, Vec<u8>)> {
    let side = texturecraft_texel::TILE;
    let across = TEST_TEXTURE_RESOLUTION / side;
    (0..across * across).map(|i| (0, DisplayKind::BaseColor, i % across, i / across, color.repeat((side * side) as usize))).collect()
}

#[test]
fn partial_uploads_keep_stationary_overviews_and_update_views_that_move() {
    let Some((mut h, frame)) = setup() else { return };
    let scene = shaded(&frame, |s| s.view_mode = 1);
    let uv = Frame { view_id: 2, kind: ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0; 2], rotation: 0.0 }, ..scene.clone() };
    let overview = render(&mut h, &scene, "overview_scene");
    let uv_before = render(&mut h, &uv, "overview_uv");
    let tiles = solid_base_tiles([240, 20, 10, 255]);

    for band in tiles.chunks((TEST_TEXTURE_RESOLUTION / texturecraft_texel::TILE) as usize) {
        h.renderer.upload_display_tiles(&h.device, &h.queue, band, 0, true);
        assert_same(&render(&mut h, &scene, "staged_scene"), &overview, "partial uploads keep the stationary scene");
    }
    assert_same(&render(&mut h, &uv, "staged_uv"), &uv_before, "the stationary UV overview also holds");
    let zoom = Frame { kind: ViewKind::Uv { ts: 0, zoom: 1.5, pan: [0.0; 2], rotation: 0.0 }, ..uv.clone() };
    let zoomed = render(&mut h, &zoom, "staged_uv_zoom");
    let fresh_zoom = Frame { view_id: 4, ..zoom };
    assert!(zoomed.px != uv_before.px, "zooming updates the UV viewport");
    assert_same(&zoomed, &render(&mut h, &fresh_zoom, "fresh_uv_zoom"), "the zoomed view draws the uploaded material");
    let fresh_view = Frame { view_id: 3, ..scene.clone() };
    let detail = render(&mut h, &fresh_view, "fresh_detail");
    assert!(detail.px != overview.px, "the new material is visible in a fresh scene");

    h.renderer.upload_display_tiles(&h.device, &h.queue, &[], 0, false);
    assert_same(&render(&mut h, &scene, "published_detail"), &detail, "releasing the last batch publishes every band");

    h.renderer.upload_display_tiles(&h.device, &h.queue, &tiles[..1], 0, true);
    fill(&mut h, &[1], DisplayKind::BaseColor, &[10, 240, 20, 255]);
    h.renderer.upload_display_tiles(&h.device, &h.queue, &tiles[1..2], 0, true);
    assert!(render(&mut h, &scene, "edited_other_material").px != detail.px, "an independent edit interrupts the hold");
}

#[test]
fn a_large_background_upload_shows_detail_before_the_last_batch() {
    let Some((mut h, frame)) = setup() else { return };
    let scene = Frame { size: [64, 64], ..shaded(&frame, |s| s.view_mode = 1) };
    let overview = render(&mut h, &scene, "large_transfer_overview");
    let tiles = solid_base_tiles([0, 110, 230, 255]);

    // Model an unfinished 4K transfer using the smaller texture and present each batch as the UI does
    let map_tiles = (4096 / texturecraft_texel::TILE).pow(2) as usize;
    let showed_progress = (0..map_tiles / tiles.len()).any(|_| {
        h.renderer.upload_display_tiles(&h.device, &h.queue, &tiles, 0, true);
        render(&mut h, &scene, "large_transfer_progress").px != overview.px
    });

    assert!(showed_progress, "a large transfer exposes detail while it is still in progress");
}

// ---- Extra lobes (clear coat, sheen, anisotropy, subsurface scattering) -----------------------

/// Fill a display texture of texture sets `sets` (256², see `setup`) with one texel.
fn fill(h: &mut Headless, sets: &[usize], kind: DisplayKind, texel: &[u8]) {
    fill_res(h, 256, sets, kind, texel);
}

fn fill_res(h: &mut Headless, res: u32, sets: &[usize], kind: DisplayKind, texel: &[u8]) {
    let bytes = texel.repeat(64 * 64);
    let n = res / 64;
    for &ts in sets {
        for (tx, ty) in (0..n * n).map(|i| (i % n, i / n)) {
            h.renderer.upload_tile(&h.device, &h.queue, ts, kind, tx, ty, &bytes);
        }
    }
}

/// Pixels showing texture sets `sets`: those a change of their base color reaches. Leaves the
/// base color at its default.
fn mesh_mask(h: &mut Headless, frame: &Frame, sets: &[usize]) -> Vec<bool> {
    fill(h, sets, DisplayKind::BaseColor, &[255, 0, 0, 255]);
    let a = render(h, frame, "mask_red");
    fill(h, sets, DisplayKind::BaseColor, &[0, 255, 0, 255]);
    let b = render(h, frame, "mask_green");
    fill(h, sets, DisplayKind::BaseColor, &DisplayKind::BaseColor.default_texel());
    a.px.chunks(4).zip(b.px.chunks(4)).map(|(x, y)| x != y).collect()
}

/// Mean of `f(x, y)` over the pixels in `region`.
fn region_mean(region: &[bool], f: impl Fn(u32, u32) -> f32) -> f32 {
    let (mut sum, mut n) = (0.0, 0.0);
    for (i, _) in region.iter().enumerate().filter(|(_, r)| **r) {
        sum += f(i as u32 % 480, i as u32 / 480);
        n += 1.0;
    }
    sum / f32::max(n, 1.0)
}

/// Mesh pixels within `r` pixels of the silhouette (`near`), or farther from it.
fn rim(mask: &[bool], r: usize, near: bool) -> Vec<bool> {
    let (w, h) = (480, mask.len() / 480);
    let edge = |x: usize, y: usize| (y.saturating_sub(r)..(y + r + 1).min(h)).any(|yy| (x.saturating_sub(r)..(x + r + 1).min(w)).any(|xx| !mask[yy * w + xx]));
    (0..mask.len()).map(|i| mask[i] && edge(i % w, i / w) == near).collect()
}

/// Σ|∂luma/∂y| / Σ|∂luma/∂x| inside `mask`: above 1 where the shading streaks sideways.
fn gradient_ratio(img: &Img, mask: &[bool]) -> f32 {
    let (mut gx, mut gy) = (0.0, 0.0);
    for y in 0..359 {
        for x in 0..479 {
            let at = |dx: u32, dy: u32| mask[((y + dy) * 480 + x + dx) as usize];
            if at(0, 0) && at(1, 0) && at(0, 1) {
                gx += (img.luma(x + 1, y) - img.luma(x, y)).abs();
                gy += (img.luma(x, y + 1) - img.luma(x, y)).abs();
            }
        }
    }
    gy / f32::max(gx, 1e-3)
}

#[test]
fn lobe_channels_at_their_defaults_change_nothing() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let base = render(&mut h, &lit, "lobes_absent");
    // Paint every lobe, then go back to the defaults: full-size textures shade like the placeholders.
    fill(&mut h, &[0, 1], DisplayKind::Lobes, &[255, 200, 255, 90]);
    fill(&mut h, &[0, 1], DisplayKind::Sheen, &[255, 0, 0, 255]);
    fill(&mut h, &[0, 1], DisplayKind::Emissive, &[0, 0, 0, 255]);
    fill(&mut h, &[0, 1], DisplayKind::Extra, &[255, 0, 255, 0]);
    assert_ne!(render(&mut h, &lit, "lobes_painted").px, base.px);
    for k in [DisplayKind::Lobes, DisplayKind::Sheen, DisplayKind::Emissive, DisplayKind::Extra] {
        fill(&mut h, &[0, 1], k, &k.default_texel());
    }
    assert_same(&render(&mut h, &lit, "lobes_defaults"), &base, "default lobes change nothing");
}

#[test]
fn clear_coat_adds_a_sharp_highlight_over_a_rough_base() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let mask = mesh_mask(&mut h, &lit, &[0, 1]);
    fill(&mut h, &[0, 1], DisplayKind::Orm, &[255, 255, 0, 128]);
    let rough = render(&mut h, &lit, "coat_off");
    fill(&mut h, &[0, 1], DisplayKind::Lobes, &[255, 13, 0, 0]);
    let coated = render(&mut h, &lit, "coat_on");
    let peak = |img: &Img| (0..mask.len()).filter(|i| mask[*i]).map(|i| img.luma(i as u32 % 480, i as u32 / 480)).fold(0.0, f32::max);
    let (p0, p1) = (peak(&rough), peak(&coated));
    assert!(p1 > p0 + 25.0, "the coat adds a highlight: peak {p0} -> {p1}");
    // Elsewhere a thin layer of reflection replaces a little of the base.
    let (m0, m1) = (region_mean(&mask, |x, y| rough.luma(x, y)), region_mean(&mask, |x, y| coated.luma(x, y)));
    assert!((m1 - m0).abs() < 15.0, "mean {m0} -> {m1}");
}

#[test]
fn sheen_brightens_grazing_angles() {
    let Some((mut h, frame)) = setup() else { return };
    let mask = mesh_mask(&mut h, &frame, &[0, 1]);
    fill(&mut h, &[0, 1], DisplayKind::BaseColor, &[30, 30, 30, 255]);
    let plain = render(&mut h, &frame, "sheen_off");
    fill(&mut h, &[0, 1], DisplayKind::Sheen, &[255, 255, 255, 255]);
    let velvet = render(&mut h, &frame, "sheen_on");
    let gain = |region: &[bool]| region_mean(region, |x, y| velvet.luma(x, y) - plain.luma(x, y));
    let (g_edge, g_inner) = (gain(&rim(&mask, 4, true)), gain(&rim(&mask, 25, false)));

    // Require a visible rim advantage without depending on a precise adapter-specific ratio
    assert!(g_edge > 10.0 && g_edge > g_inner + 5.0, "rim +{g_edge}, facing +{g_inner}");
}

#[test]
fn anisotropy_stretches_highlights_along_the_tangent() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let ball = mesh_mask(&mut h, &lit, &[0]);
    // A smooth metal ball.
    fill(&mut h, &[0], DisplayKind::Orm, &[255, 90, 255, 128]);
    let iso = gradient_ratio(&render(&mut h, &lit, "aniso_off"), &ball);
    fill(&mut h, &[0], DisplayKind::Lobes, &[0, 25, 255, 0]);
    let along_u = gradient_ratio(&render(&mut h, &lit, "aniso_along_u"), &ball);
    fill(&mut h, &[0], DisplayKind::Lobes, &[0, 25, 255, 128]);
    let along_v = gradient_ratio(&render(&mut h, &lit, "aniso_along_v"), &ball);
    // The tangent (+u) runs around the ball, across the screen: angle 0 streaks the reflections
    // sideways, a quarter turn (angle 0.5) up and down.
    assert!(along_u > 1.15 * iso && along_v < 0.6 * iso, "vertical/horizontal gradients: isotropic {iso}, angle 0 {along_u}, angle 0.5 {along_v}");
}

#[test]
fn subsurface_scattering_softens_the_terminator() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let mask = mesh_mask(&mut h, &lit, &[0, 1]);
    fill(&mut h, &[0, 1], DisplayKind::BaseColor, &[230, 230, 230, 255]);
    let lambert = render(&mut h, &lit, "sss_off");
    fill(&mut h, &[0, 1], DisplayKind::Emissive, &[0, 0, 0, 255]);
    let skin = render(&mut h, &lit, "sss_on");
    // Quartiles of the Lambert shading: the shadowed side brightens and warms, contrast drops.
    let luma_of = |i: usize| lambert.luma(i as u32 % 480, i as u32 / 480);
    let mut lumas: Vec<f32> = (0..mask.len()).filter(|i| mask[*i]).map(luma_of).collect();
    lumas.sort_by(f32::total_cmp);
    let (q1, q3) = (lumas[lumas.len() / 4], lumas[lumas.len() * 3 / 4]);
    let dark: Vec<bool> = (0..mask.len()).map(|i| mask[i] && luma_of(i) <= q1).collect();
    let bright: Vec<bool> = (0..mask.len()).map(|i| mask[i] && luma_of(i) >= q3).collect();
    let luma = |img: &Img, region: &[bool]| region_mean(region, |x, y| img.luma(x, y));
    let warm = |img: &Img| region_mean(&dark, |x, y| img.at(x, y)[0] as f32 - img.at(x, y)[2] as f32);
    assert!(luma(&skin, &dark) > luma(&lambert, &dark) + 3.0, "shadow side {} -> {}", luma(&lambert, &dark), luma(&skin, &dark));
    assert!(luma(&skin, &bright) - luma(&skin, &dark) < luma(&lambert, &bright) - luma(&lambert, &dark), "contrast drops");
    assert!(warm(&skin) > warm(&lambert) + 2.0, "the scatter color tints the falloff ({} -> {})", warm(&lambert), warm(&skin));
}

// ---- Transmission, coat normal, depth of field, subsurface blur --------------------------------

/// A base color checker (8-texel squares) on both sets, for detail to blur.
fn checker(h: &mut Headless) {
    for ts in 0..2 {
        for (tx, ty) in (0..16).map(|i| (i % 4, i / 4)) {
            let bytes: Vec<u8> =
                (0..64 * 64).flat_map(|i| if ((i % 64) / 8 + (i / 64) / 8) % 2 == 0 { [230, 230, 230, 255] } else { [20, 20, 20, 255] }).collect();
            h.renderer.upload_tile(&h.device, &h.queue, ts, DisplayKind::BaseColor, tx, ty, &bytes);
        }
    }
}

/// Σ|∂luma/∂x| over `mask`: how much detail the image shows there.
fn detail(img: &Img, mask: &[bool]) -> f32 {
    (0..mask.len())
        .filter(|i| mask[*i] && i % 480 < 479 && mask[i + 1])
        .map(|i| (img.luma(i as u32 % 480 + 1, i as u32 / 480) - img.luma(i as u32 % 480, i as u32 / 480)).abs())
        .sum()
}

/// Mean |luma difference| over a square of side 2r around (x, y).
fn patch_diff(a: &Img, b: &Img, (x, y): (u32, u32), r: u32) -> f32 {
    let mut sum = 0.0;
    for yy in y - r..y + r {
        for xx in x - r..x + r {
            sum += (a.luma(xx, yy) - b.luma(xx, yy)).abs();
        }
    }
    sum / (4 * r * r) as f32
}

/// View depth of the mesh under the view's center pixel.
fn center_depth(frame: &Frame) -> f32 {
    let mesh = primitives::material_ball().unwrap();
    let bvh = texturecraft_geom::Bvh::new(&mesh);
    let cam = frame.camera;
    let ray = cam.ray(texturecraft_geom::glam::Vec2::ZERO, frame.size[0] as f32 / frame.size[1] as f32);
    let hit = bvh.closest(ray.origin, ray.dir, f32::MAX).expect("the ball is in the middle");
    (ray.origin + ray.dir * hit.t - cam.eye()).dot(cam.forward())
}

#[test]
fn depth_of_field_blurs_away_from_the_focus_plane() {
    let Some((mut h, frame)) = setup() else { return };
    let mask = mesh_mask(&mut h, &frame, &[0, 1]);
    checker(&mut h);
    let sharp = render(&mut h, &frame, "dof_off");
    let dof = |focus: f32, aperture: f32| shaded(&frame, |s| s.dof = Some([focus, aperture]));
    assert_same(&render(&mut h, &dof(0.0, 0.0), "dof_pinhole"), &sharp, "a pinhole lens changes nothing");
    let z = center_depth(&frame);
    let focused = render(&mut h, &dof(z, 0.15), "dof_focused");
    let center = (frame.size[0] / 2, frame.size[1] / 2);
    assert!(patch_diff(&focused, &sharp, center, 5) < 3.0, "the focus plane stays sharp: {}", patch_diff(&focused, &sharp, center, 5));
    let far = render(&mut h, &dof(z * 10.0, 0.3), "dof_far_focus");
    let (d_sharp, d_far) = (detail(&sharp, &mask), detail(&far, &mask));
    assert!(d_far < 0.5 * d_sharp, "out of focus, the checker blurs: detail {d_sharp} -> {d_far}");
    assert!(patch_diff(&far, &sharp, center, 5) > 5.0);
    // Focused on the ball, it keeps more of its detail than focused far behind it.
    assert!(detail(&focused, &mask) > d_far);
    // Idle accumulation averages frames with the sampling spiral turned each time.
    let taa = shaded(&dof(z * 10.0, 0.3), |s| s.taa = true);
    assert_eq!(render(&mut h, &taa, "dof_taa_first").px, far.px, "the first sample is the plain frame");
    for _ in 1..TAA_SAMPLES {
        render(&mut h, &taa, "dof_taa_sample");
    }
    assert!(!h.renderer.accumulating(1));
    assert_ne!(render(&mut h, &taa, "dof_taa_converged").px, far.px);
}

#[test]
fn subsurface_blur_spreads_only_scattering_light() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let mask = mesh_mask(&mut h, &lit, &[0, 1]);
    checker(&mut h);
    let plain = render(&mut h, &lit, "sss_blur_off");
    let blur = shaded(&lit, |s| s.sss_blur = Some([0.06, 0.024, 0.015]));
    assert_same(&render(&mut h, &blur, "sss_blur_no_weight"), &plain, "nothing scatters without the scattering weight");
    fill(&mut h, &[0, 1], DisplayKind::Emissive, &[0, 0, 0, 255]);
    let wrap = render(&mut h, &lit, "sss_wrap_only");
    let blurred = render(&mut h, &blur, "sss_blur_on");
    let (d0, d1) = (detail(&wrap, &mask), detail(&blurred, &mask));
    assert!(d1 < 0.85 * d0, "the scattering light blurs the checker: detail {d0} -> {d1}");
    // On a plain color the blur only moves light around the smooth shading (the checker's mean
    // display value rises: averaging happens before the sRGB curve).
    fill(&mut h, &[0, 1], DisplayKind::BaseColor, &[150, 150, 150, 255]);
    let mean = |img: &Img| region_mean(&mask, |x, y| img.luma(x, y));
    let (m0, m1) = (mean(&render(&mut h, &lit, "sss_plain_wrap")), mean(&render(&mut h, &blur, "sss_plain_blur")));
    assert!((m1 - m0).abs() < 2.0, "the blur moves light, it adds none: {m0} -> {m1}");
}

#[test]
fn the_hover_tint_covers_the_blurred_scattering_light_too() {
    let Some((mut h, frame)) = setup() else { return };

    // Read coverage in the flat base-color view so lighting cannot hide a set at its edge
    let base_color_view = shaded(&frame, |shade| shade.view_mode = 1);
    let hovered_set_mask = mesh_mask(&mut h, &base_color_view, &[0]);
    let neighbour_mask = mesh_mask(&mut h, &base_color_view, &[1]);
    let lit = shaded(&frame, |s| s.light = LIGHT);
    fill(&mut h, &[0, 1], DisplayKind::BaseColor, &[150, 150, 150, 255]);
    fill(&mut h, &[0, 1], DisplayKind::Emissive, &[0, 0, 0, 255]);

    let blur = shaded(&lit, |s| s.sss_blur = Some([0.06, 0.024, 0.015]));
    let hover = |frame: &Frame| shaded(frame, |s| s.set_hover = Some(texturecraft_render::SetHighlight { set: 0, color: [1.0, 0.5, 0.0] }));
    let mean = |img: &Img| region_mean(&hovered_set_mask, |x, y| img.luma(x, y));
    let plain = mean(&render(&mut h, &lit, "hover_sss_plain"));
    let blurred = mean(&render(&mut h, &blur, "hover_sss_blur"));
    let hovered_blur = mean(&render(&mut h, &hover(&blur), "hover_sss_blur_hovered"));
    let hovered_plain = mean(&render(&mut h, &hover(&lit), "hover_sss_plain_hovered"));

    assert!(hovered_plain != plain, "the hover tint changes the set");

    // Hover must dim the light restored by the blur along with the rest of the material
    assert!(
        ((hovered_blur - hovered_plain) - (blurred - plain)).abs() < 1.0,
        "the blur changes the plain set by {} and the hovered set by {}",
        blurred - plain,
        hovered_blur - hovered_plain
    );

    // Use a wide blur so scattering light crosses the boundary between the two sets
    let wide = shaded(&lit, |s| s.sss_blur = Some([0.2, 0.08, 0.05]));
    let blurred_img = render(&mut h, &wide, "hover_sss_wide");
    let hovered_blur_img = render(&mut h, &hover(&wide), "hover_sss_wide_hovered");

    // Skip pixels that legitimately include samples of the hovered set after MSAA resolve
    let width = blurred_img.w;
    let mut checked = 0;
    let mut worst_delta = 0.0f32;
    for (index, &neighbour) in neighbour_mask.iter().enumerate() {
        if neighbour && !hovered_set_mask[index] {
            let (x, y) = (index as u32 % width, index as u32 / width);
            let delta = (hovered_blur_img.luma(x, y) - blurred_img.luma(x, y)).abs();
            checked += 1;
            worst_delta = worst_delta.max(delta);
        }
    }

    assert!(checked > 0, "the neighbour has pixels with no coverage from the hovered set");
    assert!(worst_delta <= 1.0, "hovering set 0 changes the neighbouring set by up to {worst_delta} luma across {checked} pixels");
}

/// An environment that is bright only around `dir` (world space, rotation 0).
fn spot_environment(dir: texturecraft_geom::glam::Vec3) -> ImageRes {
    let (w, hh) = (256u32, 128u32);
    let rgba = (0..w * hh)
        .map(|i| {
            let d = texturecraft_render::ibl::dir_of(((i % w) as f32 + 0.5) / w as f32, ((i / w) as f32 + 0.5) / hh as f32);
            if d.dot(dir) > 0.5 { [6.0, 6.0, 6.0, 1.0] } else { [0.02, 0.02, 0.02, 1.0] }
        })
        .collect();
    ImageRes::new(w, hh, rgba, false)
}

#[test]
fn transmission_shows_the_environment_behind_the_surface() {
    let Some((mut h, frame)) = setup() else { return };
    h.renderer.set_environment(&h.device, &h.queue, "resource:behind.hdr", Some(&spot_environment(frame.camera.forward())));
    fill(&mut h, &[0, 1], DisplayKind::BaseColor, &[255, 255, 255, 255]);
    fill(&mut h, &[0, 1], DisplayKind::Orm, &[255, 10, 0, 128]);
    let center = (frame.size[0] / 2, frame.size[1] / 2);
    let opaque = render(&mut h, &frame, "glass_off");
    fill(&mut h, &[0, 1], DisplayKind::Extra, &[128, 128, 255, 0]);
    let glass = render(&mut h, &frame, "glass_on");
    let luma = |img: &Img| img.mean(center.0 - 4, center.1 - 4, center.0 + 4, center.1 + 4);
    assert!(luma(&glass) > luma(&opaque) + 60.0, "the bright environment behind shows through: {} -> {}", luma(&opaque), luma(&glass));
}

#[test]
fn coat_normal_turns_the_coat_reflection() {
    let Some((mut h, frame)) = setup() else { return };
    let lit = shaded(&frame, |s| s.light = LIGHT);
    let mask = mesh_mask(&mut h, &lit, &[0, 1]);
    fill(&mut h, &[0, 1], DisplayKind::Lobes, &[255, 13, 0, 0]);
    let flat = render(&mut h, &lit, "coat_normal_flat");
    fill(&mut h, &[0, 1], DisplayKind::Extra, &[128, 128, 0, 0]);
    assert_same(&render(&mut h, &lit, "coat_normal_default"), &flat, "the flat coat normal changes nothing");
    fill(&mut h, &[0, 1], DisplayKind::Extra, &[230, 128, 0, 0]);
    let tilted = render(&mut h, &lit, "coat_normal_tilted");
    let diff = region_mean(&mask, |x, y| (tilted.luma(x, y) - flat.luma(x, y)).abs());
    assert!(diff > 2.0, "a tilted coat normal moves the coat highlight: {diff}");
}

// ---- Displacement and screen-space refraction --------------------------------------------------

#[test]
fn displacement_moves_the_silhouette_by_the_height_channel() {
    let Some((mut h, frame)) = setup() else { return };
    let disp = shaded(&frame, |s| s.displacement = true);
    // Flat heights: the dense copy draws the same surface (but for a few outline pixels where
    // the split edges cover other MSAA samples).
    let (off, on) = (render(&mut h, &frame, "disp_flat_off"), render(&mut h, &disp, "disp_flat_on"));
    let moved = off.px.chunks(4).zip(on.px.chunks(4)).filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 2)).count();
    assert!(moved < 40, "flat heights leave the surface where it was ({moved} pixels differ)");
    let area = |h: &mut Headless, f: &Frame| mesh_mask(h, f, &[0, 1]).iter().filter(|m| **m).count();
    let base = area(&mut h, &frame);
    upload_height(&mut h, |_, _| [0.5, 0.04, 0.04, 0.04]);
    render(&mut h, &disp, "disp_raised");
    let grown = area(&mut h, &disp);
    assert!(grown > base + base / 50, "raised heights grow the silhouette: {base} -> {grown} pixels");
    upload_height(&mut h, |_, _| [-0.5, 0.04, 0.04, 0.04]);
    render(&mut h, &disp, "disp_lowered");
    let shrunk = area(&mut h, &disp);
    assert!(shrunk + base / 50 < base, "lowered heights shrink it: {base} -> {shrunk} pixels");
    assert_eq!(area(&mut h, &frame), base, "without displacement heights only shade");
    // A checker of heights reaches the shading and the outline.
    upload_height(&mut h, |x, y| [if (x / 16 + y / 16) % 2 == 0 { 0.6 } else { -0.6 }, 0.04, 0.04, 0.04]);
    let bumpy = render(&mut h, &shaded(&disp, |s| s.light = LIGHT), "disp_checker");
    assert!(bumpy.mean(200, 100, 280, 180) > 20.0, "lit, finite shading");
}

#[test]
fn refraction_shows_the_scene_behind_transmissive_surfaces() {
    let Some((mut h, frame)) = setup() else { return };
    let refr = shaded(&frame, |s| s.refraction = true);
    // The ball away from its outline (outline pixels mix in the pedestal behind them).
    let ball = rim(&mesh_mask(&mut h, &frame, &[0]), 2, false);
    assert_same(&render(&mut h, &refr, "refr_opaque"), &render(&mut h, &frame, "refr_opaque_off"), "without transmission nothing changes");
    // A clear glass ball (set 0) on its pedestal (set 1), painted red, then green.
    fill(&mut h, &[0], DisplayKind::BaseColor, &[255, 255, 255, 255]);
    fill(&mut h, &[0], DisplayKind::Orm, &[255, 10, 0, 128]);
    fill(&mut h, &[0], DisplayKind::Extra, &[128, 128, 255, 0]);
    let seen = |h: &mut Headless, f: &Frame, name: &str| {
        fill(h, &[1], DisplayKind::BaseColor, &[255, 0, 0, 255]);
        let red = render(h, f, &format!("{name}_red"));
        fill(h, &[1], DisplayKind::BaseColor, &[0, 255, 0, 255]);
        let green = render(h, f, &format!("{name}_green"));
        (0..ball.len()).filter(|i| ball[*i] && red.at(*i as u32 % 480, *i as u32 / 480) != green.at(*i as u32 % 480, *i as u32 / 480)).count()
    };
    let env_only = seen(&mut h, &frame, "refr_env");
    let total = ball.iter().filter(|b| **b).count();

    // Software adapters can leave a few changed pixels inside the inset mask
    assert!(env_only < total / 100, "without scene refraction, pedestal color reaches {env_only} of {total} ball pixels");

    let through = seen(&mut h, &refr, "refr_scene");
    println!("refraction: the pedestal shows through {through} of {total} ball pixels");
    assert!(through > total / 20, "the pedestal shows through the glass: {through} of {total} pixels");
    // Rough glass blurs what it shows: fewer sharp edges across the ball.
    fill(&mut h, &[1], DisplayKind::BaseColor, &[255, 0, 0, 255]);
    checker(&mut h);
    fill(&mut h, &[0], DisplayKind::BaseColor, &[255, 255, 255, 255]);
    let clear = render(&mut h, &refr, "refr_clear_checker");
    fill(&mut h, &[0], DisplayKind::Orm, &[255, 200, 0, 128]);
    let frosted = render(&mut h, &refr, "refr_frosted_checker");
    assert!(detail(&frosted, &ball) < detail(&clear, &ball), "frosted glass blurs the scene behind");
}

/// Kinds in [`DisplayKind::ALL`] order with each set's display texture widths, then the aux width.
fn widths(h: &Headless) -> Vec<Vec<u32>> {
    h.renderer.display_textures().iter().map(|s| s.iter().map(|t| t.width()).collect()).collect()
}

#[test]
fn texture_sets_take_no_gpu_memory_until_painted() {
    // Full-size placeholders for every material exhausted a 4 GB GPU
    let Some((mut h, _)) = setup() else { return };
    let sets: Vec<((u32, u32), usize)> = (0..40).map(|m| ((2048, 2048), m)).collect();
    h.renderer.set_texture_sets(&h.device, &h.queue, &sets, 40);
    assert!(widths(&h).iter().flatten().all(|w| *w == 1), "every display texture starts as a 1×1 placeholder");
    assert!((0..40).all(|ts| h.renderer.aux_extent(ts) == Some((1, 1))), "so does every aux texture");

    // Only the first non-neutral tile needs storage for its map
    let kind = DisplayKind::BaseColor;
    let neutral = kind.default_texel().repeat(64 * 64);
    h.renderer.upload_tile(&h.device, &h.queue, 3, kind, 0, 0, &neutral);
    assert_eq!(widths(&h)[3][0], 1);
    h.renderer.upload_tile(&h.device, &h.queue, 3, kind, 0, 0, &[200, 30, 30, 255].repeat(64 * 64));
    let w = widths(&h);
    assert_eq!(w[3][0], 2048, "the painted kind is full size");
    assert!(w[3][1..].iter().all(|w| *w == 1) && w[2].iter().all(|w| *w == 1), "nothing else was allocated");

    // Allocate the auxiliary texture at its own resolution on first use
    h.renderer.upload_aux(&h.device, &h.queue, 3, (512, 512), &[0; 512 * 512 * 4]);
    assert_eq!(h.renderer.aux_extent(3), Some((1, 1)), "a wrong aux size is ignored");
    h.renderer.upload_aux(&h.device, &h.queue, 3, (2048, 2048), &[90; 2048 * 2048 * 4]);
    assert_eq!(h.renderer.aux_extent(3), Some((2048, 2048)));
    assert!(h.renderer.take_memory_failures().is_empty());
}

#[test]
fn painted_placeholders_render_like_full_textures() {
    // A set painted in one kind renders that paint whether the other kinds are placeholders.
    let Some((mut h, frame)) = setup() else { return };
    let before = render(&mut h, &frame, "placeholders");
    fill(&mut h, &[0, 1], DisplayKind::BaseColor, &[220, 40, 40, 255]);
    let red = render(&mut h, &frame, "painted_base_color");
    let (w, hgt) = (frame.size[0], frame.size[1]);
    let [r0, g0, _] = before.at(w / 2, hgt / 2);
    let [r1, g1, _] = red.at(w / 2, hgt / 2);
    assert!(r1 > r0 && g1 < g0, "the painted base color shows: {:?} → {:?}", before.at(w / 2, hgt / 2), red.at(w / 2, hgt / 2));
}

#[test]
fn signed_half_float_normal_tiles_change_shading() {
    let Some((mut headless, frame)) = setup() else { return };
    let flat = render(&mut headless, &frame, "flat_main_normal");
    let tilted_normal: Vec<u8> = [0.8, 0.0, 0.6, 0.5].into_iter().flat_map(|value| half::f16::from_f32(value).to_le_bytes()).collect();

    fill(&mut headless, &[0, 1], DisplayKind::Normal, &tilted_normal);
    let tilted = render(&mut headless, &frame, "tilted_main_normal");

    let (flat_pixels, _) = flat.px.as_chunks::<4>();
    let (tilted_pixels, _) = tilted.px.as_chunks::<4>();
    let changed_pixels = flat_pixels.iter().zip(tilted_pixels).filter(|(before, after)| before != after).count();
    assert!(changed_pixels > 100, "the signed normal should change the material highlight: {changed_pixels} pixels");
}

#[test]
fn prepacked_viewport_tiles_match_full_tiles_after_device_downscaling() {
    let Some((mut h, frame)) = setup() else { return };
    h.renderer.set_display_shift(2);
    h.renderer.set_texture_sets(&h.device, &h.queue, &[((80, 96), 0)], 2);
    let mut uv = Frame { kind: ViewKind::Uv { ts: 0, zoom: 1.0, pan: [0.0, 0.0], rotation: 0.0 }, ..frame };
    uv.shade.view_mode = 1;
    uv.shade.channel = 0;
    let neutral = render(&mut h, &uv, "before_packed_tiles");
    let full: Vec<u8> = (0..64u8).flat_map(|y| (0..64u8).flat_map(move |x| [4 * x, 4 * y, 244, 255])).collect();
    let packed: Vec<_> =
        full.as_chunks::<{ 64 * 4 }>().0.iter().step_by(2).flat_map(|row| row.as_chunks::<4>().0.iter().step_by(2).flatten().copied()).collect();
    for y in 0..2 {
        for x in 0..2 {
            h.renderer.upload_tile(&h.device, &h.queue, 0, DisplayKind::BaseColor, x, y, &full);
        }
    }
    let reference = render(&mut h, &uv, "full_tiles_downscaled");
    assert_ne!(reference.px, neutral.px);

    // Recreate the texture so missing writes cannot reuse the reference pixels
    h.renderer.set_texture_sets(&h.device, &h.queue, &[], 2);
    h.renderer.set_texture_sets(&h.device, &h.queue, &[((80, 96), 0)], 2);
    for y in 0..2 {
        for x in 0..2 {
            h.renderer.upload_display_tile(&h.device, &h.queue, 0, DisplayKind::BaseColor, x, y, &packed, 1);
        }
    }
    assert_same(&render(&mut h, &uv, "packed_tiles_downscaled"), &reference, "packed tiles and clipped edges");
}
