//! The material orbs of the Properties panel: a sphere showing the whole material (every channel, height and normal relief
//! included) lit by a photographed studio, or one channel unlit as the viewport's channel view shows it. The app's thumbnail
//! source renders it at the size the picture asks for; its corners are transparent, so the panel's surface shows around it

use std::fmt::Debug;
use std::hash::Hash;
use std::sync::Arc;

use craft::ui::display::Picture;
use craft::ui::runtime::env::Label;
use egui::{Color32, ColorImage};
use rayon::prelude::*;
use texturecraft_engine::core::{Channel, DIELECTRIC_REFLECTANCE};
use texturecraft_engine::geom::glam::Vec3;
use texturecraft_engine::texel::linear_to_srgb;

use crate::orb_environment::OrbEnvironment;
use crate::orb_material::{OrbMaterial, OrbSample, orb_coords};
use crate::preview_image::aces;
use crate::thumbs::{AppThumbKey, Thumbs};

/// Largest orb rendered, in physical pixels
const MAX_SIDE_PX: usize = 512;

/// The sphere's radius in halves of the square
const SPHERE_RADIUS: f32 = 0.84;

/// The lowest roughness shaded (a perfect mirror aliases at orb sizes)
const MIN_ROUGHNESS: f32 = 0.03;

/// How deep the height channel's full range carves the surface, in orb radii
const HEIGHT_DEPTH: f32 = 0.05;

/// Exposure before tone mapping
const EXPOSURE: f32 = 0.55;

/// The least facing a normal turned past the outline keeps, so the reflection and the BRDF fit never see a grazing zero
const MIN_NORMAL_DOT_VIEW: f32 = 1e-4;

/// `material`'s orb as a picture. Each `place` is one thumbnail key, so a new look at the same place is a new revision of it
/// and the last picture stands in while the new one renders. The transparency grid stays off: the orb's transparent corners
/// show the surface it sits on.
pub(crate) fn orb_picture<'a>(label: impl Into<Label>, material: &OrbMaterial, place: impl Hash + Debug, thumbs: &'a Thumbs) -> Picture<'a> {
    thumbs.picture(label, AppThumbKey::orb(Arc::new(material.clone()), place)).checker(false)
}

/// The orb `side` pixels square; pixels off the sphere are transparent and the outline's coverage is its alpha
pub(crate) fn render(material: &OrbMaterial, side: usize) -> ColorImage {
    let side = side.clamp(1, MAX_SIDE_PX);
    // One pixel in orb radii: the step for the height slope and the reach of the anti-aliased outline
    let pixel = 2.0 / (side as f32 * SPHERE_RADIUS);

    match material.alone() {
        Some(channel) => {
            let footprint = pixel * std::f32::consts::FRAC_1_PI;
            render_pixels(side, pixel, |normal, coverage| (channel_view(channel, material.value(channel, &orb_coords(normal), footprint)), coverage))
        }
        None => {
            let studio = OrbEnvironment::get();
            let uniform = (!material.varies()).then(|| material.sample(&orb_coords(Vec3::Y), 1.0));
            render_pixels(side, pixel, |normal, coverage| {
                let (linear, opacity) = shade(material, studio, normal, pixel, uniform);
                (linear.map(|component| linear_to_srgb(aces(component * EXPOSURE))), coverage * opacity)
            })
        }
    }
}

/// Display-space sRGBA, unmultiplied: each pixel's colour with its coverage times opacity as alpha
fn render_pixels(side: usize, pixel: f32, shade_pixel: impl Fn(Vec3, f32) -> ([f32; 3], f32) + Sync) -> ColorImage {
    let mut pixels = vec![Color32::TRANSPARENT; side * side];
    pixels.par_chunks_mut(side).enumerate().for_each(|(y, row)| {
        for (x, out) in row.iter_mut().enumerate() {
            let u = ((x as f32 + 0.5) / side as f32 * 2.0 - 1.0) / SPHERE_RADIUS;
            let v = (1.0 - (y as f32 + 0.5) / side as f32 * 2.0) / SPHERE_RADIUS;
            let distance = (u * u + v * v).sqrt();
            let coverage = ((1.0 - distance) / pixel + 0.5).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }

            // Pixels on the outline shade the sphere's rim
            let (u, v) = if distance > 1.0 { (u / distance, v / distance) } else { (u, v) };
            let normal = Vec3::new(u, v, (1.0 - u * u - v * v).max(0.0).sqrt());
            let (shown, alpha) = shade_pixel(normal, coverage);
            let byte = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u8;
            *out = Color32::from_rgba_unmultiplied(byte(shown[0]), byte(shown[1]), byte(shown[2]), byte(alpha));
        }
    });
    ColorImage::new([side, side], pixels)
}

