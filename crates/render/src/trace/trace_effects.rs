use std::collections::TryReserveError;

use rayon::prelude::*;
use texturecraft_core::project::DisplaySettings;
use texturecraft_geom::glam::{Vec2, Vec3};

use crate::renderer::{BLOOM_GAIN, BLOOM_LEVELS, BLOOM_THRESHOLD};

use super::trace_pixel::TracePixel;
use super::{TraceDisplay, backdrop};

const BLOOM_EPSILON: f32 = 1e-4;
const VIGNETTE_CORNER_SCALE: f32 = std::f32::consts::FRAC_1_SQRT_2;
const SHARPEN_GAIN: f32 = 2.0;

// Match the viewport grain hash and its luminance falloff
const GRAIN_GAIN: f32 = 0.12;
const GRAIN_FALLOFF: f32 = 0.6;
const GRAIN_LUMINANCE: Vec3 = Vec3::new(0.2126, 0.7152, 0.0722);
const HASH_SCALE: f32 = 0.1031;
const HASH_OFFSET: f32 = 33.33;

/// The effective amounts of the four path-traced display effects.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TraceEffects {
    pub bloom: f32,
    pub vignette: f32,
    pub sharpen: f32,
    pub grain: f32,
}

impl TraceEffects {
    pub(super) fn from_display(display: &DisplaySettings) -> Self {
        let amount = |value: f32| if display.post_effects { value.clamp(0.0, 1.0) } else { 0.0 };

        Self { bloom: amount(display.bloom), vignette: amount(display.vignette), sharpen: amount(display.sharpen), grain: amount(display.grain) }
    }
}

pub(crate) fn bloom_sizes([width, height]: [u32; 2]) -> [[u32; 2]; BLOOM_LEVELS] {
    std::array::from_fn(|level| [(width >> (level + 1)).max(1), (height >> (level + 1)).max(1)])
}

fn pixel_center(i: usize, width: usize) -> Vec2 {
    Vec2::new((i % width) as f32 + 0.5, (i / width) as f32 + 0.5)
}

fn pixel_uv(i: usize, [width, height]: [u32; 2]) -> Vec2 {
    pixel_center(i, width as usize) / Vec2::new(width as f32, height as f32)
}

fn pixel_count([w, h]: [u32; 2]) -> usize {
    w as usize * h as usize
}

fn sample(uv: Vec2, [w, h]: [u32; 2], get: &impl Fn(usize) -> Vec3) -> Vec3 {
    let position = (uv * Vec2::new(w as f32, h as f32) - Vec2::splat(0.5)).clamp(Vec2::ZERO, Vec2::new((w - 1) as f32, (h - 1) as f32));

    // A large image's last texel can round up to its dimension in f32
    let x = (position.x as usize).min(w as usize - 1);
    let y = (position.y as usize).min(h as usize - 1);
    let next_x = (x + 1).min(w as usize - 1);
    let next_y = (y + 1).min(h as usize - 1);
    let row = y * w as usize;
    let next_row = next_y * w as usize;
    let fraction = position.fract();

    get(row + x).lerp(get(row + next_x), fraction.x).lerp(get(next_row + x).lerp(get(next_row + next_x), fraction.x), fraction.y)
}

fn downsample(uv: Vec2, size: [u32; 2], get: &impl Fn(usize) -> Vec3) -> Vec3 {
    let texel = Vec2::ONE / Vec2::new(size[0] as f32, size[1] as f32);
    let opposite = Vec2::new(texel.x, -texel.y);
    let read = |uv| sample(uv, size, get);

    (read(uv) * 4.0 + read(uv - texel) + read(uv + texel) + read(uv + opposite) + read(uv - opposite)) / 8.0
}

fn upsample(uv: Vec2, size: [u32; 2], get: &impl Fn(usize) -> Vec3) -> Vec3 {
    let texel = Vec2::ONE / Vec2::new(size[0] as f32, size[1] as f32);
    let horizontal = Vec2::new(2.0 * texel.x, 0.0);
    let vertical = Vec2::new(0.0, 2.0 * texel.y);
    let opposite = Vec2::new(texel.x, -texel.y);
    let read = |uv| sample(uv, size, get);
    let cardinal = read(uv - horizontal) + read(uv + horizontal) + read(uv - vertical) + read(uv + vertical);
    let diagonal = read(uv + texel) + read(uv - texel) + read(uv + opposite) + read(uv - opposite);

    (cardinal + diagonal * 2.0) / 12.0
}

fn bright_pass(color: Vec3, exposure: f32) -> Vec3 {
    let knee = BLOOM_THRESHOLD * 0.5;
    let brightness = color.max_element() * exposure;
    let soft = (brightness - BLOOM_THRESHOLD + knee).clamp(0.0, 2.0 * knee);
    let soft = soft * soft / (4.0 * knee + BLOOM_EPSILON);

    color * (soft.max(brightness - BLOOM_THRESHOLD) / brightness.max(BLOOM_EPSILON))
}

