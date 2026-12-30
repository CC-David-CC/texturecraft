//! The Resolution of a cooked source, Relative (follows the texture set) or Fixed, each size pictured against the texture set's: a material's band, a procedural slot's row

use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::pickers::Select;
use craft::ui::primitives::{ContentPainterCx, Glyph, IconSpec, StrokeWidth};
use craft::ui::runtime::env::Label;
use craft::ui::sections::Section;
use craft::ui::style::{UiTokens, rgba_color};
use egui::{Color32, CornerRadius, Painter, Rect, Stroke, StrokeKind, Ui, vec2};
use texturecraft_engine::core::{CookResolution, MAX_RESOLUTION};

use crate::i18n::tr;

/// Side of the grey square (this source) for factors 1/8 … ×8, as a share of the picture's side
const RATIO_SIDES: [f32; 7] = [0.12, 0.22, 0.32, 0.46, 0.66, 0.84, 1.0];

/// Side of the accent outline (the texture set) as a share of the picture's side
const TEXTURE_SET_SIDE: f32 = 0.42;

/// The smallest fixed size the list offers
const SMALLEST_FIXED: u32 = 256;

/// The Relative segment's picture: the texture set's own size, outlined as following it
static RELATIVE_PICTURE: RatioGlyph = RatioGlyph { factor: 0, related: true };

/// The Fixed segment's picture: the texture set's own size, standing alone
static FIXED_PICTURE: RatioGlyph = RatioGlyph { factor: 0, related: false };

