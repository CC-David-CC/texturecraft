use serde::{Deserialize, Serialize};

/// The five handles of one Levels remap
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelsCurve {
    pub in_low: f32,
    pub in_high: f32,
    pub gamma: f32,
    pub out_low: f32,
    pub out_high: f32,
}

impl Default for LevelsCurve {
    fn default() -> Self {
        Self { in_low: 0.0, in_high: 1.0, gamma: 1.0, out_low: 0.0, out_high: 1.0 }
    }
}

impl LevelsCurve {
    /// The gamma a levels effect takes, typed or dragged
    pub const GAMMA_RANGE: std::ops::RangeInclusive<f32> = 0.01..=10.0;

    /// Narrowest input range the remap divides by, so handles on one value never divide by zero
    const MIN_INPUT_RANGE: f32 = 1e-5;

    /// Smallest gamma the remap raises by, so a zero gamma read from a file never divides by zero
    const MIN_GAMMA: f32 = 1e-3;

    pub(crate) fn apply(self, value: f32, clamp: bool) -> f32 {
        let range = self.in_high - self.in_low;
        let between = (value - self.in_low) / if range > 0.0 { range } else { Self::MIN_INPUT_RANGE };

        // An unclamped remap extrapolates linearly past the input handles
        let between = if clamp || (0.0..=1.0).contains(&between) {
            let unit_input = between.clamp(0.0, 1.0);
            if self.gamma == 1.0 { unit_input } else { unit_input.powf(1.0 / self.gamma.max(Self::MIN_GAMMA)) }
        } else {
            between
        };

        self.out_low + (self.out_high - self.out_low) * between
    }
}
