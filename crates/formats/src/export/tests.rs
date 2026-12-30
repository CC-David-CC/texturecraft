use std::io::Cursor;

use image::{DynamicImage, GenericImageView, ImageFormat};
use texturecraft_core::{ChannelFormat, Project, TextureSet, UvPaddingMode};
use texturecraft_texel::{to_u16, to_u16_signed};

use super::*;
use crate::presets::{builtin_preset, builtin_presets, preset_from_json, preset_to_json};

const RES: u32 = 64;

struct Fx {
    project: Project,
    comp: Composite,
    baked: BakedMaps,
    coverage: Vec<bool>,
}

impl Fx {
    fn new(channels: &[Channel]) -> Fx {
        let mut project = Project::new("My Project", "builtin:sphere");
        let mut ts = TextureSet::new("Body Set", 0, RES);
        ts.channels = channels.iter().map(|c| (*c, ChannelFormat::default_for(*c))).collect();
        project.texture_sets.push(ts);
        let mut fx = Fx { project, comp: Composite::new(channels, RES), baked: BakedMaps::default(), coverage: vec![true; (RES * RES) as usize] };
        for y in 0..RES {
            for x in 0..RES {
                fx.set(Channel::BaseColor, x, y, [x as f32 / 63.0, y as f32 / 63.0, 0.2]);
                fx.set(Channel::Roughness, x, y, [0.25; 3]);
                fx.set(Channel::Metallic, x, y, [0.75; 3]);
                fx.set(Channel::Normal, x, y, [0.5, 0.5, 1.0]);
                fx.set(Channel::Height, x, y, [0.0; 3]);
            }
        }
        fx
    }

    fn set(&mut self, c: Channel, x: u32, y: u32, v: [f32; 3]) {
        let Some(img) = self.comp.channels.get_mut(&c) else { return };
        let vals: Vec<u16> = v.iter().take(c.components()).map(|v| if c.kind() == ChannelKind::Signed { to_u16_signed(*v) } else { to_u16(*v) }).collect();
        img.set(x, y, &vals);
    }

    fn set_all(&mut self, c: Channel, f: impl Fn(u32, u32) -> [f32; 3]) {
        for y in 0..RES {
            for x in 0..RES {
                self.set(c, x, y, f(x, y));
            }
        }
    }

    fn input(&self) -> ExportInput<'_> {
        ExportInput { project: &self.project, ts: 0, composite: &self.comp, baked: &self.baked, coverage: &self.coverage, seams: None, mesh_name: "sphere" }
    }

    fn render(&self, opts: &ExportOptions) -> Vec<ExportedFile> {
        render_maps(&self.input(), opts).unwrap()
    }

    fn render_preset(&self, name: &str) -> Vec<ExportedFile> {
        self.render(&ExportOptions::new(builtin_preset(name).unwrap()))
    }
}

fn find<'a>(files: &'a [ExportedFile], suffix: &str) -> &'a ExportedFile {
    files.iter().find(|f| f.name.contains(suffix)).unwrap_or_else(|| panic!("no {suffix} in {:?}", files.iter().map(|f| &f.name).collect::<Vec<_>>()))
}

fn decode(f: &ExportedFile) -> DynamicImage {
    let ext = f.name.rsplit('.').next().unwrap();
    image::load_from_memory_with_format(&f.bytes, ImageFormat::from_extension(ext).unwrap()).unwrap()
}

fn default_channels() -> Vec<Channel> {
    Channel::DEFAULT_SET.to_vec()
}

#[test]
fn gltf_png_matches_the_composite() {
    let fx = Fx::new(&default_channels());
    let files = fx.render_preset("glTF PBR Metal Roughness");
    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["sphere_Body_Set_BaseColor.png", "sphere_Body_Set_OcclusionRoughnessMetallic.png", "sphere_Body_Set_Normal.png"]);
    let base = decode(&files[0]);
    assert_eq!(base.color(), image::ColorType::Rgb8, "no opacity channel → no alpha");
    for (x, y) in [(0, 0), (10, 40), (63, 63), (32, 7)] {
        let v = fx.comp.value(Channel::BaseColor, x, y);
        let px = base.get_pixel(x, y);
        for k in 0..3 {
            let want = linear_to_srgb(v[k]) * 255.0;
            assert!((px[k] as f32 - want).abs() <= 1.0, "base ({x},{y})[{k}] {} vs {want}", px[k]);
        }
    }
    let orm = decode(&files[1]).get_pixel(5, 5);
    assert_eq!(orm[0], 255, "no AO anywhere → white");
    assert!((orm[1] as i32 - 64).abs() <= 1 && (orm[2] as i32 - 191).abs() <= 1, "{orm:?}");
    let n = decode(&files[2]).get_pixel(5, 5);
    assert!((n[0] as i32 - 128).abs() <= 1 && (n[1] as i32 - 128).abs() <= 1 && n[2] == 255, "{n:?}");
    // Emissive appears only when the set has the channel.
    let mut channels = default_channels();
    channels.push(Channel::Emissive);
    let fx = Fx::new(&channels);
    assert!(fx.render_preset("glTF PBR Metal Roughness").iter().any(|f| f.name.ends_with("_Emissive.png")));
}

#[test]
fn exr_values_are_linear() {
    let fx = Fx::new(&default_channels());
    for (depth, tol) in [(32u8, 1e-4f32), (16, 2e-3)] {
        let mut opts = ExportOptions::new(builtin_preset("glTF PBR Metal Roughness").unwrap());
        opts.format_override = Some(FileFormat::Exr);
        opts.bit_depth_override = Some(depth);
        let files = fx.render(&opts);
        let base = find(&files, "_BaseColor.exr");
        let img = decode(base).to_rgb32f();
        for (x, y) in [(0, 0), (10, 40), (63, 63)] {
            let v = fx.comp.value(Channel::BaseColor, x, y);
            let px = img.get_pixel(x, y);
            for k in 0..3 {
                assert!((px[k] - v[k]).abs() <= tol.max(v[k] * tol), "depth {depth} ({x},{y})[{k}]: {} vs {}", px[k], v[k]);
            }
        }
    }
    // A single-channel map is written as a luminance (Y) EXR.
    let mut opts = ExportOptions::new(builtin_preset("Separate maps").unwrap());
    opts.format_override = Some(FileFormat::Exr);
    let files = fx.render(&opts);
    let rough = find(&files, "_roughness.exr");
    use exr::prelude::{ReadChannels, ReadLayers};
    let img = exr::prelude::read()
        .no_deep_data()
        .largest_resolution_level()
        .all_channels()
        .first_valid_layer()
        .all_attributes()
        .from_buffered(std::io::Cursor::new(&rough.bytes))
        .unwrap();
    let ch = &img.layer_data.channel_data.list;
    assert_eq!(ch.len(), 1);
    assert_eq!(ch[0].name.to_string(), "Y");
    assert!((ch[0].sample_data.value_by_flat_index(100).to_f32() - 0.25).abs() < 1e-3);
}

#[test]
fn exr_exports_luminance_and_alpha_at_both_depths() {
    use exr::prelude::{FlatSamples, ReadChannels, ReadLayers};

    let mut fx = Fx::new(&[Channel::Roughness]);
    fx.set_all(Channel::Roughness, |_, _| [1.0; 3]);
    let mut preset = builtin_preset("Separate maps").unwrap();
    preset.maps = vec![MapSpec {
        file: "luminance_alpha".into(),
        format: FileFormat::Exr,
        bit_depth: 16,
        channels: vec![(Dest::L, SourceRef::Channel { channel: Channel::Roughness, component: 0 }), (Dest::A, SourceRef::Constant(0.75))],
        inverted: Vec::new(),
    }];
    let mut opts = ExportOptions::new(preset);

    for depth in [16, 32] {
        opts.bit_depth_override = Some(depth);
        let files = fx.render(&opts);
        assert_eq!(files.len(), 1);
        let image = exr::prelude::read()
            .no_deep_data()
            .largest_resolution_level()
            .all_channels()
            .first_valid_layer()
            .all_attributes()
            .from_buffered(Cursor::new(&files[0].bytes))
            .unwrap();
        let layer = image.layer_data;
        assert_eq!((layer.size.0, layer.size.1), (RES as usize, RES as usize));
        assert_eq!(layer.channel_data.list.len(), 2);

        for (name, value) in [("Y", 1.0), ("A", 0.75)] {
            let channel = layer.channel_data.list.iter().find(|channel| channel.name.eq(name)).unwrap_or_else(|| panic!("missing EXR channel {name}"));
            let samples = &channel.sample_data;
            assert!(matches!((depth, samples), (16, FlatSamples::F16(_)) | (32, FlatSamples::F32(_))), "{depth}-bit {name} sample type");
            assert_eq!(samples.len(), (RES * RES) as usize);
            assert!(samples.values_as_f32().all(|sample| sample == value), "{depth}-bit {name} samples");
        }
    }
}

#[test]
fn directx_flips_green() {
    let mut fx = Fx::new(&default_channels());
    let n = Vec3::new(0.3, 0.4, 0.0);
    let n = Vec3::new(n.x, n.y, (1.0 - n.length_squared()).sqrt());
    fx.set_all(Channel::Normal, |_, _| (n * 0.5 + Vec3::splat(0.5)).to_array());
    let gl = decode(find(&fx.render_preset("glTF PBR Metal Roughness"), "_Normal.png")).to_rgb8();
    let dx = decode(find(&fx.render_preset("Unreal Engine (Packed)"), "_Normal.png")).to_rgb8();
    let (a, b) = (gl.get_pixel(9, 9), dx.get_pixel(9, 9));
    assert!((a[0] as i32 - ((n.x * 0.5 + 0.5) * 255.0).round() as i32).abs() <= 1);
    assert!((a[1] as i32 - ((n.y * 0.5 + 0.5) * 255.0).round() as i32).abs() <= 1, "{a:?}");
    assert_eq!(a[0], b[0]);
    assert!((a[1] as i32 + b[1] as i32 - 255).abs() <= 1, "{a:?} vs {b:?}");
    assert_eq!(a[2], b[2]);
    // The normal-format override applies to every normal output.
    let mut opts = ExportOptions::new(builtin_preset("glTF PBR Metal Roughness").unwrap());
    opts.normal_format = Some(NormalFormat::DirectX);
    assert_eq!(decode(find(&fx.render(&opts), "_Normal.png")).to_rgb8(), dx);
}

#[test]
fn height_becomes_normal_detail() {
    let mut fx = Fx::new(&[Channel::BaseColor, Channel::Height]);
    // Height rises to the right and down the image.
    fx.set_all(Channel::Height, |x, y| [(x as f32 + y as f32) / 160.0; 3]);
    fx.project.texture_sets[0].height_strength = 8.0;
    let files = fx.render_preset("Separate maps");
    let n = decode(find(&files, "_normal.png")).to_rgb8();
    let p = n.get_pixel(30, 30);
    assert!(p[0] < 120, "slope up to the right tilts the normal left: {p:?}");
    assert!(p[1] > 136, "slope up toward the image bottom tilts an OpenGL normal up: {p:?}");
    let h = decode(find(&files, "_height.png"));
    assert_eq!(h.color(), image::ColorType::L16);
    let v = h.to_luma16().get_pixel(30, 30)[0] as f32 / 65535.0;
    assert!((v - (60.0 / 160.0 * 0.5 + 0.5)).abs() < 1e-3, "height is stored as h·0.5+0.5: {v}");
    fx.project.texture_sets[0].height_strength = 0.0;
    let flat = decode(find(&fx.render_preset("Separate maps"), "_normal.png")).to_rgb8();
    assert_eq!(flat.get_pixel(30, 30).0, [128, 128, 255]);
}

#[test]
fn height_to_normal_method_smooth_reaches_the_diagonal_neighbours() {
    let mut fx = Fx::new(&[Channel::BaseColor, Channel::Height]);
    fx.set(Channel::Height, 30, 30, [1.0; 3]);
    let normal_at = |fx: &Fx, x: u32, y: u32| decode(find(&fx.render_preset("Separate maps"), "_normal.png")).to_rgb8().get_pixel(x, y).0;
    let flat = [128, 128, 255];

    assert_eq!(fx.project.texture_sets[0].height_to_normal, texturecraft_core::HeightToNormalMethod::Smooth);
    assert_ne!(normal_at(&fx, 31, 31), flat, "Sobel reads the bump from the diagonal");
    fx.project.texture_sets[0].height_to_normal = texturecraft_core::HeightToNormalMethod::Sharp;
    assert_eq!(normal_at(&fx, 31, 31), flat, "Sharp only reads the neighbours across");
    assert_ne!(normal_at(&fx, 31, 30), flat, "Sharp still tilts beside the bump");
}

#[test]
fn reoriented_normal_mapping_identities() {
    let d = Vec3::new(0.2, -0.3, 0.9).normalize();
    assert!((rnm(Vec3::Z, d) - d).length() < 1e-5);
    assert!((rnm(d, Vec3::Z) - d).length() < 1e-5);
    assert!(rnm(Vec3::new(0.0, 0.0, -1.0), d).is_finite());
}

#[test]
fn ao_mixes_baked_and_channel() {
    let mut channels = default_channels();
    channels.push(Channel::AmbientOcclusion);
    let mut fx = Fx::new(&channels);
    fx.set_all(Channel::AmbientOcclusion, |_, _| [0.5; 3]);
    fx.baked = BakedMaps { resolution: RES, maps: [(BakedMap::AmbientOcclusion, std::sync::Arc::new(vec![0.5; (RES * RES) as usize]))].into() };
    fx.project.texture_sets[0].baked.insert(BakedMap::AmbientOcclusion);
    let orm = decode(find(&fx.render_preset("glTF PBR Metal Roughness"), "Metallic.png")).to_rgb8();
    assert!((orm.get_pixel(3, 3)[0] as i32 - 64).abs() <= 1);
    let mesh_maps = fx.render_preset("Mesh maps");
    assert_eq!(mesh_maps.len(), 1, "only baked maps are exported");
    let ao = decode(&mesh_maps[0]);
    assert_eq!(mesh_maps[0].name, "sphere_Body_Set_ambientOcclusion.png");
    assert_eq!(ao.color(), image::ColorType::L16);
}

#[test]
fn mesh_maps_write_tangent_normals_with_the_green_of_the_project_format() {
    let green = |fx: &Fx, opts: &ExportOptions, name: &str| {
        let files = render_maps(&fx.input(), opts).unwrap();
        decode(find(&files, name)).to_rgb16().get_pixel(3, 3)[1] as i32
    };
    let mut fx = Fx::new(&default_channels());
    let stored = |v: f32| std::sync::Arc::new([0.5, v, 0.5].repeat((RES * RES) as usize));
    fx.baked = BakedMaps { resolution: RES, maps: [(BakedMap::BentNormal, stored(0.25)), (BakedMap::Normal, stored(0.25))].into() };
    fx.project.texture_sets[0].baked.extend([BakedMap::BentNormal, BakedMap::Normal]);
    let opts = ExportOptions::new(builtin_preset("Mesh maps").unwrap());
    let quarter = (0.25f32 * 65535.0).round() as i32;
    let three_quarters = (0.75f32 * 65535.0).round() as i32;
    for name in ["_bentNormal.png", "_normal.png"] {
        assert!((green(&fx, &opts, name) - quarter).abs() <= 1, "{name}: OpenGL project keeps the stored green");
    }
    fx.project.normal_format = NormalFormat::DirectX;
    for name in ["_bentNormal.png", "_normal.png"] {
        assert!((green(&fx, &opts, name) - three_quarters).abs() <= 1, "{name}: DirectX project flips green");
    }
    // The export's own format wins over the project's
    let mut gl = opts.clone();
    gl.normal_format = Some(NormalFormat::OpenGl);
    assert!((green(&fx, &gl, "_bentNormal.png") - quarter).abs() <= 1);
    fx.project.normal_format = NormalFormat::OpenGl;
    let mut dx = opts.clone();
    dx.normal_format = Some(NormalFormat::DirectX);
    assert!((green(&fx, &dx, "_bentNormal.png") - three_quarters).abs() <= 1, "a DirectX export of an OpenGL project flips green");
}

#[test]
fn templates_are_sanitized_and_collisions_suffixed() {
    let fx = Fx::new(&default_channels());
    let rough = |file: &str| MapSpec {
        file: file.into(),
        format: FileFormat::Png,
        bit_depth: 8,
        channels: vec![(Dest::L, SourceRef::Channel { channel: Channel::Roughness, component: 0 })],
        inverted: Vec::new(),
    };
    let preset = ExportPreset {
        name: "t".into(),
        maps: vec![
            rough("$project $textureSet:$channel ($colorSpace)"),
            rough("$project $textureSet:$channel ($colorSpace)"),
            rough("con"),
            rough("A"),
            rough("a"),
            rough("."),
        ],
    };
    let opts = ExportOptions::new(preset);
    let planned = list_outputs(&fx.project, 0, "sphere", &opts).unwrap();
    let names: Vec<&str> = planned.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["My_Project_Body_Set_roughness__linear_.png", "My_Project_Body_Set_roughness__linear__2.png", "_con.png", "A.png", "a_2.png", "texture.png"]
    );
    assert!(planned[0].warnings.is_empty());
    assert_eq!(planned[1].warnings.len(), 1);
    assert_eq!(planned[4].warnings.len(), 1);
    let rendered: Vec<String> = fx.render(&opts).into_iter().map(|f| f.name).collect();
    assert_eq!(rendered, names);
}

#[test]
fn padding_modes() {
    let mut fx = Fx::new(&default_channels());
    fx.coverage = (0..RES * RES).map(|i| i % RES < 32).collect();
    let rough_at = |fx: &Fx, padding: Padding, x: u32| {
        let mut opts = ExportOptions::new(builtin_preset("Separate maps").unwrap());
        opts.padding = padding;
        decode(find(&fx.render(&opts), "_roughness.png")).to_luma8().get_pixel(x, 10)[0]
    };
    assert_eq!(rough_at(&fx, Padding::None, 10), 64);
    assert_eq!(rough_at(&fx, Padding::None, 40), 0);
    assert_eq!(rough_at(&fx, Padding::Infinite, 63), 64);
    assert_eq!(rough_at(&fx, Padding::Dilation(2), 33), 64);
    assert_eq!(rough_at(&fx, Padding::Dilation(2), 40), 0);
    assert_eq!(rough_at(&fx, Padding::DilationDefault(2), 33), 64);
    assert_eq!(rough_at(&fx, Padding::DilationDefault(2), 40), 128, "roughness default is 0.5");
    let bad = Fx { coverage: vec![true; 10], ..Fx::new(&default_channels()) };
    assert!(render_maps(&bad.input(), &ExportOptions::new(builtin_preset("Separate maps").unwrap())).is_err());
}

