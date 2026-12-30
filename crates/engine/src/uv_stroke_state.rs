//! Where a stroke in the 2D view is between pointer samples.

use texturecraft_geom::glam::Vec2;
use texturecraft_paint::{BrushSettings, UvStamp};

/// Shortest spacing, including stamps with zero pressure and radius.
const MIN_UV_STAMP_STEP: f32 = 1e-5;

/// Bound working memory during sampling, rasterization and GPU readback recovery.
pub(crate) const UV_STAMP_BATCH: usize = 4096;

fn stamp_step(settings: &BrushSettings, radius: f32) -> f32 {
    (settings.spacing * 2.0 * radius).max(MIN_UV_STAMP_STEP)
}

/// A 2D view stroke's progress: its last point, the distance carried to the next stamp and the stamps so far.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct UvStrokeState {
    /// The last sample in 2D grid coordinates (None before the first sample).
    pub(crate) last: Option<Vec2>,
    /// Distance from the last stamp to the last sample, at most one stamp step.
    carry: f32,
    /// Stamps so far: the next stamp's seed, so noise alphas don't repeat from sample to sample.
    stamps: u32,
}

impl UvStrokeState {
    /// Turn one pressure sample into resolution-independent dabs. The consumer may add mirrored
    /// copies to each batch. Those copies do not affect spacing or the seed of the next dab.
    /// A consumer error stops this segment. Discard the sampler when abandoning the stroke.
    pub(crate) fn sample<E>(
        &mut self,
        settings: &BrushSettings,
        uv: Vec2,
        pressure: f32,
        height_over_width: f32,
        mut consume: impl FnMut(&mut Vec<UvStamp>) -> Result<(), E>,
    ) -> Result<(), E> {
        let radius = settings.uv_stamp_radius(pressure);
        let step = stamp_step(settings, radius);
        let angle = match self.last {
            Some(previous) if settings.follow_path && uv != previous => {
                settings.angle + ((previous.y - uv.y) * height_over_width).atan2(uv.x - previous.x).to_degrees() - 90.0
            }
            _ => settings.angle,
        };
        let (start, segment, mut distance) = match self.last.replace(uv) {
            None => (uv, Vec2::ZERO, 0.0),
            // Pressure can shrink the step below the carry from the preceding sample
            Some(previous) => (previous, uv - previous, (step - self.carry).max(0.0)),
        };
        let length = Vec2::new(segment.x, segment.y * height_over_width).length();
        let mut batch = Vec::new();
        let mut stamped = 0;
        let mut stalled = false;
        while distance <= length && !stalled {
            batch.clear();
            while distance <= length && batch.len() < UV_STAMP_BATCH {
                let center = start + segment * (distance / length.max(f32::MIN_POSITIVE));
                let seed = self.stamps.wrapping_add((stamped + batch.len()) as u32);
                batch.push(UvStamp { clip: None, center, radius, angle, flow: settings.flow, hardness: settings.hardness, seed, source: None });

                // Far from the origin a step no longer moves the distance, so the end is never reached
                stalled = distance + step <= distance;
                if stalled {
                    break;
                }

                distance += step;
            }
            stamped += batch.len();
            consume(&mut batch)?;
        }

        // The carry stays within one step even when the segment ended early
        self.carry = (length - (distance - step)).min(step);
        self.stamps = self.stamps.wrapping_add(stamped as u32);

        Ok(())
    }
}

/// Interpolate in the full 2D grid, then rasterize the part of each dab inside each
/// touched tile at that tile's resolution. Limit the expanded batches even for large brushes.
pub(crate) fn paint_tiles<E>(layout: &texturecraft_core::BlockScales, stamps: &[UvStamp], mut paint: impl FnMut(&[UvStamp]) -> Result<(), E>) -> Result<(), E> {
    if layout.layout().2.is_empty() {
        return paint(stamps);
    }

    let mut batch = Vec::new();
    for stamp in stamps {
        for part in dab_parts(layout, *stamp) {
            batch.push(part);
            if batch.len() == UV_STAMP_BATCH {
                paint(&batch)?;
                batch.clear();
            }
        }
    }

    if !batch.is_empty() {
        paint(&batch)?;
    }

    Ok(())
}

/// Emit the clipped atlas parts of one dab in a mixed-resolution layout.
pub(crate) fn dab_parts(layout: &texturecraft_core::BlockScales, stamp: UvStamp) -> impl Iterator<Item = UvStamp> + '_ {
    let (block, columns, scales) = layout.layout();
    let rows = scales.len() as u32 / columns.max(1);
    let width = (block * columns) as f32;
    let height = (block * rows) as f32;
    let reach = stamp.radius * texturecraft_paint::Stamp::PLANAR_RADIUS_SCALE;

    layout.dab_parts(stamp.center.to_array(), reach).map(move |(center, scale, [left, top, right, bottom])| {
        let clip = [left * width, top * height, right * width, bottom * height].map(|edge| edge.round() as u32);
        UvStamp { center: Vec2::from_array(center), radius: stamp.radius * scale, clip: Some(clip), ..stamp }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_segment_is_stamped_all_the_way_to_its_end() {
        // A zero radius gives the shortest step, so a long segment needs the most stamps
        let settings = BrushSettings { size: 0.0, ..BrushSettings::default() };
        let end = Vec2::new(3.0, 0.0);
        let mut state = UvStrokeState::default();
        state
            .sample(&settings, Vec2::ZERO, 1.0, 1.0, |batch| {
                batch.clear();
                Ok::<_, ()>(())
            })
            .unwrap();

        let (mut count, mut last_x) = (0usize, 0.0f32);
        state
            .sample(&settings, end, 1.0, 1.0, |batch| {
                count += batch.len();
                last_x = batch.last().map_or(last_x, |stamp| stamp.center.x);
                Ok::<_, ()>(())
            })
            .unwrap();

        assert!(count > 2 * UV_STAMP_BATCH, "many batches");
        assert!(end.x - last_x <= 2.0 * MIN_UV_STAMP_STEP, "the last stamp sits at the end of the segment, not part way");
    }

    #[test]
    fn a_consumer_error_stops_sampling_the_rest_of_a_long_segment() {
        let settings = BrushSettings { size: 0.0, ..BrushSettings::default() };
        let mut stroke = UvStrokeState::default();
        stroke.sample(&settings, Vec2::ZERO, 1.0, 1.0, |_| Ok::<_, ()>(())).unwrap();
        let mut batches = 0;

        let result = stroke.sample(&settings, Vec2::new(3.0, 0.0), 1.0, 1.0, |_| {
            batches += 1;
            Err("aborted")
        });

        assert_eq!(result, Err("aborted"));
        assert_eq!(batches, 1, "the remaining batches must not be generated");
    }
}