/// The linear light leaving the orb at view-space unit `direction` from its centre, and the material's opacity there
fn shade(material: &OrbMaterial, env: &OrbEnvironment, direction: Vec3, pixel: f32, uniform: Option<OrbSample>) -> ([f32; 3], f32) {
    // Facing the viewer, the orb's poles sit on its outline, where their UV pinch does not show
    let coords = orb_coords(direction);
    let footprint = pixel * std::f32::consts::FRAC_1_PI;
    let sample = uniform.unwrap_or_else(|| material.sample(&coords, footprint));

    // Tangent frame on the material: east along the UVs, then north
    let east = Vec3::new(-direction.z, 0.0, direction.x).try_normalize().unwrap_or(Vec3::X);
    let north = east.cross(direction).try_normalize().unwrap_or(Vec3::Y);
    let mapped = Vec3::from(sample.normal.map(|component| component * 2.0 - 1.0));
    let mut surface = (east * mapped.x + north * mapped.y + direction * mapped.z).try_normalize().unwrap_or(direction);
    if material.has_relief() {
        let height = material.height(&coords, footprint);
        let slope = |toward: Vec3| (material.height(&orb_coords((direction + toward * pixel).normalize()), footprint) - height) / pixel;
        surface = (surface - (east * slope(east) + north * slope(north)) * HEIGHT_DEPTH).try_normalize().unwrap_or(surface);
    }

    let normal = surface;
    let roughness = sample.roughness.clamp(MIN_ROUGHNESS, 1.0);
    let metallic = sample.metallic.clamp(0.0, 1.0);
    let normal_dot_view = normal.z.max(MIN_NORMAL_DOT_VIEW);

    // Mirror the direction towards the viewer (+Z) about the normal
    let reflected = (2.0 * normal_dot_view * normal - Vec3::Z).normalize_or_zero();
    let specular_light = env.reflected(reflected, roughness);
    let diffuse_light = env.diffuse(normal);
    let (scale, bias) = environment_brdf(roughness, normal_dot_view);
    let mut out = [0.0; 3];
    for (channel, value) in out.iter_mut().enumerate() {
        let base = sample.base[channel].clamp(0.0, 1.0);
        let f0 = DIELECTRIC_REFLECTANCE + (base - DIELECTRIC_REFLECTANCE) * metallic;
        let specular = f0 * scale + bias;
        *value = diffuse_light[channel] * base * (1.0 - metallic) * (1.0 - specular) + specular_light[channel] * specular + sample.emissive[channel].max(0.0);
    }
    (out, sample.opacity.clamp(0.0, 1.0))
}

/// `channel`'s `value` on screen (0..1) as the viewport's channel view shows it: colours sRGB-encoded, height around mid gray
fn channel_view(channel: Channel, value: [f32; 3]) -> [f32; 3] {
    let value = value.map(|c| if c.is_finite() { c } else { 0.0 });
    let shown = match channel {
        Channel::BaseColor | Channel::Emissive | Channel::Specular | Channel::SheenColor => value.map(|c| linear_to_srgb(c.clamp(0.0, 1.0))),
        // The viewport encodes these as it does colours (they share its colour output)
        Channel::Metallic | Channel::Roughness | Channel::Glossiness => [linear_to_srgb(value[0].clamp(0.0, 1.0)); 3],
        Channel::Normal | Channel::CoatNormal => value,
        Channel::Height => [value[0] * 0.5 + 0.5; 3],
        _ => [value[0]; 3],
    };
    shown.map(|c| c.clamp(0.0, 1.0))
}