#[test]
fn output_size_override() {
    let fx = Fx::new(&default_channels());
    for size in [32u32, 128] {
        let mut opts = ExportOptions::new(builtin_preset("Separate maps").unwrap());
        opts.size = Some(size);
        let files = fx.render(&opts);
        let r = find(&files, "_roughness.png");
        assert_eq!((r.width, r.height), (size, size));
        let img = decode(r).to_luma8();
        assert_eq!(img.dimensions(), (size, size));
        assert_eq!(img.get_pixel(size / 2, size / 3)[0], 64);
    }
    let mut opts = ExportOptions::new(builtin_preset("Separate maps").unwrap());
    opts.size = Some(48);
    assert!(render_maps(&fx.input(), &opts).is_err());
}

#[test]
fn every_format_encodes_and_decodes() {
    let mut channels = default_channels();
    channels.push(Channel::Opacity);
    let fx = Fx::new(&channels);
    let gray_alpha = MapSpec {
        file: "la".into(),
        format: FileFormat::Png,
        bit_depth: 8,
        channels: vec![(Dest::L, SourceRef::Channel { channel: Channel::Roughness, component: 0 }), (Dest::A, SourceRef::Constant(0.5))],
        inverted: Vec::new(),
    };
    let mut preset = builtin_preset("glTF PBR Metal Roughness").unwrap();
    preset.maps.push(gray_alpha);

    // JNG, PGM and PSD have tests of their own (the image crate reads none of them)
    for format in FileFormat::ALL.into_iter().filter(|f| !matches!(f, FileFormat::Jng | FileFormat::Pgm | FileFormat::Psd)) {
        for &depth in format.bit_depths() {
            let mut opts = ExportOptions::new(preset.clone());
            opts.format_override = Some(format);
            opts.bit_depth_override = Some(depth);
            let files = fx.render(&opts);

            assert_eq!(files.len(), 4, "{format:?}");
            for f in &files {
                assert!(f.name.ends_with(format.extension()));
                if format == FileFormat::Exr && f.name.starts_with("la") {
                    // The EXR-specific test reads luminance and alpha through the native decoder
                    continue;
                }

                assert_eq!(decode(f).dimensions(), (RES, RES), "{}", f.name);
            }

            // Roughness 0.25 everywhere survives every format (JPEG within its loss)
            let roughness_sample = decode(find(&files, "OcclusionRoughnessMetallic.")).to_rgba32f().get_pixel(1, 1)[1];

            assert!((roughness_sample - 0.25).abs() < 0.01, "{format:?}/{depth}: {roughness_sample}");
            let base = find(&files, "_BaseColor.");
            match format {
                FileFormat::Jpeg | FileFormat::Hdr => assert!(base.warnings.iter().any(|w| w.contains("alpha")), "{format:?}"),
                _ => assert!(decode(base).color().has_alpha(), "{format:?} keeps opacity"),
            }
        }
    }
}

#[test]
fn jpeg_texture_export_keeps_full_chroma() {
    let mut channels = default_channels();
    channels.push(Channel::Opacity);
    let fx = Fx::new(&channels);
    let mut opts = ExportOptions::new(builtin_preset("glTF PBR Metal Roughness").unwrap());
    opts.format_override = Some(FileFormat::Jpeg);
    let files = fx.render(&opts);
    let base = find(&files, "_BaseColor.jpg");

    // Find the baseline JPEG frame for the generated 64 × 64 RGB export.
    let frame_header = [0xff, 0xc0, 0, 17, 8, 0, RES as u8, 0, RES as u8, 3];
    let frame = base.bytes.windows(19).find(|segment| segment.starts_with(&frame_header)).expect("RGB JPEG frame");
    assert_eq!([frame[11], frame[14], frame[17]], [0x11; 3], "JPEG component sampling factors");
    assert_eq!(craft::image_codecs::jpeg_quality(&base.bytes), Some(95));
    assert!(base.warnings.iter().any(|w| w.contains("alpha")));
}

#[test]
fn jpeg_grayscale_and_depth_policy_preserve_8bit_output() {
    let mut fx = Fx::new(&[Channel::Roughness]);
    fx.set_all(Channel::Roughness, |_, _| [0.4; 3]);
    let mut preset = builtin_preset("Separate maps").unwrap();
    preset.maps = vec![
        MapSpec {
            file: "gray".into(),
            format: FileFormat::Jpeg,
            bit_depth: 8,
            channels: vec![(Dest::L, SourceRef::Channel { channel: Channel::Roughness, component: 0 })],
            inverted: Vec::new(),
        },
        MapSpec {
            file: "gray_alpha".into(),
            format: FileFormat::Jpeg,
            bit_depth: 8,
            channels: vec![(Dest::L, SourceRef::Channel { channel: Channel::Roughness, component: 0 }), (Dest::A, SourceRef::Constant(0.5))],
            inverted: Vec::new(),
        },
    ];
    for depth in [8, 16, 32] {
        let mut opts = ExportOptions::new(preset.clone());
        opts.bit_depth_override = Some(depth);
        let planned = list_outputs(&fx.project, 0, "m", &opts).unwrap();
        assert!(planned.iter().all(|p| p.bit_depth == 8), "JPEG always plans 8-bit even for override {depth}");
        let files = fx.render(&opts);
        assert_eq!(files.len(), 2);
        for file in &files {
            // SOF0 header for 1-component 8-bit baseline JPEG: FF C0 00 0B 08 HH HH WW WW 01
            let sof0 = [0xff, 0xc0, 0, 11, 8, 0, RES as u8, 0, RES as u8, 1];
            assert!(file.bytes.windows(sof0.len()).any(|w| w == sof0), "missing 8-bit 1-component JPEG SOF0 in {}", file.name);
        }
        assert!(files[1].warnings.iter().any(|w| w.contains("alpha")));
    }
}

#[test]
fn format_extension_aliases_and_repeated_names_policy() {
    for (alias, expected) in [
        ("jpeg", FileFormat::Jpeg),
        ("jpg", FileFormat::Jpeg),
        (".JPG", FileFormat::Jpeg),
        ("tiff", FileFormat::Tiff),
        ("tif", FileFormat::Tiff),
        (".TIF", FileFormat::Tiff),
        ("targa", FileFormat::Tga),
        ("tga", FileFormat::Tga),
        (".TGA", FileFormat::Tga),
    ] {
        assert_eq!(FileFormat::from_extension(alias), Some(expected), "alias `{alias}`");
    }

    let mut files = vec![
        ExportedFile { name: "Mesh_BaseColor.png".into(), bytes: vec![1], width: 1, height: 1, warnings: Vec::new() },
        ExportedFile { name: "mesh_basecolor.png".into(), bytes: vec![2], width: 1, height: 1, warnings: Vec::new() },
    ];
    crate::skip_repeated_names(&mut files);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].bytes, vec![1]);
    assert!(files[0].warnings.iter().any(|w| w.contains("mesh_basecolor.png")));
}

