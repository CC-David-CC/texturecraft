//! The one definition of the brush value ranges, in the units `tool.brush` takes (percent for size,
//! spacing, jitter and flow), shared by the engine commands and every panel that shows a brush value.

use std::ops::RangeInclusive;

/// Brush size the UI's full size slider stands for
pub const MAX_BRUSH_SIZE: f32 = 0.25;

/// Smallest brush size (radius as a fraction of the mesh diagonal); also the floor of the brush pattern's scale
pub const MIN_BRUSH_SIZE: f32 = 0.0005;

/// Full value of the UI's 0–100 brush scales
pub const PERCENT: f32 = 100.0;

/// Size's track, in percent of the largest brush
pub const SIZE_PERCENT: RangeInclusive<f32> = 0.05..=100.0;

/// Spacing's track, in percent of the brush's diameter
pub const SPACING_PERCENT: RangeInclusive<f32> = 1.0..=1000.0;

/// Position jitter's track, in percent of the stamp's radius
pub const POSITION_JITTER_PERCENT: RangeInclusive<f32> = 0.0..=400.0;

/// A plain 0–100 percent track (minimum size, flow, opacity)
pub const FRACTION_PERCENT: RangeInclusive<f32> = 0.0..=100.0;

/// What Angle may be, in degrees
pub const ANGLE: RangeInclusive<f32> = -180.0..=180.0;

/// What each Angle fade limit may be, in degrees
pub const ANGLE_FADE: RangeInclusive<f32> = 0.0..=90.0;

/// The range of Stamp depth, as a factor of the brush size
pub const STAMP_DEPTH: RangeInclusive<f32> = 0.05..=4.0;

/// Lazy mouse distance's track, in pixels
pub const LAZY_DISTANCE_PX: RangeInclusive<f32> = 1.0..=200.0;

/// The Lazy mouse distance a switched-on lazy mouse starts with, in pixels
pub const DEFAULT_LAZY_DISTANCE_PX: f32 = 20.0;