/// The Resolution band, folded by default with the size in its header; returns the resolution picked
pub(crate) fn resolution_band(ui: &mut Ui, current: CookResolution, texture_set: u32) -> Option<CookResolution> {
    let size = current.size(texture_set);
    let relative = matches!(current, CookResolution::Relative(_));
    let summary = Label::from(format!("{size} × {size}"));
    let modes =
        [Entry::new(true, tr("Relative")).icon(IconSpec::glyph(&RELATIVE_PICTURE)), Entry::new(false, tr("Fixed")).icon(IconSpec::glyph(&FIXED_PICTURE))];

    // PLAN: the sheet names `Section::fixed`, which is always open; the band folds, so it is a collapsible section that starts closed
    let shown = Section::new(tr("Resolution"))
        .initially_open(false)
        .controls(move |ui, _| {
            Text::new(summary.clone()).shade(Shade::Muted).show(ui);
        })
        .show(ui, |ui, _| {
            let switched = Segmented::new(tr("Resolution mode"), Bind::given(relative), &modes)
                .show(ui)
                .events
                .committed()
                .map(|&to_relative| switched_mode(to_relative, size, texture_set));
            let picked = match current {
                CookResolution::Relative(factor) => {
                    let entries: Vec<Entry<i8>> = fitting_factors(texture_set).map(|factor| Entry::new(factor, relative_name(factor, texture_set))).collect();
                    Select::new(tr("Size"), Bind::given(factor), &entries)
                        .picture(|factor: &i8, cx: &ContentPainterCx<'_>, rect: Rect| ratio_picture(cx, rect, *factor, true))
                        .show(ui)
                        .events
                        .committed()
                        .map(|&factor| CookResolution::Relative(factor))
                }
                CookResolution::Fixed(_) => {
                    let entries: Vec<Entry<u32>> = fixed_sizes().map(|size| Entry::new(size, fixed_name(size))).collect();
                    Select::new(tr("Size"), Bind::given(size), &entries)
                        .picture(move |size: &u32, cx: &ContentPainterCx<'_>, rect: Rect| ratio_picture(cx, rect, factor_of(*size, texture_set), false))
                        .show(ui)
                        .events
                        .committed()
                        .map(|&size| CookResolution::Fixed(size))
                }
            };
            switched.or(picked)
        });
    shown.inner.flatten()
}

/// The resolution the Relative | Fixed switch moves `size` to: Fixed keeps the size, Relative the nearest factor the
/// texture set can cook at, else the texture set's own
fn switched_mode(to_relative: bool, size: u32, texture_set: u32) -> CookResolution {
    if !to_relative {
        return CookResolution::Fixed(size);
    }
    let factor = factor_of(size, texture_set);
    if fits(texture_set, factor) { CookResolution::Relative(factor) } else { CookResolution::TEXTURE_SET }
}

/// The Resolution row of a procedural slot's card: one list with the texture set's factors under Relative and fixed sizes under Fixed; returns the resolution picked
pub(crate) fn resolution_row(ui: &mut Ui, current: CookResolution, texture_set: u32) -> Option<CookResolution> {
    let mut entries = vec![Entry::heading(tr("Relative"))];
    entries.extend(fitting_factors(texture_set).map(|factor| Entry::new(CookResolution::Relative(factor), relative_name(factor, texture_set))));
    entries.push(Entry::heading(tr("Fixed")));
    entries.extend(fixed_sizes().map(|size| Entry::new(CookResolution::Fixed(size), fixed_name(size))));
    Select::new(tr("Resolution"), Bind::given(current), &entries)
        .picture(move |resolution: &CookResolution, cx: &ContentPainterCx<'_>, rect: Rect| {
            let related = matches!(resolution, CookResolution::Relative(_));
            ratio_picture(cx, rect, factor_of(resolution.size(texture_set), texture_set), related);
        })
        .show(ui)
        .events
        .committed()
        .copied()
}

/// A relative entry's name: its factor and the size it makes of the texture set's
fn relative_name(factor: i8, texture_set: u32) -> String {
    format!("{}  ·  {}", factor_name(factor), CookResolution::Relative(factor).size(texture_set))
}

/// A fixed entry's name
fn fixed_name(size: u32) -> String {
    format!("{size} × {size}")
}

/// The factors the texture set can cook at, smallest first
fn fitting_factors(texture_set: u32) -> impl Iterator<Item = i8> {
    CookResolution::FACTORS.filter(move |factor| fits(texture_set, *factor))
}

/// The sizes a fixed resolution offers, smallest first
fn fixed_sizes() -> impl Iterator<Item = u32> {
    std::iter::successors(Some(SMALLEST_FIXED), |size| size.checked_mul(2)).take_while(|size| *size <= MAX_RESOLUTION)
}

/// Whether the texture set's size times 2^`factor` can be cooked
fn fits(texture_set: u32, factor: i8) -> bool {
    let shift = u32::from(factor.unsigned_abs());
    let size = if factor >= 0 { 1u32.checked_shl(shift).and_then(|scale| texture_set.checked_mul(scale)) } else { texture_set.checked_shr(shift) };
    size.is_some_and(CookResolution::cookable)
}

/// The factor (a power of two, within the list's) from the texture set's size to `size`
fn factor_of(size: u32, texture_set: u32) -> i8 {
    let steps = i64::from(size.max(1).ilog2()) - i64::from(texture_set.max(1).ilog2());
    let (low, high) = (CookResolution::FACTORS.start(), CookResolution::FACTORS.end());
    i8::try_from(steps.clamp(i64::from(*low), i64::from(*high))).unwrap_or_default()
}

/// A factor's name in the list: 1/8 … Texture set … ×8 (a factor outside the list, from a loaded project, is named as its nearest end)
fn factor_name(factor: i8) -> String {
    match factor.clamp(*CookResolution::FACTORS.start(), *CookResolution::FACTORS.end()) {
        0 => tr("Texture set").to_owned(),
        negative if negative < 0 => format!("1/{}", 1u32 << negative.unsigned_abs()),
        positive => format!("×{}", 1u32 << positive),
    }
}

/// An entry's picture in a list: the size `factor` makes against the texture set's
fn ratio_picture(cx: &ContentPainterCx<'_>, rect: Rect, factor: i8, related: bool) {
    let ink = cx.ink();
    cx.with_draw(|draw| RatioGlyph { factor, related }.paint_draw(draw, rect, ink, false));
}

/// This source (grey square) against the texture set (accent outline, when the size follows it), inked from the theme
#[derive(Clone, Copy, Debug, PartialEq, craft::ui::contract::MemoProps)]
struct RatioGlyph {
    /// The power of two from the texture set's size to this source's
    factor: i8,
    /// The size follows the texture set
    related: bool,
}

impl Glyph for RatioGlyph {
    fn paint(&self, painter: &Painter, tokens: &UiTokens, rect: Rect, _: Color32, _: bool) {
        let colors = &tokens.color;
        painter.rect_filled(rect, CornerRadius::ZERO, rgba_color(colors.surface.sunken));
        let step = usize::try_from(i32::from(self.factor) - i32::from(*CookResolution::FACTORS.start())).unwrap_or_default();
        let side = RATIO_SIDES.get(step).copied().unwrap_or(1.0) * rect.width();
        painter.rect_filled(Rect::from_center_size(rect.center(), vec2(side, side)), CornerRadius::ZERO, rgba_color(colors.text.muted));
        if self.related {
            let side = TEXTURE_SET_SIDE * rect.width();
            let stroke = Stroke::new(StrokeWidth::Thin.points(tokens, painter.pixels_per_point()), rgba_color(colors.accent.indicator));
            painter.rect_stroke(Rect::from_center_size(rect.center(), vec2(side, side)), CornerRadius::ZERO, stroke, StrokeKind::Inside);
        }
    }
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::core::{CookResolution, MAX_RESOLUTION};

    use super::{factor_name, factor_of, fits};

    #[test]
    fn factors_name_and_fit_the_texture_set() {
        // PLAN: the sheet's "a larger factor never fits where a smaller one does not" fails below the texture set (1/2
        // of the smallest set does not fit while the set itself does); the fitting factors grow outward from the set's own
        for texture_set in [1, 128, 256, 2048, MAX_RESOLUTION, u32::MAX] {
            for factor in CookResolution::FACTORS {
                if factor > 0 && fits(texture_set, factor) {
                    assert!(fits(texture_set, factor - 1), "×2^{factor} of {texture_set} fits but the next smaller factor does not");
                }
                if factor < 0 && fits(texture_set, factor) {
                    assert!(fits(texture_set, factor + 1), "1/2^{} of {texture_set} fits but the next larger factor does not", -factor);
                }
                if fits(texture_set, factor) {
                    let size = CookResolution::Relative(factor).size(texture_set);
                    assert_eq!(factor_of(size, texture_set), factor, "a fitting factor is found again from the size it makes");
                }
            }
        }

        for (size, texture_set) in [(0, 2048), (u32::MAX, 1), (1, u32::MAX), (2048, 0)] {
            assert!(CookResolution::FACTORS.contains(&factor_of(size, texture_set)), "{size} against {texture_set} is named inside the list");
        }
        assert!(!fits(u32::MAX, *CookResolution::FACTORS.end()), "a factor whose size overflows does not fit");
        assert_ne!(factor_name(-1), factor_name(1), "a half and a double are told apart");
    }

    #[test]
    fn a_factor_outside_the_list_is_named_as_its_nearest_end() {
        assert_eq!([i8::MIN, i8::MAX].map(factor_name), ["1/8", "×8"]);
    }
}