#[test]
fn list_outputs_matches_render_and_presets_round_trip() {
    let fx = Fx::new(&default_channels());
    for preset in builtin_presets() {
        preset.validate().unwrap();
        assert_eq!(preset_from_json(&preset_to_json(&preset).unwrap()).unwrap(), preset);
        let opts = ExportOptions::new(preset.clone());
        let planned: Vec<String> = list_outputs(&fx.project, 0, "sphere", &opts).unwrap().into_iter().map(|p| p.name).collect();
        let rendered: Vec<String> = fx.render(&opts).into_iter().map(|f| f.name).collect();
        assert_eq!(planned, rendered, "{}", preset.name);
    }
    assert!(builtin_preset("unity hdrp (mask map)").is_some());
    // OpenPBR writes the lobe maps a set has, and skips the rest.
    let openpbr = ExportOptions::new(builtin_preset("OpenPBR (separate maps)").unwrap());
    let names = |fx: &Fx| list_outputs(&fx.project, 0, "m", &openpbr).unwrap().into_iter().map(|p| p.name).collect::<Vec<String>>();
    let plain = names(&fx);
    assert!(plain.iter().any(|n| n.ends_with("_base_color.png")) && !plain.iter().any(|n| n.contains("coat_")), "{plain:?}");
    let mut lobes = default_channels();
    lobes.extend([Channel::CoatWeight, Channel::CoatRoughness, Channel::SheenWeight]);
    let coated = names(&Fx::new(&lobes));
    assert!(coated.iter().any(|n| n.ends_with("_coat_weight.png")) && coated.iter().any(|n| n.ends_with("_fuzz_weight.png")), "{coated:?}");
    assert!(builtin_preset("godot 4 (orm)").is_some());
    assert!(preset_from_json("{").is_err());
    let dup = r#"{"name":"x","maps":[{"file":"a","format":"Png","bit_depth":8,"channels":[["R",{"Constant":1.0}],["R",{"Constant":0.0}]]}]}"#;
    assert!(preset_from_json(dup).is_err());
    let mixed = r#"{"name":"x","maps":[{"file":"a","format":"Png","bit_depth":8,"channels":[["L",{"Constant":1.0}],["G",{"Constant":0.0}]]}]}"#;
    assert!(preset_from_json(mixed).is_err());
    let ok = r#"{"name":"x","maps":[{"file":"a","format":"Tga","bit_depth":8,"channels":[["L",{"Channel":{"channel":"Metallic"}}]]}]}"#;
    assert!(preset_from_json(ok).is_ok());
    assert!(list_outputs(&fx.project, 5, "m", &ExportOptions::new(builtin_presets().remove(0))).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn write_files_is_atomic_and_refuses_paths() {
    let fx = Fx::new(&default_channels());
    let files = fx.render_preset("Unreal Engine (Packed)");
    let dir = std::env::temp_dir().join(format!("tc-formats-export-{}", std::process::id()));
    let paths = write_files(&files, &dir).unwrap();
    assert_eq!(paths.len(), 3);
    for (p, f) in paths.iter().zip(&files) {
        assert_eq!(std::fs::read(p).unwrap(), f.bytes);
    }
    assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    let evil = ExportedFile { name: "../evil.png".into(), ..files[0].clone() };
    assert!(write_files(&[evil], &dir).is_err());

    // Batch failure: invalid second entry or directory target must publish nothing and preserve existing files.
    let sentinel = ExportedFile { name: files[0].name.clone(), bytes: b"new-bytes".to_vec(), ..files[0].clone() };
    let bad_second = ExportedFile { name: "../bad.png".into(), ..files[1].clone() };
    assert!(write_files(&[sentinel.clone(), bad_second], &dir).is_err());
    assert_eq!(std::fs::read(&paths[0]).unwrap(), files[0].bytes);

    let blocked_dir = dir.join("blocked.png");
    std::fs::create_dir_all(&blocked_dir).unwrap();
    let dir_target = ExportedFile { name: "blocked.png".into(), ..files[1].clone() };
    assert!(write_files(&[sentinel, dir_target], &dir).is_err());
    assert_eq!(std::fs::read(&paths[0]).unwrap(), files[0].bytes);
    assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn write_files_accepts_planned_name_with_max_length_stem() {
    let fx = Fx::new(&default_channels());
    let files = fx.render_preset("Unreal Engine (Packed)");
    let name = format!("{}.png", sanitize_file_stem(&"a".repeat(250)));
    let dir = std::env::temp_dir().join(format!("tc-formats-export-long-{}", std::process::id()));
    let long = ExportedFile { name, ..files[0].clone() };
    let paths = write_files(&[long], &dir).unwrap();
    assert_eq!(paths.len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

fn gray_map(file: &str, src: SourceRef) -> MapSpec {
    MapSpec { file: file.into(), format: FileFormat::Png, bit_depth: 8, channels: vec![(Dest::L, src)], inverted: Vec::new() }
}

#[test]
fn an_output_with_its_own_size_keeps_it() {
    let fx = Fx::new(&default_channels());
    let preset = ExportPreset {
        name: "sizes".into(),
        maps: vec![
            gray_map("small", SourceRef::Channel { channel: Channel::Roughness, component: 0 }),
            gray_map("set_size", SourceRef::Channel { channel: Channel::Metallic, component: 0 }),
        ],
    };
    let mut options = ExportOptions::new(preset);
    options.maps.insert(0, MapOverride { size: Some(32), ..MapOverride::default() });

    for (export_size, other) in [(None, RES), (Some(128), 128)] {
        let files = fx.render(&ExportOptions { size: export_size, ..options.clone() });

        assert_eq!(find(&files, "small.png").width, 32, "its own size wins over {export_size:?}");
        assert_eq!(find(&files, "set_size.png").width, other);
    }

    // A PSD is as large as its largest layer
    options.format_override = Some(FileFormat::Psd);
    assert_eq!(fx.render(&options)[0].width, RES);

    options.maps.insert(0, MapOverride { size: Some(100), ..MapOverride::default() });
    assert!(list_outputs(&fx.project, 0, "sphere", &options).is_err(), "a size that isn't a power of two is refused");
}

#[test]
fn validation_rejects_bad_presets() {
    let ok = ExportPreset { name: "Mine".into(), maps: vec![gray_map("$mesh_$textureSet_$channel ($colorSpace) $project", SourceRef::Constant(1.0))] };
    ok.validate().unwrap();
    let refused = |f: &dyn Fn(&mut ExportPreset)| {
        let mut p = ok.clone();
        f(&mut p);
        p.validate().is_err()
    };
    let long = "x".repeat(300);
    for file in ["/a", "a/", "a//b", r"a\b", "..", "x..y", "a/../b", "$meshes_$foo", "$", "", " ", "a\u{7}b", long.as_str()] {
        assert!(refused(&|p| p.maps[0].file = file.into()), "file template {file:?} must be refused");
    }
    assert!(refused(&|p| p.name = "  ".into()));
    assert!(refused(&|p| p.name = "x".repeat(MAX_PRESET_NAME + 1)));
    assert!(refused(&|p| p.name = "a\nb".into()));
    assert!(refused(&|p| p.maps[0].bit_depth = 12));
    assert!(refused(&|p| p.maps[0].channels[0].1 = SourceRef::Channel { channel: Channel::BaseColor, component: 3 }));
    assert!(refused(&|p| p.maps[0].channels[0].1 = SourceRef::Constant(f32::NAN)));
    assert!(refused(&|p| p.maps = vec![p.maps[0].clone(); MAX_MAPS + 1]));
    // The same checks guard JSON from disk or agents.
    let json = preset_to_json(&ok).unwrap();
    assert_eq!(preset_from_json(&json).unwrap(), ok);
    assert!(preset_from_json(&json.replace("$mesh_", "../")).is_err());
    assert!(preset_from_json(&" ".repeat(2 << 20)).is_err());
}

#[test]
fn converted_maps_invert_and_derive_normals() {
    let mut fx = Fx::new(&[Channel::BaseColor, Channel::Roughness, Channel::Glossiness, Channel::Height]);
    fx.set_all(Channel::Glossiness, |_, _| [0.2; 3]);
    fx.set_all(Channel::Height, |x, y| [(x as f32 + y as f32) / 160.0; 3]);
    fx.project.texture_sets[0].height_strength = 8.0;
    let virt = |map| SourceRef::Virtual { map, component: 0 };
    let rgb = |file: &str, map| MapSpec {
        file: file.into(),
        format: FileFormat::Png,
        bit_depth: 8,
        channels: [Dest::R, Dest::G, Dest::B].into_iter().zip(0u8..).map(|(d, k)| (d, SourceRef::Virtual { map, component: k })).collect(),
        inverted: Vec::new(),
    };
    let preset = ExportPreset {
        name: "converted".into(),
        maps: vec![
            gray_map("gloss", virt(VirtualMap::Glossiness)),
            gray_map("rough", virt(VirtualMap::Roughness)),
            rgb("hn", VirtualMap::HeightNormal),
            rgb("dx", VirtualMap::NormalDirectX),
        ],
    };
    let files = fx.render(&ExportOptions::new(preset));
    assert_eq!(decode(find(&files, "gloss")).to_luma8().get_pixel(4, 4)[0], 191, "1 - roughness 0.25");
    assert_eq!(decode(find(&files, "rough")).to_luma8().get_pixel(4, 4)[0], 204, "1 - glossiness 0.2");
    let hn = decode(find(&files, "hn")).to_rgb8();
    let full = decode(find(&fx.render_preset("Separate maps"), "_normal.png")).to_rgb8();
    assert_eq!(hn.get_pixel(30, 30), full.get_pixel(30, 30), "without a normal channel the final normal is the height normal");
    let (a, b) = (hn.get_pixel(30, 30), decode(find(&files, "dx")).to_rgb8().get_pixel(30, 30).to_owned());
    assert!(a[1] > 136 && (a[1] as i32 + b[1] as i32 - 255).abs() <= 1, "DirectX flips green: {a:?} vs {b:?}");

    // Converted maps only exist when their source channel does
    let fx = Fx::new(&default_channels());
    let only = ExportPreset { name: "c".into(), maps: vec![gray_map("rough", virt(VirtualMap::Roughness)), rgb("hn", VirtualMap::HeightNormal)] };
    let names: Vec<String> = list_outputs(&fx.project, 0, "m", &ExportOptions::new(only)).unwrap().into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["hn.png"], "the default set has height but no glossiness");
}

#[test]
fn uv_tiles_export_one_file_per_tile_without_padding_across() {
    // Tiles 1001 (left block: red, only x < 16 covered) and 1002 (right block: blue)
    let mut project = Project::new("My Project", "builtin:udim_plane");
    let mut ts = TextureSet::new("Body Set", 0, RES);
    ts.uv_tiles = vec![1001, 1002];
    ts.channels = vec![(Channel::BaseColor, ChannelFormat::default_for(Channel::BaseColor))];
    project.texture_sets.push(ts);
    let mut comp = Composite::with_size(&[Channel::BaseColor], 2 * RES, RES);
    let mut coverage = vec![false; (2 * RES * RES) as usize];
    for y in 0..RES {
        for x in 0..2 * RES {
            let blue = x >= RES;
            if blue || x < 16 {
                comp.channels.get_mut(&Channel::BaseColor).unwrap().set(x, y, &[to_u16(if blue { 0.0 } else { 1.0 }), 0, to_u16(if blue { 1.0 } else { 0.0 })]);
                coverage[(y * 2 * RES + x) as usize] = true;
            }
        }
    }
    let input =
        ExportInput { project: &project, ts: 0, composite: &comp, baked: &BakedMaps::default(), coverage: &coverage, seams: None, mesh_name: "udim_plane" };
    let preset = ExportPreset {
        name: "t".into(),
        maps: vec![MapSpec {
            file: "$textureSet_color".into(),
            format: FileFormat::Png,
            bit_depth: 8,
            channels: vec![
                (Dest::R, SourceRef::Channel { channel: Channel::BaseColor, component: 0 }),
                (Dest::G, SourceRef::Channel { channel: Channel::BaseColor, component: 1 }),
                (Dest::B, SourceRef::Channel { channel: Channel::BaseColor, component: 2 }),
            ],
            inverted: Vec::new(),
        }],
    };
    let files = render_maps(&input, &ExportOptions::new(preset.clone())).unwrap();
    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Body_Set_color.1001.png", "Body_Set_color.1002.png"]);
    let (left, right) = (decode(&files[0]).to_rgb8(), decode(&files[1]).to_rgb8());
    assert_eq!((left.width(), left.height(), right.width()), (RES, RES, RES));

    // Infinite padding fills tile 1001 from its own island only
    assert!(left.pixels().all(|p| p.0 == [255, 0, 0]), "tile 1001 is red");
    assert!(right.pixels().all(|p| p.0 == [0, 0, 255]), "tile 1002 is blue");

    // `$udim` placed by the template; a size applies per tile; the atlas is one image
    let mut named = preset.clone();
    named.maps[0].file = "$udim_$textureSet".into();
    let opts = ExportOptions { size: Some(32), ..ExportOptions::new(named) };
    let small = render_maps(&input, &opts).unwrap();
    assert_eq!((small[1].name.as_str(), small[1].width, small[1].height), ("1002_Body_Set.png", 32, 32));
    let atlas = render_maps(&input, &ExportOptions { atlas: true, ..ExportOptions::new(preset.clone()) }).unwrap();
    assert_eq!((atlas.len(), atlas[0].name.as_str(), atlas[0].width, atlas[0].height), (1, "Body_Set_color.png", 2 * RES, RES));

    // Diffusion stays inside each tile of the atlas too: tile 1001's gap takes only its red
    let diffused = render_maps(&input, &ExportOptions { atlas: true, padding: Padding::DilationDiffusion(2), ..ExportOptions::new(preset) }).unwrap();
    let img = decode(&diffused[0]).to_rgb8();
    for x in [20, 40, RES - 1] {
        assert_eq!(img.get_pixel(x, 10).0, [255, 0, 0], "({x},10)");
    }
}

#[test]
fn small_export_size_keeps_each_nonempty_udim_tile_one_pixel_or_larger() {
    let mut project = Project::new("p", "builtin:udim_plane");
    let mut set = TextureSet::new("body", 0, 512);
    set.uv_tiles = vec![1001, 1002];
    set.tile_resolutions.insert(1002, 128);
    project.texture_sets.push(set);
    let composite = Composite::with_size(&[Channel::Roughness], 1024, 512);
    let coverage = vec![true; 1024 * 512];
    let input = ExportInput { project: &project, ts: 0, composite: &composite, baked: &BakedMaps::default(), coverage: &coverage, seams: None, mesh_name: "m" };

    for format in [FileFormat::Png, FileFormat::Psd] {
        let opts = ExportOptions { size: Some(2), padding: Padding::None, ..one_map(format, 8, roughness()) };
        let planned = list_outputs(&project, 0, "m", &opts).unwrap();
        let exported = render_maps(&input, &opts).unwrap();

        assert_eq!(planned.iter().map(|file| file.tile).collect::<Vec<_>>(), [Some(1001), Some(1002)]);
        assert_eq!(exported.iter().map(|file| (file.width, file.height)).collect::<Vec<_>>(), [(2, 2), (1, 1)]);
        for (plan, file) in planned.iter().zip(&exported) {
            assert_eq!(plan.name, file.name);
        }
        if format == FileFormat::Png {
            assert_eq!(decode(&exported[1]).dimensions(), (1, 1));
        }
    }
}

#[test]
fn the_udim_name_is_the_file_name_with_its_tile_number_as_placeholder() {
    let mut project = Project::new("p", "builtin:udim_plane");
    let mut ts = TextureSet::new("Body", 0, RES);
    ts.uv_tiles = vec![1001, 1002];
    ts.channels = vec![(Channel::BaseColor, ChannelFormat::default_for(Channel::BaseColor))];
    project.texture_sets.push(ts);
    let udim_names = |file: String| {
        let channels = vec![(Dest::R, SourceRef::Channel { channel: Channel::BaseColor, component: 0 })];
        let preset = ExportPreset { name: "t".into(), maps: vec![MapSpec { file, format: FileFormat::Png, bit_depth: 8, channels, inverted: Vec::new() }] };
        list_outputs(&project, 0, "m", &ExportOptions::new(preset)).unwrap().into_iter().map(|f| f.udim_name).collect::<Vec<_>>()
    };
    let placeholder = Some("Body_<UDIM>.png".to_string());
    assert_eq!(udim_names("$textureSet_$udim".into()), [placeholder.clone(), placeholder]);

    // The length limit cuts the longer placeholder where it doesn't cut the tile number: none then
    assert_eq!(udim_names(format!("{}_$udim_$textureSet", "a".repeat(MAX_STEM - 10))), [None, None]);

    // A folder stays in the placeholder name
    assert_eq!(udim_names("Base/$textureSet_$udim".into()), [Some("Base/Body_<UDIM>.png".to_string()), Some("Base/Body_<UDIM>.png".to_string())]);

    // A name without the token gets the tile as a suffix, and so does its placeholder
    assert_eq!(udim_names("$textureSet".into()), [Some("Body.<UDIM>.png".to_string()), Some("Body.<UDIM>.png".to_string())]);
}

#[test]
fn numbering_a_full_length_udim_stem_drops_its_pattern() {
    let mut fx = Fx::new(&default_channels());
    let set = &mut fx.project.texture_sets[0];
    set.uv_tiles = vec![1001, 1002];
    set.name = format!("{}é", "身".repeat(MAX_STEM / '身'.len_utf8()));
    let map = gray_map("$udim/$textureSet", SourceRef::Channel { channel: Channel::Roughness, component: 0 });
    let options = ExportOptions::new(ExportPreset { name: "numbered tiles".into(), maps: vec![map.clone(), map] });

    let planned = list_outputs(&fx.project, 0, "mesh", &options).unwrap();

    assert_eq!(planned.len(), 4);
    for file in planned {
        let stem = file.name.strip_suffix(".png").unwrap();
        assert_eq!(sanitize_file_path(stem), stem);
        if file.map == 0 {
            let tile = file.tile.unwrap().to_string();
            assert_eq!(file.udim_name.unwrap().replace("<UDIM>", &tile), file.name);
        } else {
            assert!(file.udim_name.is_none(), "{} cannot use the original pattern", file.name);
        }
    }
}

#[test]
fn lobe_channels_export_as_document_maps_and_gltf_extension_maps() {
    let mut channels = default_channels();
    channels.extend(Channel::LOBES);
    let mut fx = Fx::new(&channels);
    fx.set_all(Channel::CoatWeight, |_, _| [1.0; 3]);
    fx.set_all(Channel::CoatRoughness, |_, _| [0.2; 3]);
    fx.set_all(Channel::SheenWeight, |_, _| [0.5; 3]);
    fx.set_all(Channel::SheenColor, |_, _| [1.0, 0.5, 0.0]);
    fx.set_all(Channel::SheenRoughness, |_, _| [0.4; 3]);
    let doc = fx.render_preset("Document channels + Normal + AO");
    for c in Channel::LOBES {
        find(&doc, &format!("_{}.", c.id()));
    }
    let gltf = fx.render_preset("glTF PBR Metal Roughness");
    let coat = decode(find(&gltf, "_Clearcoat.png")).to_rgb8();
    let px = coat.get_pixel(3, 3);
    assert!(px[0] == 255 && (px[1] as i32 - 51).abs() <= 1 && px[2] == 0, "weight in R, roughness in G: {px:?}");
    let sheen = decode(find(&gltf, "_Sheen.png")).to_rgba8();
    let px = sheen.get_pixel(3, 3);
    // sRGB color × weight (0.5, 0.25, 0) and linear roughness in alpha.
    let want = [188, 137, 0, 102];
    assert!(px.0.iter().zip(want).all(|(a, b)| (*a as i32 - b).abs() <= 1), "{px:?}");
    let plain = Fx::new(&default_channels()).render_preset("glTF PBR Metal Roughness");
    assert!(!plain.iter().any(|f| f.name.contains("Clearcoat") || f.name.contains("Sheen")), "sets without the lobes export no extension maps");
}

#[test]
fn colour_space_converts_colour_maps_only() {
    let fx = Fx::new(&default_channels());
    let preset = builtin_preset("glTF PBR Metal Roughness").unwrap();
    let want_at = |space: ColorSpace, x, y| space.from_linear_rec709(fx.comp.value(Channel::BaseColor, x, y));
    // ACEScg in a float EXR: the base colour is the converted triple, above-1 values aside.
    let mut exr = ExportOptions::new(preset.clone());
    exr.format_override = Some(FileFormat::Exr);
    exr.bit_depth_override = Some(32);
    exr.color_space = Some(ColorSpace::AcesCg);
    let files = fx.render(&exr);
    let img = decode(find(&files, "_BaseColor.exr")).to_rgb32f();
    for (x, y) in [(0, 0), (10, 40), (63, 63)] {
        let (px, want) = (img.get_pixel(x, y), want_at(ColorSpace::AcesCg, x, y));
        assert!((0..3).all(|k| (px[k] - want[k]).abs() < 1e-4), "({x},{y}) {px:?} vs {want:?}");
    }
    // Data maps are never converted: roughness and metalness (packed in the ORM map) are as before.
    let default_files =
        fx.render(&ExportOptions { format_override: Some(FileFormat::Exr), bit_depth_override: Some(32), ..ExportOptions::new(preset.clone()) });
    assert_eq!(find(&files, "OcclusionRoughnessMetallic").bytes, find(&default_files, "OcclusionRoughnessMetallic").bytes);
    assert_eq!(find(&files, "_Normal").bytes, find(&default_files, "_Normal").bytes);
    assert_ne!(find(&files, "_BaseColor").bytes, find(&default_files, "_BaseColor").bytes);

    // Linear Rec.709 in an 8-bit PNG: the values are written without the sRGB curve.
    let mut lin = ExportOptions::new(preset.clone());
    lin.color_space = Some(ColorSpace::LinearRec709);
    let png = decode(find(&fx.render(&lin), "_BaseColor.png"));
    let v = fx.comp.value(Channel::BaseColor, 10, 40);
    for k in 0..3 {
        assert!((png.get_pixel(10, 40)[k] as f32 - v[k] * 255.0).abs() <= 1.0, "[{k}]");
    }
    // The default is unchanged: sRGB for integer files (None and explicit sRGB agree).
    let default_png = fx.render(&ExportOptions::new(preset.clone()));
    let mut srgb = ExportOptions::new(preset.clone());
    srgb.color_space = Some(ColorSpace::Srgb);
    let srgb_png = fx.render(&srgb);
    assert_eq!(decode(find(&default_png, "_BaseColor.png")).to_rgb8(), decode(find(&srgb_png, "_BaseColor.png")).to_rgb8());
    // The chosen one is written into the file as its profile; the default says nothing, as before.
    assert_eq!(embedded_icc(FileFormat::Png, &find(&srgb_png, "_BaseColor.png").bytes), crate::icc::profile(ColorSpace::Srgb));
    assert_eq!(embedded_icc(FileFormat::Png, &find(&default_png, "_BaseColor.png").bytes), None);
    // Data maps carry none, even when a space is chosen.
    assert_eq!(embedded_icc(FileFormat::Png, &find(&srgb_png, "_Normal.png").bytes), None);
    // An explicit sRGB in a float file is encoded once, not twice.
    let mut float_srgb = ExportOptions::new(preset);
    float_srgb.format_override = Some(FileFormat::Exr);
    float_srgb.bit_depth_override = Some(32);
    float_srgb.color_space = Some(ColorSpace::Srgb);
    let px = *decode(find(&fx.render(&float_srgb), "_BaseColor.exr")).to_rgb32f().get_pixel(10, 40);
    assert!((px[0] - linear_to_srgb(v[0])).abs() < 1e-4, "{px:?}");
}

#[test]
fn colour_space_names_the_files_and_warns_when_integer_files_clamp() {
    let fx = Fx::new(&default_channels());
    let named = ExportPreset {
        name: "named".into(),
        maps: vec![MapSpec {
            file: "$textureSet_$channel_$colorSpace".into(),
            format: FileFormat::Png,
            bit_depth: 8,
            channels: vec![
                (Dest::R, SourceRef::Channel { channel: Channel::BaseColor, component: 0 }),
                (Dest::G, SourceRef::Channel { channel: Channel::BaseColor, component: 1 }),
                (Dest::B, SourceRef::Channel { channel: Channel::BaseColor, component: 2 }),
            ],
            inverted: Vec::new(),
        }],
    };
    let plan = |space: Option<ColorSpace>, format: Option<FileFormat>| {
        let opts = ExportOptions { color_space: space, format_override: format, ..ExportOptions::new(named.clone()) };
        list_outputs(&fx.project, 0, "sphere", &opts).unwrap().remove(0)
    };
    assert!(plan(None, None).name.ends_with("_sRGB.png") && plan(None, Some(FileFormat::Exr)).name.ends_with("_linear.exr"), "defaults keep their names");
    assert!(plan(Some(ColorSpace::LinearRec709), None).name.ends_with("_linear.png"));
    let aces = plan(Some(ColorSpace::AcesCg), None);
    assert!(aces.name.ends_with("_ACEScg.png"), "{}", aces.name);
    assert!(aces.warnings.iter().any(|w| w.contains("clamped")), "{:?}", aces.warnings);
    assert!(plan(Some(ColorSpace::AcesCg), Some(FileFormat::Exr)).warnings.is_empty(), "float files keep the values");
    assert!(plan(None, None).warnings.is_empty() && plan(Some(ColorSpace::LinearRec709), None).warnings.is_empty());

    // The planned names are the rendered names
    let opts = ExportOptions { color_space: Some(ColorSpace::Aces2065), ..ExportOptions::new(named) };
    let names: Vec<String> = fx.render(&opts).into_iter().map(|f| f.name).collect();
    assert_eq!(names, list_outputs(&fx.project, 0, "sphere", &opts).unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>());
    assert!(names[0].ends_with("_ACES2065-1.png"), "{names:?}");
}

#[test]
fn colour_packed_into_one_channel_warns_instead_of_converting_silently() {
    let fx = Fx::new(&default_channels());
    let preset = ExportPreset { name: "l".into(), maps: vec![gray_map("$textureSet_red", SourceRef::Channel { channel: Channel::BaseColor, component: 0 })] };
    let opts = |space| ExportOptions { color_space: space, format_override: Some(FileFormat::Exr), ..ExportOptions::new(preset.clone()) };
    assert!(fx.render(&opts(Some(ColorSpace::AcesCg)))[0].warnings.iter().any(|w| w.contains("ACEScg")));
    assert!(fx.render(&opts(None))[0].warnings.is_empty(), "linear Rec.709 needs no conversion");
}

/// The ICC profile a PNG, TIFF, JPEG or WebP file carries.
fn embedded_icc(format: FileFormat, bytes: &[u8]) -> Option<Vec<u8>> {
    use image::ImageDecoder;
    let c = || Cursor::new(bytes);
    match format {
        FileFormat::Png => image::codecs::png::PngDecoder::new(c()).ok()?.icc_profile().ok()?,
        FileFormat::Tiff => image::codecs::tiff::TiffDecoder::new(c()).ok()?.icc_profile().ok()?,
        FileFormat::Jpeg => image::codecs::jpeg::JpegDecoder::new(c()).ok()?.icc_profile().ok()?,
        FileFormat::Webp => image::codecs::webp::WebPDecoder::new(c()).ok()?.icc_profile().ok()?,
        _ => None,
    }
}

#[test]
fn a_chosen_colour_space_is_embedded_as_an_icc_profile() {
    let data = vec![0.25f32; 8 * 8 * 3];
    for format in [FileFormat::Png, FileFormat::Tiff, FileFormat::Jpeg, FileFormat::Webp] {
        for depth in [8u8, 16] {
            if depth == 16 && matches!(format, FileFormat::Jpeg | FileFormat::Webp) {
                continue;
            }

            for space in ColorSpace::ALL {
                let mut warnings = Vec::new();
                let bytes = encode(Encoding { format, depth, dither: false }, (8, 8), 3, data.clone(), &[false; 3], Some(space), &mut warnings).unwrap();
                assert_eq!(embedded_icc(format, &bytes), crate::icc::profile(space), "{format:?} {depth}-bit {space:?}");
                assert!(warnings.is_empty(), "{warnings:?}");
            }

            // No colour space chosen (a data map, or the default): nothing is embedded
            let bytes = encode(Encoding { format, depth, dither: false }, (8, 8), 3, data.clone(), &[false; 3], None, &mut Vec::new()).unwrap();
            assert_eq!(embedded_icc(format, &bytes), None, "{format:?} {depth}-bit");
        }
    }
}

#[test]
fn exr_carries_the_chromaticities_of_the_space() {
    let data = vec![0.25f32; 4 * 4 * 3];
    let read = |bytes: &[u8]| {
        let meta = exr::meta::MetaData::read_from_buffered(Cursor::new(bytes), false).unwrap();
        meta.headers[0].shared_attributes.chromaticities
    };
    assert!(
        read(&encode(Encoding { format: FileFormat::Exr, depth: 16, dither: false }, (4, 4), 3, data.clone(), &[false; 3], None, &mut Vec::new()).unwrap())
            .is_none()
    );
    for space in ColorSpace::ALL {
        let c = read(
            &encode(Encoding { format: FileFormat::Exr, depth: 32, dither: false }, (4, 4), 3, data.clone(), &[false; 3], Some(space), &mut Vec::new())
                .unwrap(),
        )
        .unwrap_or_else(|| panic!("{space:?}"));
        let [r, g, b, w] = space.chromaticities();
        for (got, want) in [(c.red, r), (c.green, g), (c.blue, b), (c.white, w)] {
            assert!((f64::from(got.0) - want[0]).abs() < 1e-5 && (f64::from(got.1) - want[1]).abs() < 1e-5, "{space:?}: {got:?} vs {want:?}");
        }
    }
}

#[test]
fn formats_without_a_place_for_a_colour_space_say_so() {
    let data = vec![0.25f32; 4 * 4 * 3];
    for format in [FileFormat::Tga, FileFormat::Bmp, FileFormat::Hdr] {
        let mut warnings = Vec::new();
        encode(Encoding { format, depth: 8, dither: false }, (4, 4), 3, data.clone(), &[false; 3], Some(ColorSpace::AcesCg), &mut warnings).unwrap();
        assert!(warnings.iter().any(|w| w.contains("colour space") && w.contains("ACEScg")), "{format:?}: {warnings:?}");
        let mut quiet = Vec::new();
        encode(Encoding { format, depth: 8, dither: false }, (4, 4), 3, data.clone(), &[false; 3], None, &mut quiet).unwrap();
        assert!(quiet.is_empty(), "{format:?}: nothing to say without a chosen space: {quiet:?}");
    }
}

/// R packs roughness (0.25) and B metallic (0.75); G and A are constants.
fn invert_map(depth: u8, inverted: Vec<Dest>) -> MapSpec {
    let ch = |channel| SourceRef::Channel { channel, component: 0 };
    MapSpec {
        file: "packed".into(),
        format: FileFormat::Png,
        bit_depth: depth,
        channels: vec![
            (Dest::R, ch(Channel::Roughness)),
            (Dest::G, SourceRef::Constant(0.5)),
            (Dest::B, ch(Channel::Metallic)),
            (Dest::A, SourceRef::Constant(1.0)),
        ],
        inverted,
    }
}

#[test]
fn inverted_channels_write_one_minus_the_source() {
    let fx = Fx::new(&default_channels());
    for depth in [8u8, 16] {
        let preset = |inverted| ExportPreset { name: "inv".into(), maps: vec![invert_map(depth, inverted)] };
        let px = |p: ExportPreset| {
            let files = fx.render(&ExportOptions::new(p));
            let img = decode(find(&files, "packed")).to_rgba16();
            let p = img.get_pixel(9, 9).0;

            // Compare 16-bit values for both depths: an 8-bit file widens to value * 257
            p.map(i32::from)
        };
        let plain = px(preset(Vec::new()));
        let inv = px(preset(vec![Dest::R, Dest::A]));
        let tol = if depth == 8 { 257 } else { 2 };

        // Roughness 0.25 inverts to 0.75, constant alpha 1 to 0; G and B stay
        assert!((inv[0] - (65535 - plain[0])).abs() <= tol, "depth {depth}: R {} vs {}", inv[0], 65535 - plain[0]);
        assert!((inv[0] - 49151).abs() <= tol, "depth {depth}: R {}", inv[0]);
        assert!(inv[3] <= tol, "depth {depth}: A {}", inv[3]);
        assert_eq!((inv[1], inv[2]), (plain[1], plain[2]), "depth {depth}: channels not listed stay as they are");
        assert!((plain[0] - 16384).abs() <= tol && plain[3] == 65535, "depth {depth}: un-inverted {plain:?}");
    }

    // Gray maps and float files too
    let gray = gray_map("g", SourceRef::Channel { channel: Channel::Metallic, component: 0 });
    let gray = MapSpec { inverted: vec![Dest::L], ..gray };
    let files = fx.render(&ExportOptions::new(ExportPreset { name: "inv".into(), maps: vec![gray] }));
    assert_eq!(decode(find(&files, "g.png")).to_luma8().get_pixel(4, 4)[0], 64, "1 - metallic 0.75");
    let mut float = invert_map(32, vec![Dest::B]);
    float.format = FileFormat::Exr;
    let files = fx.render(&ExportOptions::new(ExportPreset { name: "inv".into(), maps: vec![float] }));
    let v = decode(find(&files, "packed.exr")).to_rgba32f().get_pixel(4, 4).0;
    assert!((v[2] - 0.25).abs() < 1e-3 && (v[0] - 0.25).abs() < 1e-3, "metallic 0.75 inverted, roughness 0.25 not: {v:?}");
}

#[test]
fn inverted_flag_round_trips_and_old_json_loads() {
    let mut map = invert_map(8, vec![Dest::B]);
    let preset = ExportPreset { name: "Mine".into(), maps: vec![map.clone()] };
    let json = preset_to_json(&preset).unwrap();
    assert_eq!(preset_from_json(&json).unwrap(), preset);

    // A file written before the flag existed has no `inverted` and keeps none on save
    map.inverted.clear();
    let old = ExportPreset { name: "Old".into(), maps: vec![map] };
    let json = preset_to_json(&old).unwrap();
    assert!(!json.contains("inverted"), "{json}");
    assert_eq!(preset_from_json(&json).unwrap(), old);
    assert!(preset_from_json(&json).unwrap().maps[0].inverted.is_empty());
}

#[test]
fn validation_rejects_inverting_a_channel_the_map_lacks() {
    let ok = ExportPreset { name: "Mine".into(), maps: vec![invert_map(8, vec![Dest::R])] };
    ok.validate().unwrap();
    let mut bad = ok.clone();
    bad.maps[0].inverted = vec![Dest::L];
    assert!(bad.validate().is_err());
    bad.maps[0].inverted = vec![Dest::R, Dest::R];
    assert!(bad.validate().is_err());
}

#[test]
fn inverting_a_colour_channel_inverts_the_linear_value_before_encoding() {
    let fx = Fx::new(&default_channels());
    let base = |inverted: Vec<Dest>, size: Option<u32>| {
        let map = MapSpec {
            file: "col".into(),
            format: FileFormat::Png,
            bit_depth: 8,
            channels: [Dest::R, Dest::G, Dest::B]
                .into_iter()
                .zip(0u8..)
                .map(|(d, k)| (d, SourceRef::Channel { channel: Channel::BaseColor, component: k }))
                .collect(),
            inverted,
        };
        let mut opts = ExportOptions::new(ExportPreset { name: "c".into(), maps: vec![map] });
        opts.size = size;
        decode(find(&fx.render(&opts), "col")).to_rgb8()
    };
    let (plain, inv) = (base(Vec::new(), None), base(vec![Dest::R], None));

    // Texel (9, 9): linear red 9/63, written as sRGB
    let want = linear_to_srgb(1.0 - 9.0 / 63.0) * 255.0;
    assert!((inv.get_pixel(9, 9)[0] as f32 - want).abs() <= 1.0, "{} vs {want}", inv.get_pixel(9, 9)[0]);
    assert_eq!(inv.get_pixel(9, 9).0[1..], plain.get_pixel(9, 9).0[1..], "G and B stay");

    // A size override goes through the resize path: the left-most texels are 1 - 0 -> white red
    let half = base(vec![Dest::R], Some(RES / 2));
    assert_eq!(half.width(), RES / 2);
    assert!(half.get_pixel(0, 5)[0] >= 250, "{}", half.get_pixel(0, 5)[0]);
}

#[test]
fn the_default_template_keeps_its_old_name_and_file_types_their_listed_names() {
    let old = builtin_preset("Document channels + Normal + AO").unwrap();
    assert_eq!(old.name, crate::DEFAULT_PRESET, "settings saved under the old name still find the template");
    assert_eq!(builtin_preset(crate::DEFAULT_PRESET).unwrap(), old);
    for f in FileFormat::ALL {
        assert_eq!(FileFormat::from_extension(f.name()), Some(f), "{} reads back", f.name());
    }
    assert_eq!(FileFormat::Tga.name(), "targa");
    assert_eq!(FileFormat::Jpeg.name(), "jpeg");
}

/// One-map preset: `channels` written as `format` at `depth`
fn one_map(format: FileFormat, depth: u8, channels: Vec<(Dest, SourceRef)>) -> ExportOptions {
    ExportOptions::new(ExportPreset { name: "t".into(), maps: vec![MapSpec { file: "out".into(), format, bit_depth: depth, channels, inverted: Vec::new() }] })
}

fn rgba_half_alpha() -> Vec<(Dest, SourceRef)> {
    let c = |k| SourceRef::Channel { channel: Channel::BaseColor, component: k };
    vec![(Dest::R, c(0)), (Dest::G, c(1)), (Dest::B, c(2)), (Dest::A, SourceRef::Constant(0.5))]
}

fn roughness() -> Vec<(Dest, SourceRef)> {
    vec![(Dest::L, SourceRef::Channel { channel: Channel::Roughness, component: 0 })]
}

#[test]
fn the_new_file_types_have_the_reference_bit_depths() {
    assert_eq!(FileFormat::Tiff.bit_depths(), &[8, 16, 32]);
    for f in [FileFormat::Png, FileFormat::Pgm, FileFormat::Psd] {
        assert_eq!(f.bit_depths(), &[8, 16], "{f:?}");
    }
    for f in [FileFormat::Bmp, FileFormat::Jpeg, FileFormat::Jng, FileFormat::Tga, FileFormat::Webp] {
        assert_eq!(f.bit_depths(), &[8], "{f:?}");
    }
    assert_eq!((FileFormat::Exr.default_depth(), FileFormat::Hdr.default_depth(), FileFormat::Psd.default_depth()), (32, 32, 8));
    assert!(FileFormat::Tiff.holds_float(32) && !FileFormat::Tiff.holds_float(16));
}

#[test]
fn pgm_is_a_binary_graymap() {
    let fx = Fx::new(&default_channels());
    let files = fx.render(&one_map(FileFormat::Pgm, 16, roughness()));
    let f = find(&files, "out.pgm");
    let header = b"P5\n64 64\n65535\n";
    assert!(f.bytes.starts_with(header));
    assert_eq!(f.bytes.len(), header.len() + 64 * 64 * 2);
    let first = u16::from_be_bytes([f.bytes[header.len()], f.bytes[header.len() + 1]]);
    assert!((i32::from(first) - 16384).abs() <= 2, "roughness 0.25: {first}");

    // Colour becomes its luminance, weighted in linear light, with a warning
    let mut color = one_map(FileFormat::Pgm, 8, rgba_half_alpha());
    color.preset.maps[0].file = "out_$colorSpace".into();
    let files = fx.render(&color);
    let f = find(&files, "out_sRGB.pgm");
    let header = b"P5\n64 64\n255\n";
    assert!(f.bytes.starts_with(header) && f.warnings.iter().any(|w| w.contains("luminance")), "{:?}", f.warnings);
    let [r, g, b] = fx.comp.value(Channel::BaseColor, 63, 0);
    let want = (linear_to_srgb(0.2126 * r + 0.7152 * g + 0.0722 * b) * 255.0).round();
    assert!((f32::from(f.bytes[header.len() + 63]) - want).abs() <= 1.0, "{} vs {want}", f.bytes[header.len() + 63]);

    // In another colour space the luminance is still that of the colour, not of its converted primaries
    color.preset.maps[0].bit_depth = 16;
    let opts = ExportOptions { color_space: Some(ColorSpace::AcesCg), ..color };
    let files = fx.render(&opts);
    let f = find(&files, "out_linear.pgm");
    assert!(f.warnings.iter().any(|warning| warning.contains("ACEScg") && warning.contains("cannot")), "{:?}", f.warnings);
    assert!(!f.warnings.iter().any(|warning| warning.contains("clamped")), "{:?}", f.warnings);
    let header = b"P5\n64 64\n65535\n";
    let at = header.len() + 63 * 2;
    let got = f32::from(u16::from_be_bytes([f.bytes[at], f.bytes[at + 1]])) / 65535.0;
    let want = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    assert!((got - want).abs() < 1e-3, "ACEScg luminance {got} vs {want}");

    // Gray + alpha only loses the alpha
    let la = vec![(Dest::L, SourceRef::Channel { channel: Channel::Roughness, component: 0 }), (Dest::A, SourceRef::Constant(0.5))];
    let f = &fx.render(&one_map(FileFormat::Pgm, 8, la))[0];
    assert!(f.warnings.iter().any(|w| w.contains("alpha")) && !f.warnings.iter().any(|w| w.contains("luminance")), "{:?}", f.warnings);
}

#[test]
fn psd_holds_every_map_as_a_layer_over_their_merged_image() {
    let fx = Fx::new(&default_channels());
    let mut png_options = ExportOptions::new(builtin_preset("glTF PBR Metal Roughness").unwrap());
    png_options.bit_depth_override = Some(8);
    let pngs = fx.render(&png_options);
    let mut options = png_options.clone();
    options.format_override = Some(FileFormat::Psd);

    let planned = list_outputs(&fx.project, 0, "sphere", &options).unwrap();
    let files = fx.render(&options);

    assert_eq!(planned.len(), 1, "one PSD for the texture set: {planned:?}");
    assert_eq!(planned[0].layers.len(), pngs.len());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "sphere_Body_Set.psd");
    let parsed = craft::psd::PsdFile::from_bytes(&files[0].bytes).unwrap();
    let layers: Vec<_> = parsed.iter_layers().collect();

    assert_eq!(layers.len(), pngs.len());

    // The file stacks bottom up, so the first map is the top layer
    for (layer, png) in layers.iter().rev().zip(&pngs) {
        assert_eq!(format!("{}.png", layer.name()), png.name);
        assert_eq!(layer.rgba8().unwrap().data, decode(png).to_rgba8().into_raw(), "{}: the layer holds the map's texels", png.name);
    }
    let top = layers.last().unwrap().rgba8().unwrap().data;

    assert!(top.as_chunks::<4>().0.iter().all(|texel| texel[3] == u8::MAX), "the base colour is opaque");
    assert_eq!(parsed.composite_rgba8().unwrap().data, top, "the merged image shows the opaque top layer");

    options.bit_depth_override = Some(16);
    let deep = &fx.render(&options)[0];

    assert_eq!(craft::psd::PsdFile::from_bytes(&deep.bytes).unwrap().header.depth, 16);
}

#[test]
fn psd_keeps_small_layers_at_the_requested_size() {
    let fx = Fx::new(&default_channels());
    let mut options = ExportOptions::new(builtin_preset("glTF PBR Metal Roughness").unwrap());
    options.format_override = Some(FileFormat::Psd);
    options.bit_depth_override = Some(8);
    options.maps.insert(0, MapOverride { size: Some(RES / 2), ..Default::default() });
    options.maps.insert(1, MapOverride { size: Some(RES / 4), ..Default::default() });

    let files = fx.render(&options);
    let psd = craft::psd::PsdFile::from_bytes(&files[0].bytes).unwrap();
    let layers: Vec<_> = psd.iter_layers().map(|layer| layer.rgba8().unwrap()).collect();
    let merged = psd.composite_rgba8().unwrap();

    assert_eq!((merged.width, merged.height), (RES, RES));
    assert_eq!(layers.iter().map(|layer| (layer.width, layer.height)).collect::<Vec<_>>(), [(RES, RES), (RES / 4, RES / 4), (RES / 2, RES / 2)]);
    let pixel = |x: u32, y: u32| ((y * RES + x) * 4) as usize;

    assert_eq!(&merged.data[..4], &layers[2].data[..4]);
    let outside_top_layers = pixel(RES - 1, 0);

    assert_eq!(&merged.data[outside_top_layers..outside_top_layers + 4], &layers[0].data[outside_top_layers..outside_top_layers + 4]);
}

#[test]
fn psd_folder_templates_become_layer_groups_of_one_file_not_folders() {
    let fx = Fx::new(&default_channels());
    let rough = |file: &str| gray_map(file, SourceRef::Channel { channel: Channel::Roughness, component: 0 });
    let preset = ExportPreset { name: "t".into(), maps: vec![rough("Body/$textureSet_Rough"), rough("Top/Inner/Leaf"), rough("Mask")] };
    let mut options = ExportOptions::new(preset);
    options.format_override = Some(FileFormat::Psd);

    let files = fx.render(&options);

    assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["sphere_Body_Set.psd"], "no folder for a PSD's layers");
    let parsed = craft::psd::PsdFile::from_bytes(&files[0].bytes).unwrap();
    let name = |node: &craft::psd::tree::LayerNode| parsed.layer(node.index()).unwrap().name();
    let tree = parsed.layer_tree();

    // The tree lists bottom up and the first map is the top layer
    let groups: Vec<_> = tree.iter().rev().filter(|node| node.is_group()).map(name).collect();

    assert_eq!(groups, ["Body", "Top"]);
    let body = tree.iter().find(|node| node.is_group() && name(node) == "Body").unwrap();

    assert_eq!(body.children().iter().map(name).collect::<Vec<_>>(), ["Body_Set_Rough"], "$textureSet is filled in inside a layer name");
    assert!(tree.iter().any(|node| !node.is_group() && name(node) == "Mask"));
}

#[test]
fn psd_layer_groups_follow_the_slashes_of_their_names() {
    let pixel = || craft::psd::PixelData::Rgba8(vec![10, 20, 30, 255]);
    let layers = ["Mask", "Body/Rough", "Body/Color", "Top/Inner/Leaf"].into_iter().map(|name| (name, (1, 1), pixel())).collect();

    let bytes = layered_psd::write_layers((1, 1), 8, layers, pixel()).unwrap();

    let parsed = craft::psd::PsdFile::from_bytes(&bytes).unwrap();
    let name = |node: &craft::psd::tree::LayerNode| parsed.layer(node.index()).unwrap().name();
    let tree = parsed.layer_tree();

    assert_eq!(
        tree.iter().map(|node| (name(node), node.is_group())).collect::<Vec<_>>(),
        [("Mask".to_string(), false), ("Body".to_string(), true), ("Top".to_string(), true)]
    );
    assert_eq!(tree[1].children().iter().map(name).collect::<Vec<_>>(), ["Rough", "Color"]);
    let inner = &tree[2].children()[0];

    assert!(inner.is_group() && name(inner) == "Inner");
    assert_eq!(inner.children().iter().map(name).collect::<Vec<_>>(), ["Leaf"]);
}

#[test]
fn an_export_size_that_scales_a_tall_set_past_the_largest_side_is_refused() {
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].set_size(RES, RES * 4);
    let mut options = one_map(FileFormat::Png, 8, roughness());
    options.size = Some(MAX_IMAGE_SIZE / 2);
    assert!(list_outputs(&fx.project, 0, "sphere", &options).is_err(), "the height would be twice the largest side");

    options.size = Some(MAX_IMAGE_SIZE / 4);
    assert_eq!(list_outputs(&fx.project, 0, "sphere", &options).unwrap().len(), 1, "a tall export within the largest side is kept");

    options.maps.insert(0, MapOverride { size: Some(MAX_IMAGE_SIZE / 2), ..MapOverride::default() });

    assert!(list_outputs(&fx.project, 0, "sphere", &options).is_err(), "a map's own size must pass the same limit");
    options.maps.get_mut(&0).unwrap().enabled = false;
    assert!(list_outputs(&fx.project, 0, "sphere", &options).unwrap().is_empty(), "a disabled map never allocates an image");
}

#[test]
fn a_psd_scaled_past_the_largest_side_leaves_the_sets_other_maps() {
    let mut fx = Fx::new(&default_channels());
    let (width, height) = (RES, RES * 4);
    fx.project.texture_sets[0].set_size(width, height);
    fx.comp = Composite::with_size(&default_channels(), width, height);
    fx.coverage.resize((width * height) as usize, true);

    let mut options = one_map(FileFormat::Png, 8, roughness());
    let mut psd = options.preset.maps[0].clone();
    (psd.file, psd.format, psd.bit_depth, psd.channels) = ("layered".into(), FileFormat::Psd, 8, rgba_half_alpha());
    options.preset.maps.push(psd);
    options.maps.insert(1, MapOverride { size: Some(MAX_IMAGE_SIZE / 2), ..MapOverride::default() });

    let files = render_maps(&fx.input(), &options).unwrap();

    assert_eq!(files.len(), 1);
    assert!(files[0].name.ends_with(".png"));
    assert_eq!(decode(&files[0]).dimensions(), (width, height));
    assert!(files[0].warnings.iter().any(|warning| is_set_warning(warning) && warning.contains(&MAX_IMAGE_SIZE.to_string())));
}

#[test]
fn psd_plan_rejects_a_version_one_atlas_over_its_dimension_limit() {
    let mut fx = Fx::new(&default_channels());

    // Eight tile columns make a 32768-wide atlas while the individual PSDs stay within budget
    fx.project.texture_sets[0].uv_tiles = vec![1001, 1008];
    let mut options = one_map(FileFormat::Psd, 8, roughness());
    options.size = Some(4096);
    options.atlas = true;

    let error = list_outputs(&fx.project, 0, "sphere", &options).unwrap_err();

    assert!(error.to_string().contains("PSD") && error.to_string().contains("32768"));
    options.atlas = false;
    assert_eq!(list_outputs(&fx.project, 0, "sphere", &options).unwrap().len(), 2);
}

#[test]
fn psd_plan_preserves_each_udim_suffix_after_truncating_the_stem() {
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].uv_tiles = vec![1001, 1002];
    let options = one_map(FileFormat::Psd, 8, roughness());
    let mesh_name = "a".repeat(MAX_STEM);

    let plan = list_outputs(&fx.project, 0, &mesh_name, &options).unwrap();

    assert_eq!(plan.len(), 2);
    for (file, tile) in plan.iter().zip([1001, 1002]) {
        assert!(file.name.ends_with(&format!(".{tile}.psd")), "{}", file.name);
        assert_eq!(file.udim_name.as_ref().unwrap().replace("<UDIM>", &tile.to_string()), file.name);
    }
}

