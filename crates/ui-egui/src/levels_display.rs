//! Which histogram the levels editor draws for a colour channel

use craft::imaging::ui::histogram::{ChannelColor, HistogramData};
use craft::ui::style::DataChannel;
use texturecraft_engine::compose::EffectHistogram;

use crate::i18n::n_;

/// The data colours of a colour's three components, in component order
const COMPONENT_CHANNELS: [DataChannel; 3] = [DataChannel::Red, DataChannel::Green, DataChannel::Blue];

/// A levels histogram's view: the three colours, all pooled, one colour, or luminance
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LevelsDisplay {
    #[default]
    Colors,
    Rgb,
    Red,
    Green,
    Blue,
    Luminance,
}

impl LevelsDisplay {
    pub(crate) const ALL: [LevelsDisplay; 6] =
        [LevelsDisplay::Colors, LevelsDisplay::Rgb, LevelsDisplay::Red, LevelsDisplay::Green, LevelsDisplay::Blue, LevelsDisplay::Luminance];

    /// The component being edited, or none for the combined Levels curve
    pub(crate) fn component(self) -> Option<usize> {
        match self {
            Self::Red => Some(0),
            Self::Green => Some(1),
            Self::Blue => Some(2),
            Self::Colors | Self::Rgb | Self::Luminance => None,
        }
    }

    /// Its word on the display switch, untranslated (short words of the reference's switch)
    pub(crate) fn word(self) -> &'static str {
        match self {
            LevelsDisplay::Colors => n_("Colors"),
            LevelsDisplay::Rgb => "RGB",
            LevelsDisplay::Red => "R",
            LevelsDisplay::Green => "G",
            LevelsDisplay::Blue => "B",
            LevelsDisplay::Luminance => n_("Lum"),
        }
    }

    /// The data colour its word reads in on the display switch: a single component's own; the views that mix or pool the components have none
    pub(crate) fn word_color(self) -> Option<DataChannel> {
        match self {
            LevelsDisplay::Red => Some(DataChannel::Red),
            LevelsDisplay::Green => Some(DataChannel::Green),
            LevelsDisplay::Blue => Some(DataChannel::Blue),
            LevelsDisplay::Colors | LevelsDisplay::Rgb | LevelsDisplay::Luminance => None,
        }
    }

    /// The bins it draws of `histogram`: the three components as blended ribbons, one component in its colour, or the pooled values or luminance in the neutral colour
    pub(crate) fn data(self, histogram: &EffectHistogram) -> HistogramData {
        let component = |index: usize| histogram.components.get(index).map(Vec::as_slice);
        let tone = |bins: &[u32], channel: DataChannel| HistogramData::tone(bins, ChannelColor::Channel(channel));
        match self {
            LevelsDisplay::Colors => match (component(0), component(1), component(2)) {
                (Some(red), Some(green), Some(blue)) => HistogramData::rgb([red, green, blue]),
                _ => {
                    let present: Vec<(&[u32], ChannelColor)> = COMPONENT_CHANNELS
                        .iter()
                        .enumerate()
                        .filter_map(|(index, channel)| component(index).map(|bins| (bins, ChannelColor::Channel(*channel))))
                        .collect();
                    HistogramData::channels(&present)
                }
            },
            LevelsDisplay::Red => tone(component(0).unwrap_or_default(), DataChannel::Red),
            LevelsDisplay::Green => tone(component(1).unwrap_or_default(), DataChannel::Green),
            LevelsDisplay::Blue => tone(component(2).unwrap_or_default(), DataChannel::Blue),
            LevelsDisplay::Rgb => tone(&histogram.all, DataChannel::Luma),
            LevelsDisplay::Luminance => tone(&histogram.luminance, DataChannel::Luma),
        }
    }

    /// The counts Auto fits the input range to: what the view shows, the three colours pooled
    pub(crate) fn auto_counts(self, histogram: &EffectHistogram) -> &[u32] {
        let component = |index: usize| histogram.components.get(index).map_or(histogram.all.as_slice(), Vec::as_slice);
        match self {
            LevelsDisplay::Colors | LevelsDisplay::Rgb => &histogram.all,
            LevelsDisplay::Red => component(0),
            LevelsDisplay::Green => component(1),
            LevelsDisplay::Blue => component(2),
            LevelsDisplay::Luminance => &histogram.luminance,
        }
    }
}