fn bloom(size: [u32; 2], display: &TraceDisplay, pixel: &(impl Fn(usize) -> TracePixel + Sync)) -> Result<Vec<Vec3>, TryReserveError> {
    let sizes = bloom_sizes(size);
    let env_opacity = display.env_opacity.clamp(0.0, 1.0);
    let mut levels: [Vec<Vec3>; BLOOM_LEVELS] = std::array::from_fn(|_| Vec::new());

    for (level, dims) in sizes.into_iter().enumerate() {
        let count = pixel_count(dims);
        let (previous, current) = levels.split_at_mut(level);
        current[0].try_reserve_exact(count)?;
        let colors = (0..count).into_par_iter().map(|i| {
            let uv = pixel_uv(i, dims);
            if let Some(previous) = previous.last() {
                downsample(uv, sizes[level - 1], &|i| previous[i])
            } else {
                bright_pass(downsample(uv, size, &|i| pixel(i).premultiplied(env_opacity)), display.exposure)
            }
        });
        colors.collect_into_vec(&mut current[0]);
    }

    for level in (1..BLOOM_LEVELS).rev() {
        let (larger, smaller) = levels.split_at_mut(level);
        larger[level - 1].par_iter_mut().enumerate().for_each(|(i, value)| {
            *value += upsample(pixel_uv(i, sizes[level - 1]), sizes[level], &|j| smaller[0][j]);
        });
    }

    Ok(std::mem::take(&mut levels[0]))
}

fn grain(encoded: Vec3, xy: Vec2, amount: f32) -> Vec3 {
    let mut hash = Vec3::new(xy.x, xy.y, xy.x) * HASH_SCALE;
    hash = hash.fract();
    hash += Vec3::splat(hash.dot(Vec3::new(hash.y, hash.z, hash.x) + HASH_OFFSET));
    let noise = ((hash.x + hash.y) * hash.z).fract() - 0.5;
    let luminance = encoded.dot(GRAIN_LUMINANCE);

    encoded + Vec3::splat(noise * amount * GRAIN_GAIN * (1.0 - (luminance * 2.0 - 1.0).abs() * GRAIN_FALLOFF))
}

pub(super) fn encode(size: [u32; 2], display: &TraceDisplay, pixel: impl Fn(usize) -> TracePixel + Sync) -> Result<Vec<u8>, TryReserveError> {
    let effects = display.effects;
    let glow = if effects.bloom > 0.0 { bloom(size, display, &pixel)? } else { Vec::new() };
    let bloom_size = bloom_sizes(size)[0];
    let width = size[0] as usize;
    let count = pixel_count(size);
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(count * 4)?;
    rgba.resize(count * 4, 0);

    // A 1.5 KiB block shares sharpen samples without retaining a second frame
    const BLOCK_PIXELS: usize = 128;

    rgba.as_chunks_mut::<4>().0.par_chunks_mut(BLOCK_PIXELS).enumerate().for_each(|(block, pixels)| {
        let start = block * BLOCK_PIXELS;
        let shade_pixel = |index| pixel(index).shade(display, backdrop(pixel_uv(index, size), display), Vec3::ZERO);
        let mut shades = [Vec3::ZERO; BLOCK_PIXELS];
        let cached = &mut shades[..pixels.len()];
        if effects.sharpen > 0.0 {
            for (offset, color) in cached.iter_mut().enumerate() {
                *color = shade_pixel(start + offset);
            }
        }

        for (offset, out) in pixels.iter_mut().enumerate() {
            let i = start + offset;
            let uv = pixel_uv(i, size);

            let mut color = if glow.is_empty() && effects.sharpen > 0.0 {
                cached[offset]
            } else if glow.is_empty() {
                shade_pixel(i)
            } else {
                let amount = sample(uv, bloom_size, &|i| glow[i]) * (effects.bloom * BLOOM_GAIN);
                pixel(i).shade(display, backdrop(uv, display), amount)
            };

            if effects.sharpen > 0.0 {
                let column = i % width;
                let left = if column == 0 { i } else { i - 1 };
                let right = if column == width - 1 { i } else { i + 1 };
                let below = if i < count - width { i + width } else { i };
                let above = if i >= width { i - width } else { i };

                let base = cached[offset];

                // An index before this block wraps out of range and falls back to direct shading
                let shade_neighbor = |index: usize| cached.get(index.wrapping_sub(start)).copied().unwrap_or_else(|| shade_pixel(index));
                let blurred = (shade_neighbor(left) + shade_neighbor(right) + shade_neighbor(above) + shade_neighbor(below)) * 0.25;
                color = (color + (base - blurred) * effects.sharpen * SHARPEN_GAIN).max(Vec3::ZERO);
            }

            if effects.vignette > 0.0 {
                let radius = (uv * 2.0 - Vec2::ONE).length() * VIGNETTE_CORNER_SCALE;
                color *= 1.0 - effects.vignette * radius * radius * radius;
            }

            let mut encoded = Vec3::from_array(color.clamp(Vec3::ZERO, Vec3::ONE).to_array().map(texturecraft_texel::linear_to_srgb));
            if effects.grain > 0.0 {
                encoded = grain(encoded, pixel_center(i, width), effects.grain);
            }

            let [r, g, b] = (encoded.clamp(Vec3::ZERO, Vec3::ONE) * 255.0 + 0.5).to_array();
            out.copy_from_slice(&[r as u8, g as u8, b as u8, 255]);
        }
    });

    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::{Vec3, bloom_sizes, downsample, pixel_count, pixel_uv};

    #[test]
    fn bloom_samples_stay_inside_images_beyond_single_pixel_precision() {
        // At this size the last texel index rounds up to the image dimension in f32
        let side = (1 << f32::MANTISSA_DIGITS) + 4;
        for size in [[side, 1], [1, side]] {
            let level = bloom_sizes(size)[0];
            let last = pixel_uv(pixel_count(level) - 1, level);

            let color = downsample(last, size, &|index| {
                assert!(index < pixel_count(size), "out-of-bounds bloom sample {index} in {size:?}");
                Vec3::ONE
            });

            assert_eq!(color, Vec3::ONE, "a constant image must stay constant at the edge");
        }
    }
}