#[test]
fn feedback_psd_long_mesh_names_keep_distinct_texture_sets_and_tiles() {
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].uv_tiles = vec![1001, 1002];
    let mut trim = fx.project.texture_sets[0].clone();
    trim.name = "Trim".into();
    fx.project.texture_sets.push(trim);
    let options = one_map(FileFormat::Psd, 8, roughness());

    let plan = list_set_outputs(&fx.project, &[0, 1], &"m".repeat(MAX_STEM), &options).unwrap();

    assert_eq!(plan.len(), 4, "both tiles of both sets must survive deduplication");
    for (set, file) in plan {
        let tile = file.tile.unwrap();
        let set_name = sanitize_file_stem(&fx.project.texture_sets[set].name);
        assert!(file.name.contains(&set_name), "{}", file.name);
        assert!(file.name.ends_with(&format!(".{tile}.psd")), "{}", file.name);
        assert_eq!(file.udim_name.unwrap().replace("<UDIM>", &tile.to_string()), file.name);
    }
}

#[test]
fn long_psd_names_in_other_alphabets_are_cut_between_characters() {
    let mut fx = Fx::new(&default_channels());
    let mut other = fx.project.texture_sets[0].clone();
    // Disambiguating suffixes meet the multibyte character at the stem boundary
    (fx.project.texture_sets[0].name, other.name) = ("x\u{e9}".into(), "X\u{c9}".into());
    fx.project.texture_sets.push(other);
    let options = one_map(FileFormat::Psd, 8, roughness());
    let near_the_limit = "\u{8eab}".repeat(65);
    let past_the_limit = "\u{1f600}".repeat(60);

    for mesh in [near_the_limit, past_the_limit] {
        let plan = list_set_outputs(&fx.project, &[0, 1], &mesh, &options).unwrap();

        assert_eq!(plan.len(), 2, "both sets keep a file");
        assert!(!same_file_name(&plan[0].1.name, &plan[1].1.name));
        for (_, file) in plan {
            let stem = file.name.strip_suffix(".psd").unwrap();
            assert_eq!(sanitize_file_path(stem), stem, "writing the file accepts the name: {} bytes", stem.len());
        }
    }

    // A name cut to fit still says which texture set it holds
    fx.project.texture_sets.truncate(1);
    let plan = list_outputs(&fx.project, 0, &"\u{1f600}".repeat(60), &options).unwrap();
    assert!(plan[0].name.contains("x\u{e9}"), "{}", plan[0].name);
}