/// The split-sum environment BRDF as scale and bias on F0, from Karis' analytic fit for mobile (no lookup table)
fn environment_brdf(roughness: f32, normal_dot_view: f32) -> (f32, f32) {
    let [gloss, gloss_offset, scale_base, bias_base] = [1.0 - roughness, roughness * -0.0275 + 0.0425, roughness * -0.572 + 1.04, roughness * 0.022 - 0.04];
    let shared = (gloss * gloss).min((-9.28 * normal_dot_view).exp2()) * gloss + gloss_offset;
    (shared * -1.04 + scale_base, shared * 1.04 + bias_base)
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::core::{Channel, Fill, Procedural, ProceduralKind, Source};

    use super::*;

    fn copper() -> OrbMaterial {
        OrbMaterial::uniform([0.8, 0.35, 0.18], 1.0, 0.35)
    }

    fn at(image: &ColorImage, x: usize, y: usize) -> Color32 {
        image.pixels.get(y * image.size[0] + x).copied().unwrap_or_default()
    }

    /// The pixels on the sphere
    fn on_sphere(image: &ColorImage) -> impl Iterator<Item = &Color32> {
        image.pixels.iter().filter(|pixel| pixel.a() > 0)
    }

    /// Mean of how far each pixel's channels spread apart (0 = gray)
    fn saturation(image: &ColorImage) -> f32 {
        let spread = |pixel: &Color32| f32::from(pixel.r().max(pixel.g()).max(pixel.b()) - pixel.r().min(pixel.g()).min(pixel.b()));
        let shown: Vec<f32> = on_sphere(image).map(spread).collect();
        shown.iter().sum::<f32>() / shown.len().max(1) as f32
    }

    #[test]
    fn the_orb_sits_on_its_backdrop_and_shows_its_colour() {
        let image = render(&copper(), 64);
        assert_eq!(image.pixels[0].a(), 0, "the corner is off the sphere: the surface beneath shows");

        let middle = at(&image, 32, 32);
        assert_eq!(middle.a(), 255, "the opaque sphere covers its centre");
        assert!(middle.r() > middle.b(), "copper is warm: {middle:?}");
    }

    #[test]
    fn rougher_materials_spread_their_highlight() {
        let peak = |roughness: f32| {
            let image = render(&OrbMaterial::uniform([0.8, 0.35, 0.18], 1.0, roughness), 64);
            on_sphere(&image).map(|pixel| pixel.r()).max().unwrap_or(0)
        };
        assert!(peak(0.1) > peak(0.9), "a polished orb has a brighter hot spot");
    }

    #[test]
    fn a_metal_reflects_the_studio_in_its_own_colour() {
        // The studio's soft boxes and dark walls show as bright and dark bands across a polished metal, tinted by its colour
        let image = render(&OrbMaterial::uniform([0.95, 0.64, 0.54], 1.0, 0.15), 96);
        let lightness: Vec<u8> = on_sphere(&image).map(|pixel| pixel.r()).collect();
        let (darkest, brightest) = (lightness.iter().min().copied().unwrap_or(0), lightness.iter().max().copied().unwrap_or(0));
        assert!(brightest - darkest > 120, "reflections show light and dark: {darkest}..{brightest}");
        assert!(saturation(&image) > 25.0, "copper stays coloured, not gray: {}", saturation(&image));
    }

    fn fill_with(channel: Channel, source: Source) -> Fill {
        let mut fill = Fill::default();
        fill.sources.insert(channel, source);
        fill
    }

    #[test]
    fn a_colour_procedurals_gradient_map_colours_the_orb() {
        let source = |ramp: Vec<[f32; 3]>| Source::Procedural { pattern: Procedural::new(ProceduralKind::Cells), low: [0.0; 3], high: [1.0; 3], ramp };
        let on = [Channel::BaseColor];
        let gray = render(&OrbMaterial::of_fill(&fill_with(Channel::BaseColor, source(Vec::new())), &on, &Default::default()), 64);
        let red = render(&OrbMaterial::of_fill(&fill_with(Channel::BaseColor, source(vec![[1.0, 0.0, 0.0]; 2])), &on, &Default::default()), 64);
        let reddened =
            red.pixels.iter().zip(&gray.pixels).filter(|(r, g)| i32::from(r.r()) - i32::from(r.g()) > i32::from(g.r()) - i32::from(g.g()) + 16).count();
        assert!(reddened > 64 * 64 / 4, "the ramp's red shows on the orb: {reddened} pixels");
    }

    #[test]
    fn every_channel_shows_on_the_orb_relief_included() {
        let flat = render(&OrbMaterial::of_fill(&Fill::default(), &[Channel::BaseColor, Channel::Height, Channel::Normal], &Default::default()), 64);
        let pattern = Procedural::new(ProceduralKind::Cells);
        for channel in [Channel::BaseColor, Channel::Roughness, Channel::Height, Channel::Normal] {
            let (low, high) = match channel {
                Channel::Normal => ([0.2, 0.5, 0.9], [0.8, 0.5, 0.9]),
                Channel::Height => ([-1.0; 3], [1.0; 3]),
                _ => ([0.0; 3], [1.0; 3]),
            };
            let fill = fill_with(channel, Source::Procedural { pattern: pattern.clone(), low, high, ramp: Vec::new() });
            let on = [Channel::BaseColor, Channel::Roughness, Channel::Height, Channel::Normal];
            let shown = render(&OrbMaterial::of_fill(&fill, &on, &Default::default()), 64);
            let changed = shown.pixels.iter().zip(&flat.pixels).filter(|(a, b)| a != b).count();
            assert!(changed > 64 * 64 / 4, "{channel:?} changes the orb: {changed} pixels");

            let off = render(&OrbMaterial::of_fill(&fill, &[], &Default::default()), 64);
            let flat_off = render(&OrbMaterial::of_fill(&Fill::default(), &[], &Default::default()), 64);
            assert_eq!(off.pixels, flat_off.pixels, "{channel:?} switched off shows its default");
        }
    }

    #[test]
    fn an_image_source_shows_on_the_orb() {
        use texturecraft_engine::compose::ImageRes;

        // Left half black, right half white
        let rgba = (0..64 * 64).map(|i| if i % 64 < 32 { [0.0, 0.0, 0.0, 1.0] } else { [1.0; 4] }).collect();
        let images = std::collections::HashMap::from([("stripes".to_owned(), Arc::new(ImageRes::new(64, 64, rgba, false)))]);
        let fill = fill_with(Channel::BaseColor, Source::Image { name: "stripes".into(), normal_format: Default::default() });
        let image = render(&OrbMaterial::of_fill(&fill, &[Channel::BaseColor], &images), 64);
        let lightness: Vec<u8> = on_sphere(&image).map(|pixel| pixel.g()).collect();
        let (darkest, brightest) = (lightness.iter().min().copied().unwrap_or(0), lightness.iter().max().copied().unwrap_or(0));
        assert!(brightest - darkest > 100, "the black and white halves both show: {darkest}..{brightest}");

        let missing = render(&OrbMaterial::of_fill(&fill, &[Channel::BaseColor], &Default::default()), 64);
        assert_ne!(missing.pixels, image.pixels, "a missing image reads the default");
    }

    #[test]
    fn hostile_sizes_and_values_render_without_panicking() {
        for side in [0, 1, 2, 100_000] {
            let image = render(&OrbMaterial::uniform([f32::NAN, f32::INFINITY, -1.0], f32::NAN, f32::NEG_INFINITY), side);
            assert!(image.size[0] >= 1 && image.size[0] <= MAX_SIDE_PX);
        }
    }

    #[test]
    fn a_channel_alone_shows_unlit_as_the_viewports_channel_view_draws_it() {
        let mut fill = fill_with(Channel::BaseColor, Source::Uniform([0.8, 0.35, 0.18]));
        fill.sources.insert(Channel::Roughness, Source::Uniform([0.3; 3]));
        fill.sources.insert(Channel::Height, Source::Uniform([0.5; 3]));
        let on = [Channel::BaseColor, Channel::Roughness, Channel::Height];
        let byte = |value: f32| (value * 255.0).round() as u8;
        let encoded = |value: f32| byte(linear_to_srgb(value));

        for (channel, expected) in [
            (Channel::BaseColor, Color32::from_rgb(encoded(0.8), encoded(0.35), encoded(0.18))),
            (Channel::Roughness, Color32::from_gray(encoded(0.3))),
            (Channel::Height, Color32::from_gray(byte(0.75))),
            (Channel::Metallic, Color32::from_gray(0)),
        ] {
            let image = render(&OrbMaterial::of_channel(&fill, channel, &on, &Default::default()), 64);

            assert_eq!(at(&image, 32, 32), expected, "{channel:?} at the centre");
            assert_eq!(at(&image, 12, 32), expected, "{channel:?} unlit: the same off the centre");
            assert_eq!(image.pixels[0].a(), 0, "{channel:?} leaves its corners to the surface beneath");
        }
    }

    #[test]
    fn the_key_changes_with_the_look_and_only_with_it() {
        let a = OrbMaterial::uniform([0.8, 0.35, 0.18], 1.0, 0.35);
        assert_eq!(a.revision(), copper().revision(), "the same look is the same revision");
        assert_ne!(a.revision(), OrbMaterial::uniform([0.8, 0.35, 0.18], 1.0, 0.36).revision(), "a changed value is a new revision");
    }
}
