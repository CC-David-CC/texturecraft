use crate::BakeError;
use texturecraft_geom::glam::{DVec2, Vec2};

/// Hardest brush edge: a fully hard edge would divide by zero in the falloff
const MAX_HARDNESS: f32 = 0.999;
/// Dab spacing along a stroke as a share of the brush radius, so dabs overlap into a line
const DAB_SPACING_PER_RADIUS: f32 = 0.25;
/// Smallest dab spacing in UV units
const MIN_DAB_SPACING: f32 = 1e-5;
/// Largest dab count whose indices f32 still tells apart (2^24): longer segments are dabbed from
/// their part within reach of the map
const EXACT_DAB_INDEX: f64 = 16_777_216.0;

#[derive(Clone, Debug, PartialEq)]
pub struct BakePaintMap {
    pub width: u32,
    pub height: u32,
    /// Values in 0..=1 over the texture set UV atlas
    pub values: Vec<f32>,
}

impl BakePaintMap {
    pub fn constant(value: f32) -> BakePaintMap {
        BakePaintMap { width: 1, height: 1, values: vec![value] }
    }

    pub fn validate(&self) -> Result<(), BakeError> {
        let invalid = |m: &str| Err(BakeError::Invalid(m.into()));
        let texels = u64::from(self.width) * u64::from(self.height);
        if self.width == 0 || self.height == 0 || self.values.len() as u64 != texels {
            return invalid("the bake paint map's size doesn't match its values");
        }

        if self.values.iter().any(|v| !v.is_finite()) {
            return invalid("the bake paint map has a value that is not a finite number");
        }

        Ok(())
    }

    pub fn resized(&self, width: u32, height: u32) -> Result<BakePaintMap, BakeError> {
        if width == 0 || height == 0 {
            return Err(BakeError::Invalid(format!("a {width} × {height} bake paint map has no texels")));
        }

        let mut values = crate::texel_buffer(width, height, 1, 0.0)?;
        for (y, row) in values.chunks_mut(width as usize).enumerate() {
            let v = (y as f32 + 0.5) / height as f32;
            for (x, value) in row.iter_mut().enumerate() {
                *value = self.sample(Vec2::new((x as f32 + 0.5) / width as f32, v));
            }
        }

        Ok(BakePaintMap { width, height, values })
    }

    pub fn paint(&mut self, points: &[Vec2], radius: f32, value: f32, hardness: f32, strength: f32) -> Result<(), BakeError> {
        self.paint_tiles(points, radius, value, hardness, strength, &texturecraft_core::BlockScales::default())
    }

    /// Paint points in the full 2D grid, clipping each dab to the packed parts of the map.
    pub fn paint_tiles(
        &mut self,
        points: &[Vec2],
        radius: f32,
        value: f32,
        hardness: f32,
        strength: f32,
        layout: &texturecraft_core::BlockScales,
    ) -> Result<(), BakeError> {
        let ok = radius.is_finite() && radius > 0.0 && value.is_finite() && hardness.is_finite() && strength.is_finite();
        if !ok || points.iter().any(|p| !p.is_finite()) {
            return Err(BakeError::Invalid("the bake brush needs finite numbers and a radius above 0".into()));
        }

        self.validate()?;
        let (value, hardness, strength) = (value.clamp(0.0, 1.0), hardness.clamp(0.0, MAX_HARDNESS), strength.clamp(0.0, 1.0));
        let (_, cols, scales) = layout.layout();
        let aspect = if scales.is_empty() { 1.0 } else { cols as f32 / (scales.len() as u32 / cols) as f32 };
        let mut dab = |point: Vec2| {
            if scales.is_empty() {
                self.dab(point, Vec2::splat(radius), [0.0, 0.0, 1.0, 1.0], value, hardness, strength);
            } else {
                for (center, scale, bounds) in layout.dab_parts(point.to_array(), radius) {
                    self.dab(Vec2::from_array(center), Vec2::new(1.0, aspect) * (radius * scale), bounds, value, hardness, strength);
                }
            }
        };
        let step = f64::from((radius * DAB_SPACING_PER_RADIUS).max(MIN_DAB_SPACING));
        let reach = f64::from(radius) * f64::from(aspect.max(1.0));
        let view_distance = |delta: DVec2| DVec2::new(delta.x, delta.y / f64::from(aspect)).length();

        for (i, p) in points.iter().enumerate() {
            match i.checked_sub(1).and_then(|j| points.get(j)) {
                Some(prev) => {
                    // Only dabs that can reach the map are visited, so a stroke far off it costs nothing
                    let (from, delta) = (prev.as_dvec2(), p.as_dvec2() - prev.as_dvec2());
                    let dabs = (view_distance(delta) / step).ceil().max(1.0);
                    let Some((enter, leave)) = segment_within_reach(from, delta, reach) else { continue };

                    if dabs <= EXACT_DAB_INDEX {
                        let first = (enter * dabs).ceil().max(1.0) as u64;
                        let last = (leave * dabs).floor().min(dabs) as u64;
                        let span = *p - *prev;
                        let use_f32_centers = span.is_finite();
                        for k in first..=last {
                            let center = if use_f32_centers { *prev + span * (k as f32 / dabs as f32) } else { (from + delta * (k as f64 / dabs)).as_vec2() };
                            dab(center);
                        }
                        continue;
                    }

                    // Resample only the reachable segment when distant dab indices lose precision
                    let (low, high) = (-reach, 1.0 + reach);
                    let to = p.as_dvec2();

                    // The dominant axis keeps each centre on the reach square
                    let along_x = delta.x.abs() >= delta.y.abs();
                    let (from_along, from_across, to_along, to_across) = if along_x { (from.x, from.y, to.x, to.y) } else { (from.y, from.x, to.y, to.x) };
                    let slope = (to_across - from_across) / (to_along - from_along);

                    // Exact f32 products in f64 preserve the intercept between distant endpoints
                    let intercept = (from_across * to_along - from_along * to_across) / (to_along - from_along);
                    let (mut first, mut last) = (from_along.min(to_along).max(low), from_along.max(to_along).min(high));

                    // Clip against the cross axis before rounding or the segment can bend
                    if slope != 0.0 {
                        let (entry, exit) = ((low - intercept) / slope, (high - intercept) / slope);
                        (first, last) = (first.max(entry.min(exit)), last.min(entry.max(exit)));
                    } else if !(low..=high).contains(&intercept) {
                        continue;
                    }

                    if first > last {
                        continue;
                    }

                    // The clamp only absorbs rounding at the square's edge
                    let at = |along: f64| {
                        let across = (intercept + along * slope).clamp(low, high);
                        if along_x { DVec2::new(along, across) } else { DVec2::new(across, along) }
                    };
                    let (start, end) = (at(first), at(last));
                    let count = (view_distance(end - start) / step).ceil().max(1.0) as u64;
                    for k in 0..=count {
                        dab((start + (end - start) * (k as f64 / count as f64)).as_vec2());
                    }
                }
                None => dab(*p),
            }
        }

        Ok(())
    }