#[test]
fn feedback_reserved_export_stem_remains_bounded_and_idempotent() {
    let raw = format!("CON.{}", "x".repeat(MAX_STEM));

    let sanitized = sanitize_file_stem(&raw);

    assert!(sanitized.starts_with("_CON."));
    assert!(sanitized.len() <= MAX_STEM, "{} bytes", sanitized.len());
    assert_eq!(sanitize_file_stem(&sanitized), sanitized);
}

#[test]
fn feedback_psd_dithering_tracks_the_document_depth() {
    let fx = Fx::new(&default_channels());
    let mut options = one_map(FileFormat::Psd, 8, roughness());
    options.dither = true;
    let mut second = options.preset.maps[0].clone();
    second.file = "second".into();
    options.preset.maps.push(second);
    options.maps.insert(1, MapOverride { dither: Some(false), ..MapOverride::default() });

    let plan = list_outputs(&fx.project, 0, "sphere", &options).unwrap();

    assert!(plan[0].dither && plan[0].layers[0].dither && !plan[0].layers[1].dither);

    options.preset.maps[1].bit_depth = 16;
    let plan = list_outputs(&fx.project, 0, "sphere", &options).unwrap();

    assert_eq!(plan[0].bit_depth, 16);
    assert!(!plan[0].dither && plan[0].layers.iter().all(|layer| !layer.dither));
    assert!(plan[0].warnings.iter().any(|warning| warning.contains("dithering") && warning.contains("16-bit")));
}

#[test]
fn feedback_psd_rejects_large_working_set_during_planning() {
    let fx = Fx::new(&default_channels());
    let mut options = one_map(FileFormat::Psd, 8, rgba_half_alpha());
    options.size = Some(8192);

    let error = plan_outputs(&fx.project, 0, "sphere", &options, PsdBudget::WEB).unwrap_err();

    assert!(error.to_string().contains("working memory"), "{error}");
    options.size = Some(4096);
    assert!(plan_outputs(&fx.project, 0, "sphere", &options, PsdBudget::WEB).is_ok());
}

#[test]
fn a_native_export_plans_psds_a_browser_tab_cannot_hold() {
    let mut fx = Fx::new(&default_channels());
    let mut one = one_map(FileFormat::Psd, 8, rgba_half_alpha());
    one.size = Some(MAX_IMAGE_SIZE / 2);
    let mut separate = ExportOptions::new(builtin_preset("Separate maps").unwrap());
    separate.format_override = Some(FileFormat::Psd);
    separate.size = Some(4096);
    fx.project.texture_sets[0].uv_tiles = (1001..1005).collect();

    let plans = [list_outputs(&fx.project, 0, "sphere", &one), list_outputs(&fx.project, 0, "sphere", &separate)];

    for plan in plans {
        let plan = plan.unwrap();
        assert!(!plan.is_empty() && plan.iter().all(|file| file.format == FileFormat::Psd), "{plan:?}");
    }
    assert!(list_set_outputs(&fx.project, &[0], "sphere", &separate).is_ok(), "a desktop batch holds every tile's PSD");
}

#[test]
fn a_psd_that_cannot_be_planned_leaves_the_sets_other_maps() {
    let fx = Fx::new(&default_channels());
    let mut options = one_map(FileFormat::Png, 8, roughness());
    let mut psd = options.preset.maps[0].clone();
    (psd.file, psd.format, psd.bit_depth, psd.channels) = ("layered".into(), FileFormat::Psd, 16, rgba_half_alpha());
    options.preset.maps.push(psd);
    options.size = Some(MAX_IMAGE_SIZE);

    let plan = list_outputs(&fx.project, 0, "sphere", &options).unwrap();

    assert!(plan.len() == 1 && plan[0].format == FileFormat::Png, "{plan:?}");
    assert!(plan[0].warnings.iter().any(|warning| warning.contains(".psd") && warning.contains("2 GiB")), "{:?}", plan[0].warnings);
}

#[test]
fn psd_plan_counts_every_layer_against_the_version_one_byte_limit() {
    let fx = Fx::new(&default_channels());
    let mut options = one_map(FileFormat::Psd, 16, rgba_half_alpha());
    options.size = Some(16_384);

    let error = list_outputs(&fx.project, 0, "sphere", &options).unwrap_err();

    assert!(error.to_string().contains("PSD") && error.to_string().contains("2 GiB"), "{error}");
    options.size = Some(8192);
    let layer_size = (8192, 8192);
    for copy in ["second", "third"] {
        assert!(check_psd_size(std::iter::repeat_n(layer_size, options.preset.maps.len()), 0, 16).is_ok());
        let mut map = options.preset.maps[0].clone();
        map.file = copy.into();
        options.preset.maps.push(map);
    }
    let error = list_outputs(&fx.project, 0, "sphere", &options).unwrap_err();

    assert!(error.to_string().contains("3 maps") && error.to_string().contains("2 GiB"), "{error}");
}

#[test]
fn psd_byte_limit_includes_the_merged_image_and_keeps_separate_tiles_valid() {
    // One RGBA16 layer and the merged image: 87360 bytes over 2 GiB, a row less 87424 bytes below
    let (width, height) = (10_924, 12_287);

    assert!(check_psd_size([(width, height)], 0, 16).is_err());
    assert!(check_psd_size([(width, height - 1)], 0, 16).is_ok());

    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].uv_tiles = vec![1001, 1003, 1011];
    let mut options = one_map(FileFormat::Psd, 16, rgba_half_alpha());
    options.size = Some(8192);
    options.atlas = true;

    let error = list_outputs(&fx.project, 0, "sphere", &options).unwrap_err();

    assert!(error.to_string().contains("2 GiB"), "{error}");
    options.size = Some(4096);
    assert!(plan_outputs(&fx.project, 0, "sphere", &options, PsdBudget::WEB).unwrap_err().to_string().contains("working memory"));
    options.atlas = false;
    assert_eq!(list_outputs(&fx.project, 0, "sphere", &options).unwrap().len(), 3);
}

#[test]
fn psd_rejects_a_composite_with_a_different_size_from_the_plan() {
    let mut fx = Fx::new(&default_channels());
    let source_size = RES * 2;
    fx.comp = Composite::new(&default_channels(), source_size);
    fx.coverage.resize((source_size * source_size) as usize, true);
    let options = one_map(FileFormat::Psd, 8, roughness());

    let error = render_maps(&fx.input(), &options).unwrap_err();

    assert!(error.to_string().contains("does not match the planned texture set size"), "{error}");
}

#[test]
fn jng_has_jpeg_colour_and_lossless_alpha() {
    use std::io::Read;
    let fx = Fx::new(&default_channels());
    let f = &fx.render(&one_map(FileFormat::Jng, 8, rgba_half_alpha()))[0];
    assert!(f.name.ends_with(".jng"));
    let b = &f.bytes;
    assert_eq!(&b[0..8], &[0x8B, b'J', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    // Walk the chunks, checking each CRC
    let mut at = 8;
    let mut chunks = Vec::new();
    while at < b.len() {
        let len = u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        let kind = &b[at + 4..at + 8];
        let data = &b[at + 8..at + 8 + len];
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        assert_eq!(crc.sum(), u32::from_be_bytes(b[at + 8 + len..at + 12 + len].try_into().unwrap()), "{}", String::from_utf8_lossy(kind));
        chunks.push((String::from_utf8_lossy(kind).into_owned(), data.to_vec()));
        at += 12 + len;
    }
    let names: Vec<&str> = chunks.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["JHDR", "IDAT", "JDAT", "IEND"]);
    let jhdr = &chunks[0].1;
    assert_eq!(&jhdr[8..], &[14, 8, 8, 0, 8, 0, 0, 0], "colour + alpha, 8-bit JPEG, 8-bit deflate alpha");
    let jpeg = image::load_from_memory_with_format(&chunks[2].1, ImageFormat::Jpeg).unwrap();
    assert_eq!(jpeg.dimensions(), (64, 64));
    let mut alpha = Vec::new();
    flate2::read::ZlibDecoder::new(&chunks[1].1[..]).read_to_end(&mut alpha).unwrap();
    assert_eq!(alpha.len(), 64 * 65);
    assert!(alpha.chunks(65).all(|row| row[0] == 0 && row[1..].iter().all(|a| *a == 128)));

    // Gray without alpha: no alpha chunk
    let gray = &fx.render(&one_map(FileFormat::Jng, 8, roughness()))[0];
    assert_eq!(gray.bytes[8 + 8 + 8], 8, "gray colour type");
    assert!(!gray.bytes.windows(4).any(|w| w == b"IDAT"));
}

#[test]
fn tiff_32f_holds_linear_floats() {
    let fx = Fx::new(&default_channels());
    let f = &fx.render(&one_map(FileFormat::Tiff, 32, roughness()))[0];
    let img = decode(f).to_rgb32f();
    assert!((img.get_pixel(5, 5)[0] - 0.25).abs() < 1e-3, "{:?}", img.get_pixel(5, 5));
    let colour = &fx.render(&one_map(FileFormat::Tiff, 32, rgba_half_alpha()))[0];
    let img = decode(colour).to_rgba32f();
    let v = fx.comp.value(Channel::BaseColor, 40, 10);
    assert!((img.get_pixel(40, 10)[0] - v[0]).abs() < 1e-3, "colour stays linear: {:?} vs {v:?}", img.get_pixel(40, 10));
    assert_eq!(img.get_pixel(40, 10)[3], 0.5);
}

#[test]
fn float_tiff_marks_straight_alpha_and_preserves_the_color_profile() {
    use craft::image_codecs::{ExtraSampleKind, tiff_info};

    let fx = Fx::new(&default_channels());
    let options = ExportOptions { color_space: Some(ColorSpace::Srgb), ..one_map(FileFormat::Tiff, 32, rgba_half_alpha()) };
    let files = fx.render(&options);
    let bytes = &files[0].bytes;

    assert_eq!(tiff_info(bytes).unwrap().pages[0].extra_samples, [ExtraSampleKind::UnassociatedAlpha]);
    assert_eq!(embedded_icc(FileFormat::Tiff, bytes), crate::icc::profile(ColorSpace::Srgb));
    let pixel = decode(&files[0]).to_rgba32f().get_pixel(40, 10).0;
    assert!((pixel[0] - linear_to_srgb(fx.comp.value(Channel::BaseColor, 40, 10)[0])).abs() < 1e-3);
    assert_eq!(pixel[3], 0.5);

    let mut gray_alpha = roughness();
    gray_alpha.push((Dest::A, SourceRef::Constant(0.75)));
    let files = fx.render(&one_map(FileFormat::Tiff, 32, gray_alpha));
    let file = &files[0];

    assert_eq!(tiff_info(&file.bytes).unwrap().pages[0].extra_samples, [ExtraSampleKind::UnassociatedAlpha]);
    assert_eq!(embedded_icc(FileFormat::Tiff, &file.bytes), None);
    let pixel = decode(file).to_rgba32f().get_pixel(5, 5).0;
    assert!((pixel[0] - 0.25).abs() < 1e-3);
    assert_eq!(pixel, [pixel[0], pixel[0], pixel[0], 0.75]);
}

#[test]
fn dithering_is_ordered_and_keeps_the_average() {
    let fx = Fx::new(&default_channels());
    let plain = one_map(FileFormat::Png, 8, rgba_half_alpha());
    let dithered = ExportOptions { dither: true, ..plain.clone() };
    let a = decode(&fx.render(&plain)[0]).to_rgba8();
    let b = decode(&fx.render(&dithered)[0]).to_rgba8();
    assert_ne!(a, b);
    assert_eq!(b, decode(&fx.render(&dithered)[0]).to_rgba8(), "the same pattern on every export");
    let mean = |img: &image::RgbaImage| img.pixels().map(|p| f64::from(p[0])).sum::<f64>() / 4096.0;
    assert!((mean(&a) - mean(&b)).abs() < 0.6, "{} vs {}", mean(&a), mean(&b));

    // A map's own setting wins, and 16-bit files are never dithered
    let mut own = dithered.clone();
    own.maps.insert(0, MapOverride { dither: Some(false), ..MapOverride::default() });
    assert_eq!(decode(&fx.render(&own)[0]).to_rgba8(), a);
    let wide = ExportOptions { bit_depth_override: Some(16), ..dithered.clone() };
    assert!(list_outputs(&fx.project, 0, "sphere", &wide).unwrap().iter().all(|p| !p.dither));
}

#[test]
fn padding_past_a_seam_takes_the_far_island_except_for_normals() {
    // Two islands of one 3D edge: the left one's right side (x = 12) is the right one's left side (x = 20)
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].uv_padding = UvPaddingMode::Space3d;
    fx.coverage = (0..RES * RES).map(|i| matches!(i % RES, 4..=11 | 20..=27)).collect();
    fx.set_all(Channel::Roughness, |x, _| [if x < 16 { 0.2 } else { 0.8 }; 3]);
    fx.set_all(Channel::Normal, |x, _| if x < 16 { [0.3, 0.5, 0.9] } else { [0.7, 0.5, 0.9] });
    let at = |x: f32, y: f32| texturecraft_geom::glam::Vec2::new(x, y) / RES as f32;
    let left = texturecraft_geom::UvSeamSide { triangle: 0, start: at(12.0, 0.0), end: at(12.0, 64.0), interior: at(4.0, 0.0) };
    let right = texturecraft_geom::UvSeamSide { triangle: 1, start: at(20.0, 0.0), end: at(20.0, 64.0), interior: at(28.0, 0.0) };
    let triangles: Vec<_> = (0..RES * RES)
        .map(|pixel| match pixel % RES {
            4..=11 => 0,
            20..=27 => 1,
            _ => texturecraft_geom::NO_TRI,
        })
        .collect();
    let mesh = texturecraft_geom::primitives::plane(1.0, 1);
    let partition = texturecraft_geom::TrianglePartition::new(&mesh, 0, |_, _| Vec::<u32>::new());
    let seams = SeamPaddingInput::new(vec![texturecraft_geom::UvSeam { sides: [left, right] }], &triangles, partition);
    let bent: Vec<f32> = (0..RES * RES).flat_map(|i| if i % RES < 16 { [0.3, 0.5, 0.9] } else { [0.7, 0.5, 0.9] }).collect();
    fx.baked = BakedMaps { resolution: RES, maps: [(BakedMap::BentNormal, std::sync::Arc::new(bent))].into() };
    fx.project.texture_sets[0].baked.insert(BakedMap::BentNormal);
    let normal_x = SourceRef::Channel { channel: Channel::Normal, component: 0 };
    let bent_x = SourceRef::Baked { map: BakedMap::BentNormal, component: 0 };
    let mut options = one_map(FileFormat::Png, 16, vec![(Dest::R, roughness()[0].1.clone()), (Dest::G, normal_x), (Dest::B, bent_x)]);
    options.padding = Padding::Dilation(4);
    let render = |fx: &Fx| decode(&render_maps(&ExportInput { seams: Some(&seams), ..fx.input() }, &options).unwrap()[0]).to_rgb16();

    // Just right of the left island: roughness continues from the right island, the normal and bent normal stay the left island's
    let space_3d = render(&fx);
    let (outside, near, far) = (space_3d.get_pixel(13, 30), space_3d.get_pixel(8, 30), space_3d.get_pixel(24, 30));
    assert_eq!((outside[0], outside[1], outside[2]), (far[0], near[1], near[2]));

    fx.project.texture_sets[0].uv_padding = UvPaddingMode::Space2d;
    let space_2d = render(&fx);
    assert_eq!(space_2d.get_pixel(13, 30), space_2d.get_pixel(8, 30));
}

#[test]
fn diffusion_padding_fills_beyond_the_dilation_smoothly() {
    let mut fx = Fx::new(&default_channels());
    fx.set_all(Channel::Roughness, |_, y| [if y < RES / 2 { 0.2 } else { 0.8 }; 3]);
    fx.coverage = (0..RES * RES).map(|i| i % RES < 16).collect();
    let mut dil = one_map(FileFormat::Png, 16, roughness());
    dil.padding = Padding::Dilation(2);
    let mut dif = dil.clone();
    dif.padding = Padding::DilationDiffusion(2);
    let a = decode(&fx.render(&dil)[0]).to_luma16();
    let b = decode(&fx.render(&dif)[0]).to_luma16();
    for y in [0, 20, 40, 63] {
        for x in 0..18 {
            assert_eq!(a.get_pixel(x, y), b.get_pixel(x, y), "islands and the dilated ring are unchanged at ({x},{y})");
        }
        assert_eq!(a.get_pixel(40, y)[0], 0, "plain dilation leaves the rest empty");
    }

    // Near the island the fill favours its row colour and blends farther away
    let v = |x, y| f32::from(b.get_pixel(x, y)[0]) / 65535.0;
    assert!(v(19, 2) < 0.35 && v(19, 61) > 0.65, "{} {}", v(19, 2), v(19, 61));
    for y in 0..64 {
        for x in 18..64 {
            assert!((0.19..=0.81).contains(&v(x, y)), "({x},{y}) {}", v(x, y));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn folder_templates_write_their_folders_inside_the_output_directory() {
    let fx = Fx::new(&default_channels());
    let dir = std::env::temp_dir().join(format!("tc-formats-export-folders-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let rough = |file: &str| gray_map(file, SourceRef::Channel { channel: Channel::Roughness, component: 0 });
    let preset = ExportPreset { name: "t".into(), maps: vec![rough("$project.ts/$textureSet/roughness"), rough("Roughness/$textureSet_Roughness")] };
    let files = fx.render(&ExportOptions::new(preset));

    write_files(&files, &dir).unwrap();

    assert!(dir.join("My_Project.ts/Body_Set/roughness.png").is_file(), "{:?}", files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>());
    assert!(dir.join("Roughness/Body_Set_Roughness.png").is_file());
    for name in ["../evil.png", "/evil.png", "a//evil.png", r"a\evil.png"] {
        let evil = ExportedFile { name: name.into(), ..files[0].clone() };
        assert!(write_files(&[evil], &dir).is_err(), "{name}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn file_names_in_different_folders_do_not_collide_and_the_same_path_does() {
    let fx = Fx::new(&default_channels());
    let rough = |file: &str| gray_map(file, SourceRef::Channel { channel: Channel::Roughness, component: 0 });
    let preset = ExportPreset { name: "t".into(), maps: vec![rough("a/x"), rough("b/x"), rough("A/x")] };

    let names: Vec<String> = list_outputs(&fx.project, 0, "sphere", &ExportOptions::new(preset)).unwrap().into_iter().map(|p| p.name).collect();

    assert_eq!(names, ["a/x.png", "b/x.png", "A/x_2.png"]);
}

/// A set whose channels hold distinct constants, to see where a template writes each of them
fn packing_fixture() -> Fx {
    let mut channels = default_channels();
    channels.extend([Channel::AmbientOcclusion, Channel::Opacity, Channel::Emissive]);
    let mut fx = Fx::new(&channels);
    fx.set_all(Channel::AmbientOcclusion, |_, _| [0.6; 3]);
    fx.set_all(Channel::Roughness, |_, _| [0.4; 3]);
    fx.set_all(Channel::Metallic, |_, _| [0.8; 3]);
    fx.set_all(Channel::Opacity, |_, _| [0.9; 3]);
    fx.set_all(Channel::Emissive, |_, _| [0.3; 3]);
    fx
}

/// The 8-bit value of an image position as RGBA
fn pixel(file: &ExportedFile) -> [i32; 4] {
    decode(file).to_rgba8().get_pixel(3, 3).0.map(i32::from)
}

fn byte(value: f32) -> i32 {
    (value * 255.0).round() as i32
}

fn assert_close(actual: [i32; 4], expected: [i32; 4], what: &str) {
    assert!(actual.iter().zip(expected).all(|(a, e)| (a - e).abs() <= 1), "{what}: {actual:?} instead of {expected:?}");
}

#[test]
fn packed_templates_write_occlusion_roughness_and_metallic_where_the_spec_says() {
    let fx = packing_fixture();
    let expected = [byte(0.6), byte(0.4), byte(0.8)];

    for (template, file) in
        [("glTF PBR Metal Roughness", "OcclusionRoughnessMetallic"), ("Unreal Engine (Packed)", "OcclusionRoughnessMetallic"), ("Godot 4 (ORM)", "orm")]
    {
        let files = fx.render_preset(template);

        let [r, g, b, _] = pixel(find(&files, file));
        assert_close([r, g, b, 0], [expected[0], expected[1], expected[2], 0], &format!("{template}: R occlusion, G roughness, B metallic"));
    }
}

#[test]
fn unity_templates_write_smoothness_in_the_alpha_of_the_metallic_map() {
    let fx = packing_fixture();
    let smoothness = byte(1.0 - 0.4);

    let hdrp = pixel(find(&fx.render_preset("Unity HDRP (Mask Map)"), "MaskMap"));
    let urp = pixel(find(&fx.render_preset("Unity URP Lit (Metallic Smoothness)"), "MetallicMap"));

    assert_close(hdrp, [byte(0.8), byte(0.6), 0, smoothness], "HDRP mask map: R metallic, G occlusion, B detail mask, A smoothness");
    assert_close(urp, [byte(0.8), 0, 0, smoothness], "URP metallic map: R metallic, A smoothness");
}

#[test]
fn the_usd_preview_surface_template_writes_one_map_per_input_named_like_it() {
    let fx = packing_fixture();

    let files = fx.render_preset("USD Preview Surface (separate maps)");

    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    for (input, expected) in [("roughness", byte(0.4)), ("metallic", byte(0.8)), ("occlusion", byte(0.6)), ("opacity", byte(0.9))] {
        let file = find(&files, &format!("_{input}.png"));
        assert_eq!(decode(file).color(), image::ColorType::L8, "{input} is one 8-bit channel: {names:?}");
        assert_close(pixel(file), [expected, expected, expected, 255], input);
    }
    for input in ["diffuseColor", "emissiveColor", "normal"] {
        assert_eq!(decode(find(&files, &format!("_{input}.png"))).color(), image::ColorType::Rgb8, "{input} is a colour map: {names:?}");
    }
    assert!(!names.iter().any(|name| name.contains("clearcoat")), "sets without the coat write no coat maps: {names:?}");
}

#[test]
fn only_the_unreal_template_writes_a_directx_normal_map() {
    let mut fx = packing_fixture();
    let tilt = Vec3::new(0.3, 0.4, 0.0);
    let tilt = Vec3::new(tilt.x, tilt.y, (1.0 - tilt.length_squared()).sqrt());
    fx.set_all(Channel::Normal, |_, _| (tilt * 0.5 + Vec3::splat(0.5)).to_array());
    let open_gl_green = byte(tilt.y * 0.5 + 0.5);

    for (template, file, flipped) in [
        ("glTF PBR Metal Roughness", "_Normal.png", false),
        ("Unreal Engine (Packed)", "_Normal.png", true),
        ("Unity HDRP (Mask Map)", "_Normal.png", false),
        ("Unity URP Lit (Metallic Smoothness)", "NormalMap", false),
        ("Godot 4 (ORM)", "normal", false),
        ("USD Preview Surface (separate maps)", "_normal.png", false),
    ] {
        let green = pixel(find(&fx.render_preset(template), file))[1];

        let want = if flipped { 255 - open_gl_green } else { open_gl_green };
        assert!((green - want).abs() <= 1, "{template}: green {green} instead of {want}");
    }
}

#[test]
fn spec_templates_write_8_bit_png_files_with_the_expected_colour_encoding() {
    let fx = packing_fixture();
    let base = fx.comp.value(Channel::BaseColor, 3, 3).map(|v| byte(linear_to_srgb(v)));

    for template in ["glTF PBR Metal Roughness", "Unreal Engine (Packed)", "Unity HDRP (Mask Map)", "Unity URP Lit (Metallic Smoothness)", "Godot 4 (ORM)"] {
        let files = fx.render_preset(template);

        let color = files.iter().find(|f| ["BaseColor", "BaseMap", "albedo"].iter().any(|stem| f.name.contains(stem))).unwrap();

        assert!(files.iter().all(|f| f.name.ends_with(".png")), "{template}: {:?}", files.iter().map(|f| &f.name).collect::<Vec<_>>());
        let [r, g, b, a] = pixel(color);
        assert_close([r, g, b, 0], [base[0], base[1], base[2], 0], &format!("{template}: sRGB-encoded base color"));
        assert!((a - byte(0.9)).abs() <= 1, "{template}: opacity in alpha");
    }
}

#[test]
fn a_slash_in_a_project_or_texture_set_name_does_not_make_a_folder() {
    let mut fx = Fx::new(&default_channels());
    fx.project.name = "Wood/Oak".into();
    fx.project.texture_sets[0].name = "Body/Hull".into();
    let preset =
        ExportPreset { name: "t".into(), maps: vec![gray_map("$project_$textureSet", SourceRef::Channel { channel: Channel::Roughness, component: 0 })] };

    let names: Vec<String> = list_outputs(&fx.project, 0, "sphere", &ExportOptions::new(preset)).unwrap().into_iter().map(|p| p.name).collect();

    assert_eq!(names, ["Wood_Oak_Body_Hull.png"]);
}

#[test]
fn file_and_folder_ancestor_conflicts_are_rejected_before_writing() {
    let fx = Fx::new(&default_channels());
    let rough = |file: &str| gray_map(file, SourceRef::Channel { channel: Channel::Roughness, component: 0 });
    for maps in [vec![rough("a"), rough("a.png/b")], vec![rough("a.png/b"), rough("A")]] {
        let preset = ExportPreset { name: "t".into(), maps };
        assert!(list_outputs(&fx.project, 0, "sphere", &ExportOptions::new(preset)).is_err());
    }

    let ok = ExportPreset { name: "t".into(), maps: vec![rough("a/x"), rough("b/x")] };
    let valid_files = fx.render(&ExportOptions::new(ok));
    assert_eq!(valid_files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["a/x.png", "b/x.png"]);

    #[cfg(not(target_arch = "wasm32"))]
    {
        let dir = std::env::temp_dir().join(format!("tc-formats-conflict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_a = ExportedFile { name: "a.png".into(), ..valid_files[0].clone() };
        let nested_b = ExportedFile { name: "a.png/b.png".into(), ..valid_files[1].clone() };
        let upper_a = ExportedFile { name: "A.PNG".into(), ..valid_files[0].clone() };
        for pair in [[file_a, nested_b.clone()], [nested_b, upper_a]] {
            assert!(write_files(&pair, &dir).is_err());
            assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "conflict must not create folders or files");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
#[test]
fn folder_templates_reject_symlink_escapes_before_creating_subfolders() {
    let fx = Fx::new(&default_channels());
    let files = fx.render_preset("Unreal Engine (Packed)");
    let base = std::env::temp_dir().join(format!("tc-formats-symlink-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("out");
    let outside = base.join("outside");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();

    let nested = ExportedFile { name: "link/new/map.png".into(), ..files[0].clone() };
    assert!(write_files(&[nested], &dir).is_err());
    assert!(!outside.join("new").exists(), "must not create directories through an escaping symlink");

    let direct = ExportedFile { name: "link/map.png".into(), ..files[0].clone() };
    assert!(write_files(&[direct], &dir).is_err());
    assert!(!outside.join("map.png").exists());

    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
#[test]
fn folder_templates_reject_in_tree_symlink_aliases() {
    let fx = Fx::new(&default_channels());
    let files = fx.render_preset("Unreal Engine (Packed)");
    let dir = std::env::temp_dir().join(format!("tc-formats-symlink-alias-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::os::unix::fs::symlink(dir.join("a"), dir.join("b")).unwrap();

    let one = ExportedFile { name: "a/map.png".into(), ..files[0].clone() };
    let two = ExportedFile { name: "b/map.png".into(), ..files[1].clone() };
    assert!(write_files(&[one, two], &dir).is_err());
    assert!(!dir.join("a").join("map.png").exists());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn write_files_accepts_a_long_nested_folder_and_stem() {
    let fx = Fx::new(&default_channels());
    let files = fx.render_preset("Unreal Engine (Packed)");
    let folder = "a".repeat(200);
    let stem = "b".repeat(200);
    let name = format!("{folder}/{stem}.png");
    let dir = std::env::temp_dir().join(format!("tc-formats-export-long-nested-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = write_files(&[ExportedFile { name: name.clone(), ..files[0].clone() }], &dir).unwrap();
    assert_eq!(paths, [dir.join(&folder).join(format!("{stem}.png"))]);
    assert!(paths[0].is_file());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_small_memory_budget_encodes_one_file_at_a_time_and_a_big_one_all_at_once() {
    // The plan covers every file in order; a batch of several files fits the budget, a file over it still gets a batch
    let file_bytes = [40, 30, 20, 500, 10];
    for budget in [0, 60, 100, u64::MAX] {
        let batches = plan_encode_batches(&file_bytes, budget);

        assert_eq!(batches.iter().flat_map(|batch| batch.clone()).collect::<Vec<_>>(), (0..file_bytes.len()).collect::<Vec<_>>());
        assert!(batches.iter().filter(|batch| batch.len() > 1).all(|batch| file_bytes[batch.clone()].iter().sum::<u64>() <= budget));
    }
    assert!(plan_encode_batches(&file_bytes, 0).iter().all(|batch| batch.len() == 1));
    assert_eq!(plan_encode_batches(&file_bytes, u64::MAX).len(), 1);

    // The files reach the sink in those batches and are the same files either way
    let fx = Fx::new(&default_channels());
    let options = ExportOptions::new(builtin_preset("Unreal Engine (Packed)").unwrap());
    let stream = |budget_bytes: u64| {
        let planned = list_outputs(&fx.project, 0, "sphere", &options).unwrap();
        let mut batches = Vec::new();
        render_planned_maps_streaming(&fx.input(), &options, planned, budget_bytes, &mut |files| {
            batches.push(files);
            Ok(())
        })
        .unwrap();
        batches
    };
    let one_at_a_time = stream(0);
    let all_at_once = stream(u64::MAX);

    assert!(one_at_a_time.len() > 1 && one_at_a_time.iter().all(|batch| batch.len() == 1), "each file is handed over before the next renders");
    assert_eq!(all_at_once.len(), 1);
    assert_eq!(one_at_a_time.concat(), all_at_once.concat());
    assert_eq!(one_at_a_time.concat(), fx.render(&options));
}

#[test]
fn map_preview_bounds_the_longer_side_of_a_tall_atlas() {
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].uv_tiles = vec![1001, 1031];
    fx.comp = Composite::with_size(&default_channels(), RES, RES * 4);
    fx.coverage.resize((RES * RES * 4) as usize, true);
    let options = one_map(FileFormat::Png, 8, roughness());
    let max_side = 32;

    let preview = MapPreview::sample(&fx.input(), &options, 0, max_side).unwrap().unwrap();

    assert_eq!(preview.height, max_side);
    assert_eq!(preview.width * 4, preview.height);
    assert_eq!(preview.pixels.len(), (preview.width * preview.height) as usize);
}

#[test]
fn a_map_preview_is_no_larger_than_the_maps_own_size() {
    let fx = Fx::new(&default_channels());
    let mut options = one_map(FileFormat::Png, 8, roughness());
    let own = RES / 4;
    options.maps.insert(0, MapOverride { size: Some(own), ..MapOverride::default() });
    let file = decode(&fx.render(&options)[0]);

    let preview = MapPreview::sample(&fx.input(), &options, 0, RES).unwrap().unwrap();

    assert_eq!((preview.width, preview.height), file.dimensions(), "the preview shows the file at its own size");
    options.size = Some(RES / 2);
    options.maps.clear();
    let export_sized = MapPreview::sample(&fx.input(), &options, 0, RES).unwrap().unwrap();

    assert!(export_sized.width > preview.width && export_sized.width < RES, "the export size bounds a map without its own");
}

#[test]
fn a_map_preview_holds_the_values_its_file_stores() {
    let mut fx = Fx::new(&default_channels());
    fx.set_all(Channel::Metallic, |x, _| [x as f32 / 63.0; 3]);
    fx.set_all(Channel::Roughness, |_, y| [y as f32 / 63.0; 3]);
    let mut options = ExportOptions::new(builtin_preset("Unity HDRP (Mask Map)").unwrap());
    let mask = options.preset.maps.iter().position(|map| map.file.contains("MaskMap")).unwrap();
    let base = options.preset.maps.iter().position(|map| map.file.contains("BaseMap")).unwrap();
    options.preset.maps[mask].inverted.push(Dest::R);
    let files = fx.render(&options);

    // The packed data map, one channel inverted, and the sRGB colour map
    for (index, suffix) in [(mask, "MaskMap"), (base, "BaseMap")] {
        let file = decode(find(&files, suffix));
        let preview = MapPreview::sample(&fx.input(), &options, index, RES).unwrap().unwrap();

        assert_eq!((preview.width, preview.height), file.dimensions());
        assert_eq!(preview.channels.len(), usize::from(file.color().channel_count()), "{suffix}");
        assert!(preview.pixels == file.into_bytes(), "{suffix}: the preview shows what the file stores");
    }

    let small = MapPreview::sample(&fx.input(), &options, mask, 8).unwrap().unwrap();

    assert!(small.width < RES && small.pixels.len() == (small.width * small.height) as usize * 4, "a smaller preview samples the same map");
    assert!(MapPreview::sample(&fx.input(), &options, options.preset.maps.len(), 8).is_err(), "a map the template doesn't have is an error");
}

#[test]
fn feedback_jpeg_previews_omit_the_alpha_channel() {
    let fx = Fx::new(&default_channels());
    let mut gray_alpha = roughness();
    gray_alpha.push((Dest::A, SourceRef::Constant(0.5)));

    for (channels, expected) in [(gray_alpha, vec![Dest::L]), (rgba_half_alpha(), vec![Dest::R, Dest::G, Dest::B])] {
        let mut options = one_map(FileFormat::Png, 8, channels);
        let png_preview = MapPreview::sample(&fx.input(), &options, 0, 16).unwrap().unwrap();
        options.maps.insert(0, MapOverride { format: Some(FileFormat::Jpeg), ..MapOverride::default() });

        let jpeg_preview = MapPreview::sample(&fx.input(), &options, 0, 16).unwrap().unwrap();
        let jpeg = decode(&fx.render(&options)[0]);

        assert_eq!(jpeg_preview.channels, expected);
        assert_eq!(jpeg_preview.channels.len(), usize::from(jpeg.color().channel_count()));
        let colors: Vec<_> = png_preview.pixels.chunks_exact(png_preview.channels.len()).flat_map(|pixel| pixel[..expected.len()].iter().copied()).collect();
        assert_eq!(jpeg_preview.pixels, colors);
    }
}

#[test]
fn webp_preview_matches_the_exported_channels_and_samples() {
    let fx = Fx::new(&default_channels());
    let mut gray_alpha = roughness();
    gray_alpha.push((Dest::A, SourceRef::Constant(0.5)));
    let mut rgb = rgba_half_alpha();
    rgb.retain(|(dest, _)| *dest != Dest::A);

    for (layout, expected) in
        [(roughness(), &[Dest::R, Dest::G, Dest::B][..]), (gray_alpha, &[Dest::R, Dest::G, Dest::B, Dest::A][..]), (rgb, &[Dest::R, Dest::G, Dest::B][..])]
    {
        let options = one_map(FileFormat::Webp, 8, layout);

        let preview = MapPreview::sample(&fx.input(), &options, 0, RES).unwrap().unwrap();
        let image = decode(&fx.render(&options)[0]);

        assert_eq!(preview.channels, expected);
        assert_eq!(preview.channels.len(), usize::from(image.color().channel_count()));
        assert_eq!(preview.pixels, image.as_bytes());
    }
}

#[test]
fn pgm_preview_shows_exported_luminance_without_alpha() {
    let fx = Fx::new(&default_channels());
    let mut gray_with_alpha = roughness();
    gray_with_alpha.push((Dest::A, SourceRef::Constant(0.5)));

    for channels in [gray_with_alpha, rgba_half_alpha()] {
        let mut options = one_map(FileFormat::Png, 8, channels);
        options.maps.insert(0, MapOverride { format: Some(FileFormat::Pgm), ..MapOverride::default() });

        let preview = MapPreview::sample(&fx.input(), &options, 0, RES).unwrap().unwrap();
        let files = fx.render(&options);
        let pgm_samples = files[0].bytes.strip_prefix(b"P5\n64 64\n255\n").unwrap();

        assert_eq!(preview.channels, [Dest::L]);
        assert_eq!(preview.pixels, pgm_samples);
    }
}

#[test]
fn hdr_and_tiff_previews_show_channels_written_by_the_encoder() {
    let fx = Fx::new(&default_channels());
    let mut gray_with_alpha = roughness();
    gray_with_alpha.push((Dest::A, SourceRef::Constant(0.5)));
    let rgb = [Dest::R, Dest::G, Dest::B];
    let rgba = [Dest::R, Dest::G, Dest::B, Dest::A];

    for (format, depth, layout, expected) in [
        (FileFormat::Hdr, 32, &gray_with_alpha, rgb.as_slice()),
        (FileFormat::Hdr, 32, &rgba_half_alpha(), rgb.as_slice()),
        (FileFormat::Tiff, 8, &gray_with_alpha, rgba.as_slice()),
        (FileFormat::Tiff, 32, &gray_with_alpha, rgba.as_slice()),
        (FileFormat::Tiff, 32, &roughness(), rgb.as_slice()),
    ] {
        let mut options = one_map(format, depth, layout.clone());
        if layout[0].0 == Dest::L {
            options.preset.maps[0].inverted.push(Dest::L);
        }

        let preview = MapPreview::sample(&fx.input(), &options, 0, RES).unwrap().unwrap();
        let file = decode(&fx.render(&options)[0]);
        let components = usize::from(file.color().channel_count());

        assert_eq!(preview.channels, expected, "{format:?} at {depth} bits");
        assert_eq!(preview.channels.len(), components);
        assert_eq!(preview.pixels.len(), (file.width() * file.height()) as usize * components);
        let decoded_pixels = file.to_rgba32f();
        for (preview_pixel, decoded) in preview.pixels.chunks_exact(components).zip(decoded_pixels.pixels()) {
            for (actual, sample) in preview_pixel.iter().zip(decoded.0) {
                let value = if options.preset.maps[0].is_color() && format == FileFormat::Hdr { linear_to_srgb(sample) } else { sample };
                assert!((i32::from(*actual) - byte(value)).abs() <= 2, "{format:?} at {depth} bits: {actual} vs {value}");
            }
        }
    }
}

#[test]
fn triangle_coverage_preserves_uncovered_texels_and_height_normal_neighbours_in_previews() {
    let mut fixture = Fx::new(&default_channels());
    fixture.set_all(Channel::Height, |x, y| [(x + y) as f32 / RES as f32; 3]);
    for (index, covered) in fixture.coverage.iter_mut().enumerate() {
        *covered = index % 3 != 0;
    }
    let triangles: Vec<_> = fixture.coverage.iter().map(|covered| if *covered { 0 } else { texturecraft_geom::NO_TRI }).collect();
    let input = fixture.input();
    let triangle_input = ExportInput {
        project: input.project,
        ts: input.ts,
        composite: input.composite,
        baked: input.baked,
        coverage: &triangles,
        seams: input.seams,
        mesh_name: input.mesh_name,
    };
    let options = ExportOptions::new(builtin_preset("glTF PBR Metal Roughness").unwrap());

    for map in 0..3 {
        let expected = MapPreview::sample(&input, &options, map, RES).unwrap().unwrap();
        let actual = MapPreview::sample_triangles(&triangle_input, &options, map, RES).unwrap().unwrap();

        assert_eq!(actual, expected);
    }
}

/// Tilts every normal of `fx` and returns the green byte an OpenGL normal map stores for it
fn tilt_normals(fx: &mut Fx) -> i32 {
    let tilt = Vec3::new(0.3, 0.4, 0.0);
    let tilt = Vec3::new(tilt.x, tilt.y, (1.0 - tilt.length_squared()).sqrt());
    fx.set_all(Channel::Normal, |_, _| (tilt * 0.5 + Vec3::splat(0.5)).to_array());
    byte(tilt.y * 0.5 + 0.5)
}

#[test]
fn the_unreal_subsurface_template_writes_the_scatter_mask_beside_the_packed_maps() {
    let mut channels = default_channels();
    channels.extend([Channel::AmbientOcclusion, Channel::Opacity, Channel::ScatterWeight]);
    let mut fx = Fx::new(&channels);
    fx.set_all(Channel::AmbientOcclusion, |_, _| [0.6; 3]);
    fx.set_all(Channel::Roughness, |_, _| [0.4; 3]);
    fx.set_all(Channel::Metallic, |_, _| [0.8; 3]);
    fx.set_all(Channel::Opacity, |_, _| [0.9; 3]);
    fx.set_all(Channel::ScatterWeight, |_, _| [0.7; 3]);
    let open_gl_green = tilt_normals(&mut fx);

    let files = fx.render_preset("Unreal Engine Subsurface Profile (Packed)");

    let mask = find(&files, "_SubsurfaceMask.png");

    assert_eq!(decode(mask).color(), image::ColorType::L8, "the mask is one 8-bit channel");
    assert_close(pixel(mask), [byte(0.7), byte(0.7), byte(0.7), 255], "scatter weight in the mask");
    let [r, g, b, _] = pixel(find(&files, "_OcclusionRoughnessMetallic.png"));
    assert_close([r, g, b, 0], [byte(0.6), byte(0.4), byte(0.8), 0], "R occlusion, G roughness, B metallic");
    assert_eq!(decode(find(&files, "_BaseColor.png")).color(), image::ColorType::Rgb8, "opacity feeds the mask, not the base color's alpha");
    let green = pixel(find(&files, "_Normal.png"))[1];

    assert!((green - (255 - open_gl_green)).abs() <= 1, "DirectX normal: green {green}");
}

#[test]
fn the_gltf_specular_glossiness_template_packs_a_specular_glossiness_sets_own_channels() {
    let mut fx = Fx::new(&[Channel::BaseColor, Channel::Specular, Channel::Glossiness, Channel::Normal, Channel::Height, Channel::Opacity]);
    let specular = [0.2, 0.5, 0.8];
    fx.set_all(Channel::Specular, |_, _| specular);
    fx.set_all(Channel::Glossiness, |_, _| [0.3; 3]);
    fx.set_all(Channel::Opacity, |_, _| [0.9; 3]);
    let open_gl_green = tilt_normals(&mut fx);

    let files = fx.render_preset("glTF Specular Glossiness (archived extension)");

    let specular_glossiness = find(&files, "_SpecularGlossiness.png");

    assert_eq!(decode(specular_glossiness).color(), image::ColorType::Rgba8);
    let srgb = specular.map(|v| byte(linear_to_srgb(v)));
    assert_close(pixel(specular_glossiness), [srgb[0], srgb[1], srgb[2], byte(0.3)], "sRGB specular, linear glossiness in alpha");
    let base = fx.comp.value(Channel::BaseColor, 3, 3).map(|v| byte(linear_to_srgb(v)));
    assert_close(pixel(find(&files, "_Diffuse.png")), [base[0], base[1], base[2], byte(0.9)], "sRGB diffuse, opacity in alpha");
    let green = pixel(find(&files, "_Normal.png"))[1];

    assert!((green - open_gl_green).abs() <= 1, "OpenGL normal: green {green}");
}

#[test]
fn the_gltf_specular_glossiness_file_is_rgba_and_fully_glossy_without_a_glossiness_channel() {
    let mut fx = Fx::new(&[Channel::BaseColor, Channel::Specular, Channel::Normal]);
    fx.set_all(Channel::Specular, |_, _| [0.2, 0.5, 0.8]);

    let files = fx.render_preset("glTF Specular Glossiness (archived extension)");

    let specular_glossiness = find(&files, "_SpecularGlossiness.png");
    assert_eq!(decode(specular_glossiness).color(), image::ColorType::Rgba8, "the extension reads glossiness from alpha");
    assert_eq!(pixel(specular_glossiness)[3], 255, "glossinessFactor defaults to 1");
}

#[test]
fn the_redshift_template_writes_one_map_per_input_the_set_has() {
    let mut channels = default_channels();
    channels.extend([Channel::ScatterWeight, Channel::CoatWeight]);
    let mut fx = Fx::new(&channels);
    fx.set_all(Channel::Roughness, |_, _| [0.4; 3]);
    fx.set_all(Channel::Metallic, |_, _| [0.8; 3]);
    fx.set_all(Channel::ScatterWeight, |_, _| [0.7; 3]);
    fx.set_all(Channel::CoatWeight, |_, _| [0.2; 3]);
    let open_gl_green = tilt_normals(&mut fx);

    let files = fx.render_preset("Redshift Standard Material (separate maps)");

    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    for (input, expected) in [("Metalness", 0.8), ("ReflectionRoughness", 0.4), ("SubsurfaceWeight", 0.7), ("CoatWeight", 0.2)] {
        let file = find(&files, &format!("_{input}.png"));

        assert_eq!(decode(file).color(), image::ColorType::L8, "{input} is one 8-bit channel: {names:?}");
        assert_close(pixel(file), [byte(expected), byte(expected), byte(expected), 255], input);
    }
    let green = pixel(find(&files, "_Normal.png"))[1];

    assert!((green - open_gl_green).abs() <= 1, "OpenGL normal: green {green}");
    assert!(!names.iter().any(|name| name.contains("Sheen") || name.contains("CoatRoughness")), "inputs the set lacks write no maps: {names:?}");
}

#[test]
fn the_roblox_template_writes_opacity_in_the_colour_alpha_and_opengl_normals() {
    let mut fx = packing_fixture();
    let open_gl_green = tilt_normals(&mut fx);

    let files = fx.render_preset("Roblox SurfaceAppearance (separate maps)");

    let base = fx.comp.value(Channel::BaseColor, 3, 3).map(|v| byte(linear_to_srgb(v)));
    assert_close(pixel(find(&files, "_Color.png")), [base[0], base[1], base[2], byte(0.9)], "sRGB colour, opacity in alpha");
    for (input, expected) in [("Metalness", 0.8), ("Roughness", 0.4)] {
        let file = find(&files, &format!("_{input}.png"));

        assert_eq!(decode(file).color(), image::ColorType::L8, "{input} is grayscale");
        assert_close(pixel(file), [byte(expected), byte(expected), byte(expected), 255], input);
    }
    let green = pixel(find(&files, "_Normal.png"))[1];

    assert!((green - open_gl_green).abs() <= 1, "OpenGL normal: green {green}");
}

#[test]
fn the_sketchfab_template_writes_directx_normals_and_one_map_per_channel() {
    let mut fx = packing_fixture();
    let open_gl_green = tilt_normals(&mut fx);

    let files = fx.render_preset("Sketchfab Metalness (separate maps)");

    assert_eq!(decode(find(&files, "_BaseColor.png")).color(), image::ColorType::Rgb8, "no alpha on the base color");
    for (input, expected) in [("Metalness", 0.8), ("Roughness", 0.4), ("AmbientOcclusion", 0.6)] {
        let file = find(&files, &format!("_{input}.png"));

        assert_eq!(decode(file).color(), image::ColorType::L8, "{input} is linear grayscale");
        assert_close(pixel(file), [byte(expected), byte(expected), byte(expected), 255], input);
    }
    let green = pixel(find(&files, "_Normal.png"))[1];

    assert!((green - (255 - open_gl_green)).abs() <= 1, "DirectX normal: green {green}");
}

#[test]
fn feedback_psd_preview_matches_layer_rgba() {
    let fx = Fx::new(&[Channel::Roughness, Channel::BaseColor]);
    let mut gray_alpha = roughness();
    gray_alpha.push((Dest::A, SourceRef::Constant(0.5)));

    for channels in [roughness(), gray_alpha, rgba_half_alpha()] {
        let options = one_map(FileFormat::Psd, 8, channels);

        let preview = MapPreview::sample(&fx.input(), &options, 0, RES).unwrap().unwrap();
        let files = fx.render(&options);
        let psd = craft::psd::PsdFile::from_bytes(&files[0].bytes).unwrap();
        let layer = psd.iter_layers().next().unwrap().rgba8().unwrap();

        assert_eq!(preview.channels, [Dest::R, Dest::G, Dest::B, Dest::A]);
        assert!(preview.pixels == layer.data, "the preview shows the layer's stored channels");
    }
}

#[test]
fn psd_layers_hold_the_samples_of_the_same_png_at_every_layout_and_depth() {
    let fx = Fx::new(&[Channel::Roughness, Channel::BaseColor]);
    let base_colour = |component| SourceRef::Channel { channel: Channel::BaseColor, component };
    let mut gray_alpha = roughness();
    gray_alpha.push((Dest::A, SourceRef::Constant(0.5)));
    let mut rgb = rgba_half_alpha();
    rgb.pop();
    let layouts = [roughness(), vec![(Dest::L, base_colour(0))], gray_alpha, rgb, rgba_half_alpha()];

    for channels in layouts {
        for (depth, dither) in [(8, false), (8, true), (16, false)] {
            let mut png_options = one_map(FileFormat::Png, depth, channels.clone());
            png_options.dither = dither;
            let mut psd_options = png_options.clone();
            psd_options.format_override = Some(FileFormat::Psd);

            let png = decode(&fx.render(&png_options)[0]);
            let psd = craft::psd::PsdFile::from_bytes(&fx.render(&psd_options)[0].bytes).unwrap();
            let layer = psd.iter_layers().next().unwrap();

            let context = format!("{channels:?} at {depth} bits, dithering {dither}");
            if depth == 16 {
                // Planes of big-endian samples: red, green, blue, then transparency
                let planes: Vec<Vec<u8>> = [0, 1, 2, -1].into_iter().map(|id| layer.channel_bytes(id).unwrap()).collect();
                let texel_count = planes[0].len() / 2;
                let samples: Vec<u16> =
                    (0..texel_count).flat_map(|texel| planes.iter().map(move |plane| u16::from_be_bytes([plane[2 * texel], plane[2 * texel + 1]]))).collect();
                assert!(samples == png.to_rgba16().into_raw(), "{context}");
            } else {
                assert!(layer.rgba8().unwrap().data == png.to_rgba8().into_raw(), "{context}");
            }
        }
    }
}

#[test]
fn feedback_psd_layer_names_keep_literal_and_explicit_tile_numbers() {
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].uv_tiles = vec![1001];
    let mut options = one_map(FileFormat::Psd, 8, roughness());
    let literal = format!("{}.1001", "a".repeat(MAX_STEM - ".1001".len()));
    options.preset.maps[0].file = literal.clone();

    let plan = list_outputs(&fx.project, 0, "sphere", &options).unwrap();

    assert_eq!(plan[0].layers[0].name, literal);

    options.preset.maps[0].file = "Group/Map.$udim".into();
    let plan = list_outputs(&fx.project, 0, "sphere", &options).unwrap();

    assert_eq!(plan[0].layers[0].name, "Group/Map.1001");

    options.preset.maps[0].file = "Map".into();
    options.format_override = Some(FileFormat::Png);
    let plan = list_outputs(&fx.project, 0, "sphere", &options).unwrap();

    assert_eq!(plan[0].name, "Map.1001.png");
}

#[test]
fn feedback_psd_tiled_and_untiled_sets_keep_both_documents() {
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].name = "Body".into();
    fx.project.texture_sets[0].uv_tiles = vec![1001, 1002];
    for name in ["body.1001", "Body.1001_1", "Trim"] {
        let mut untiled = fx.project.texture_sets[0].clone();
        untiled.name = name.into();
        untiled.uv_tiles.clear();
        fx.project.texture_sets.push(untiled);
    }
    let options = one_map(FileFormat::Psd, 8, roughness());

    let plans = list_set_outputs(&fx.project, &[1, 0, 2, 3], "sphere", &options).unwrap();

    assert_eq!(plans.len(), 5);
    assert_eq!(plans[1].1.name, "sphere_Body.1001.psd");
    assert_eq!(plans[2].1.name, "sphere_Body.1002.psd");
    assert_eq!(plans[3].1.name, "sphere_Body.1001_1.psd");
    assert_eq!(plans[4].1.name, "sphere_Trim.psd");
    let separate = list_outputs(&fx.project, 1, "sphere", &options).unwrap();

    assert_eq!(plans[0].1.name, separate[0].name, "individual desktop jobs agree with selection planning");
}

#[test]
fn psd_document_names_survive_sanitization_and_case_collisions() {
    let mut fx = Fx::new(&default_channels());
    fx.project.texture_sets[0].name = "Body Coat".into();
    for (name, tiles) in [
        ("body_coat", vec![]),
        ("Body_Coat_0", vec![]),
        ("Body Coat", vec![1001, 1002]),
        ("BODY_COAT", vec![1001]),
        ("Trim", vec![]),
        ("body_coat", vec![1011]),
    ] {
        let mut set = fx.project.texture_sets[0].clone();
        set.name = name.into();
        set.uv_tiles = tiles;
        fx.project.texture_sets.push(set);
    }
    let options = one_map(FileFormat::Psd, 8, roughness());
    let indices = [6, 5, 4, 3, 2, 1, 0];

    let batch = list_set_outputs(&fx.project, &indices, "sphere", &options).unwrap();
    let separate: Vec<_> = indices
        .into_iter()
        .flat_map(|index| list_outputs(&fx.project, index, "sphere", &options).unwrap().into_iter().map(move |file| (index, file.name)))
        .collect();

    assert_eq!(batch.into_iter().map(|(index, file)| (index, file.name)).collect::<Vec<_>>(), separate);
    for (index, unchanged) in [(2, "sphere_Body_Coat_0.psd"), (5, "sphere_Trim.psd"), (6, "sphere_body_coat.1011.psd")] {
        assert!(separate.iter().any(|(set, name)| *set == index && name == unchanged));
    }
    let tiled = list_outputs(&fx.project, 3, "sphere", &options).unwrap();

    assert!(tiled[0].udim_name.is_some());
    assert_eq!(tiled[0].udim_name, tiled[1].udim_name, "tiles of one set keep the same pattern");

    let atlas_options = ExportOptions { atlas: true, ..options };
    let atlas = list_set_outputs(&fx.project, &indices, "sphere", &atlas_options).unwrap();
    assert_eq!(atlas.len(), indices.len(), "atlas documents also need distinct names");
}

#[test]
fn psd_batch_budget_counts_only_retained_documents() {
    let mut fx = Fx::new(&default_channels());
    let mut options = one_map(FileFormat::Psd, 8, roughness());
    options.size = Some(4096);
    fx.project.texture_sets[0].uv_tiles = (1001..1006).collect();
    let mut other = fx.project.texture_sets[0].clone();
    other.name = "Other".into();
    fx.project.texture_sets.push(other);

    let once = plan_set_outputs(&fx.project, &[0], "sphere", &options, PsdBudget::WEB).unwrap();
    let repeated = plan_set_outputs(&fx.project, &[0, 0], "sphere", &options, PsdBudget::WEB).unwrap();
    let distinct = plan_set_outputs(&fx.project, &[0, 1], "sphere", &options, PsdBudget::WEB);
    let (_, bytes_per_tile) = check_psd_size([(4096, 4096)], 0, 8).unwrap();

    assert_eq!(once.len(), repeated.len());
    assert!(once.iter().zip(&repeated).all(|((_, first), (_, kept))| first.name == kept.name && kept.warnings.len() > first.warnings.len()));
    assert!(matches!(distinct, Err(FormatError::TooLarge(message)) if message.contains("total PSD")));
    println!(
        "PSD preflight: {bytes_per_tile} estimated bytes per tile, {} retained bytes, {} bytes if counted twice, limit {:?}",
        bytes_per_tile * once.len() as u64,
        bytes_per_tile * (once.len() + repeated.len()) as u64,
        PsdBudget::WEB.batch_bytes
    );
}

#[test]
fn feedback_psd_batch_rejects_large_retained_output_before_rendering() {
    let mut fx = Fx::new(&default_channels());
    let mut options = one_map(FileFormat::Psd, 8, roughness());
    options.padding = Padding::None;
    options.size = Some(4096);
    fx.project.texture_sets[0].uv_tiles = (1001..1008).collect();

    let smaller = plan_set_outputs(&fx.project, &[0], "sphere", &options, PsdBudget::WEB).unwrap();

    assert_eq!(smaller.len(), 7, "seven 128 MiB payloads fit with record overhead");
    fx.project.texture_sets[0].uv_tiles.extend(1008..1034);

    let oversized = plan_set_outputs(&fx.project, &[0], "sphere", &options, PsdBudget::WEB);

    assert!(matches!(&oversized, Err(error) if error.to_string().contains("total PSD")), "the 33 individually valid tiles must be rejected as a batch");

    let set = &fx.project.texture_sets[0];
    let (width, height) = set.size();
    fx.comp = Composite::with_size(&default_channels(), width, height);
    fx.coverage.resize((width * height) as usize, true);
    let planned = plan_outputs(&fx.project, 0, "sphere", &options, PsdBudget::WEB).unwrap();
    let error = render_planned_maps_within(&fx.input(), &options, planned, PsdBudget::WEB).unwrap_err();
    assert!(error.to_string().contains("total PSD"), "{error}");

    let (_, estimated_bytes) = check_psd_size([(4096, 4096)], 0, 8).unwrap();
    println!(
        "PSD preflight: {estimated_bytes} estimated bytes per tile; {} across 33 tiles; batch limit {:?}",
        estimated_bytes * 33,
        PsdBudget::WEB.batch_bytes
    );

    let mut small = fx.project.texture_sets[0].clone();
    small.uv_tiles = (1001..1006).collect();
    fx.project.texture_sets[0] = small.clone();
    small.name = "Other".into();
    fx.project.texture_sets.push(small);
    assert!(plan_set_outputs(&fx.project, &[0], "sphere", &options, PsdBudget::WEB).is_ok());
    assert!(plan_set_outputs(&fx.project, &[1], "sphere", &options, PsdBudget::WEB).is_ok());
    assert!(plan_set_outputs(&fx.project, &[0, 1], "sphere", &options, PsdBudget::WEB).is_err(), "the budget includes all selected sets");
    assert!(list_set_outputs(&fx.project, &[0, 1], "sphere", &options).is_ok(), "a desktop batch has no such budget");
}

#[test]
fn specular_glossiness_exports_ignore_the_ior_specular_setting() {
    let mut fx = Fx::new(&[Channel::BaseColor, Channel::Specular, Channel::Glossiness, Channel::SpecularLevel]);
    fx.set_all(Channel::Specular, |_, _| [0.3, 0.2, 0.1]);
    fx.set_all(Channel::Glossiness, |_, _| [0.7; 3]);
    fx.set_all(Channel::SpecularLevel, |_, _| [0.5; 3]);
    (fx.project.display.spec_gloss, fx.project.display.ior) = (true, 1.8);
    let channel = |channel| SourceRef::Channel { channel, component: 0 };
    let virt = |map| SourceRef::Virtual { map, component: 0 };
    let specular = MapSpec {
        file: "specular".into(),
        format: FileFormat::Png,
        bit_depth: 16,
        channels: [Dest::R, Dest::G, Dest::B]
            .into_iter()
            .zip(0u8..)
            .map(|(dest, component)| (dest, SourceRef::Channel { channel: Channel::Specular, component }))
            .collect(),
        inverted: Vec::new(),
    };
    let preset = ExportPreset {
        name: "spec gloss".into(),
        maps: vec![
            specular,
            gray_map("gloss", channel(Channel::Glossiness)),
            gray_map("rough", virt(VirtualMap::Roughness)),
            gray_map("f0", virt(VirtualMap::F0)),
        ],
    };
    let options = ExportOptions::new(preset);

    let off = fx.render(&options);
    fx.project.display.ior_specular = true;
    let on = fx.render(&options);

    assert!(off.iter().any(|file| file.name.starts_with("f0")), "the F0 map is part of the comparison");
    assert_eq!(on, off, "Specular/Glossiness takes reflectance from the Specular color, not the IOR");
}

#[test]
fn names_keep_other_alphabets_and_replace_what_disguises_or_breaks_a_file() {
    for kept in ["身体", "Óxido", "O\u{301}xido", "ผิว", "голова"] {
        assert_eq!(sanitize_file_stem(kept), kept);
    }

    // ASCII follows the rule it always had
    assert_eq!(sanitize_file_stem("Body Mat/a:b"), "Body_Mat_a_b");

    // A control, an ideographic space and a mark that reverses the text after it
    assert_eq!(sanitize_file_stem("a\u{85}b\u{3000}c\u{202e}d"), "a_b_c_d");
    assert!(sanitize_file_stem("com².png").starts_with('_'), "a reserved port");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_long_name_in_another_alphabet_still_fits_a_file_name() {
    let fx = Fx::new(&default_channels());
    let files = fx.render_preset("Unreal Engine (Packed)");
    for long in ["身".repeat(300), format!("a{}", "😀".repeat(300))] {
        let dir = tempfile::tempdir().unwrap();
        let stem = sanitize_file_stem(&long);
        assert!(stem.len() <= MAX_STEM && long.starts_with(&stem), "cut between characters: {} bytes", stem.len());
        assert_eq!(sanitize_file_stem(&stem), stem);

        let paths = write_files(&[ExportedFile { name: format!("{stem}.png"), ..files[0].clone() }], dir.path()).unwrap();

        assert!(paths[0].is_file());
    }
}

#[test]
fn names_that_differ_only_in_the_case_of_an_accented_letter_are_one_file() {
    let fx = Fx::new(&default_channels());
    let rendered = fx.render_preset("Unreal Engine (Packed)");
    let named = |name: &str| ExportedFile { name: name.into(), ..rendered[0].clone() };
    let mut files = vec![named("Óxido.png"), named("óxido.png")];

    skip_repeated_names(&mut files);

    assert_eq!(files.len(), 1, "the second would replace the first on Windows and macOS");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn writing_rejects_equivalent_names_before_publishing_either_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, sample| ExportedFile { name: name.into(), bytes: vec![sample], width: 1, height: 1, warnings: Vec::new() };

    for (first, second) in [("same.png", "same.png"), ("σ.png", "ς.png"), ("é.png", "e\u{301}.png")] {
        let result = write_files(&[file(first, 1), file(second, 2)], dir.path());

        assert!(result.is_err(), "published both {first:?} and {second:?}");
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    let written = write_files(&[file("ß.png", 1), file("ss.png", 2)], dir.path()).unwrap();

    assert_ne!(std::fs::read(&written[0]).unwrap(), std::fs::read(&written[1]).unwrap());
}

#[test]
fn a_reserved_name_that_fills_the_limit_stays_within_it() {
    for reserved in ["COM².", "con.", "LPT9."] {
        let stem = sanitize_file_stem(&format!("{reserved}{}", "a".repeat(300)));
        assert!(stem.starts_with('_') && stem.len() <= MAX_STEM, "{} bytes: {stem}", stem.len());
        assert_eq!(sanitize_file_stem(&stem), stem, "writing the file accepts the name");
    }
}

#[test]
fn numbering_names_cut_to_the_same_stem_keeps_them_within_the_limit() {
    // Numbering can use every available byte for ASCII but must preserve UTF-8 boundaries
    for long in ["a".repeat(300), "😀".repeat(60)] {
        let mut fx = Fx::new(&default_channels());
        fx.project.texture_sets[0].name = long;
        let preset = builtin_preset("Unreal Engine (Packed)").unwrap();

        let planned = list_outputs(&fx.project, 0, "mesh", &ExportOptions::new(preset)).unwrap();

        assert!(planned.len() > 1);
        let mut names = std::collections::BTreeSet::new();
        for file in &planned {
            let stem = file.name.rsplit_once('.').unwrap().0;
            assert_eq!(sanitize_file_path(stem), stem, "writing the file accepts the name: {} bytes", stem.len());
            assert!(names.insert(file_name_key(&file.name)), "two files of one name: {}", file.name);
        }
    }
}

#[test]
fn composed_and_decomposed_letters_are_one_file() {
    // One accented letter written as one character, and as a letter with a combining accent
    let (composed, decomposed) = ("\u{e9}", "e\u{301}");
    let fx = Fx::new(&default_channels());
    let rendered = fx.render_preset("Unreal Engine (Packed)");
    let named = |stem: &str| ExportedFile { name: format!("{stem}.png"), ..rendered[0].clone() };
    let mut files = vec![named(composed), named(decomposed)];

    skip_repeated_names(&mut files);

    assert_eq!(files.len(), 1);

    let color = SourceRef::Channel { channel: Channel::BaseColor, component: 0 };
    let maps = [composed, decomposed].map(|file| gray_map(file, color.clone())).to_vec();
    let planned = list_outputs(&fx.project, 0, "mesh", &ExportOptions::new(ExportPreset { name: "forms".into(), maps })).unwrap();

    assert_eq!(planned[0].name, format!("{composed}.png"), "the spelling is kept");
    assert_eq!(planned[1].name, format!("{decomposed}_2.png"), "the second is numbered");
}

#[test]
fn greek_sigmas_that_a_file_system_may_merge_are_one_file() {
    let fx = Fx::new(&default_channels());
    let rendered = fx.render_preset("Unreal Engine (Packed)");
    let named = |name: &str| ExportedFile { name: name.into(), ..rendered[0].clone() };

    // The capital at the end of a word, and the final form of the small letter
    for (first, second) in [("ΟΔΟΣ_a.png", "οδοσ_a.png"), ("σ.png", "ς.png")] {
        let mut files = vec![named(first), named(second)];

        skip_repeated_names(&mut files);

        assert_eq!(files.len(), 1, "{first} and {second}");
    }
}

#[test]
fn the_working_memory_estimate_counts_diffusion_scratch_and_widened_float_gray() {
    let fx = Fx::new(&default_channels());
    let texels = u64::from(RES) * u64::from(RES);
    let estimate = |options: &ExportOptions, format| {
        let planned = list_outputs(&fx.project, 0, "sphere", options).unwrap();
        MapRenderer::new(&fx.input(), options, &planned).unwrap().working_bytes(0, None, format, 32).unwrap()
    };

    // The uncompressed TIFF writer reserves directory space alongside its three sample buffers
    let directory_reserve = 1 << 20;
    let mut tiff = one_map(FileFormat::Tiff, 32, roughness());
    tiff.padding = Padding::Dilation(4);
    assert!(estimate(&tiff, FileFormat::Tiff) >= directory_reserve + 3 * size_of::<[f32; 3]>() as u64 * texels, "gray widens to RGB");

    tiff.preset.maps[0].channels.push((Dest::A, SourceRef::Constant(1.0)));
    assert!(estimate(&tiff, FileFormat::Tiff) >= directory_reserve + 3 * size_of::<[f32; 4]>() as u64 * texels, "gray with alpha widens to RGBA");

    // Diffusion holds the full-size render, its weights and the coarser levels at once, however small the file
    let mut diffused = one_map(FileFormat::Exr, 32, roughness());
    diffused.padding = Padding::DilationDiffusion(4);
    diffused.maps.insert(0, MapOverride { size: Some(RES / 8), ..MapOverride::default() });
    let rendered = 4 * texels;
    let weights = 4 * texels;
    assert!(estimate(&diffused, FileFormat::Exr) >= rendered + weights + (rendered + weights) / 3);
}