    fn dab(&mut self, center: Vec2, radii: Vec2, bounds: [f32; 4], value: f32, hardness: f32, strength: f32) {
        let (w, h) = (self.width as usize, self.height as usize);
        let radius = radii.x;
        let center_bound = |uv: f32, side: usize| (uv * side as f32 - 0.5).ceil() as usize;
        let x0 = center_bound((center.x - radius).max(bounds[0]), w);
        let x1 = center_bound((center.x + radius).min(bounds[2]), w);
        let y0 = center_bound((center.y - radii.y).max(bounds[1]), h);
        let y1 = center_bound((center.y + radii.y).min(bounds[3]), h);

        // At extreme radii a distance inside the brush can overflow when squared
        let use_hypot = radius > f32::MAX.sqrt();
        for y in y0..y1 {
            let dv = ((y as f32 + 0.5) / h as f32 - center.y) * (radius / radii.y);
            for x in x0..x1 {
                let du = (x as f32 + 0.5) / w as f32 - center.x;
                let distance = if use_hypot { du.hypot(dv) } else { (du * du + dv * dv).sqrt() };
                let distance_fraction = distance / radius;
                if distance_fraction >= 1.0 {
                    continue;
                }

                let falloff = if distance_fraction <= hardness {
                    1.0
                } else {
                    let edge = (1.0 - distance_fraction) / (1.0 - hardness);
                    edge * edge * (3.0 - 2.0 * edge)
                };
                if let Some(texel) = self.values.get_mut(y * w + x) {
                    *texel += (value - *texel) * falloff * strength;
                }
            }
        }
    }

    pub fn sample(&self, uv: Vec2) -> f32 {
        let (w, h) = (self.width.max(1) as usize, self.height.max(1) as usize);
        if !uv.is_finite() {
            return 0.0;
        }

        let x = (uv.x.clamp(0.0, 1.0) * w as f32 - 0.5).clamp(0.0, w as f32 - 1.0);
        let y = (uv.y.clamp(0.0, 1.0) * h as f32 - 0.5).clamp(0.0, h as f32 - 1.0);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let v = |xx: usize, yy: usize| self.values.get(yy * w + xx).copied().unwrap_or(0.0);
        let top = v(x0, y0) * (1.0 - fx) + v(x1, y0) * fx;
        let bottom = v(x0, y1) * (1.0 - fx) + v(x1, y1) * fx;
        (top * (1.0 - fy) + bottom * fy).clamp(0.0, 1.0)
    }
}

/// The part of the segment `from`..`to` (as fractions 0..=1 of its length) whose dabs of `radius` can touch the 0..1 UV square; None when none can
/// (`from` and `delta` in f64: the span of two finite f32 points cannot overflow it)
fn segment_within_reach(from: DVec2, delta: DVec2, radius: f64) -> Option<(f64, f64)> {
    let (low, high) = (-radius, 1.0 + radius);
    let (mut enter, mut leave) = (0.0f64, 1.0f64);
    for (start, change) in [(from.x, delta.x), (from.y, delta.y)] {
        if change == 0.0 {
            if !(low..=high).contains(&start) {
                return None;
            }

            continue;
        }

        let (a, b) = ((low - start) / change, (high - start) / change);
        enter = enter.max(a.min(b));
        leave = leave.min(a.max(b));
    }
    (enter <= leave).then_some((enter, leave))
}
