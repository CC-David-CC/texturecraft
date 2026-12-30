//! Pictures of what the brush settings do: the brush's stroke, its stamp turned to its Angle, a strip of jittered
//! dabs, its alpha and the alignment modes

use std::any::Any;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use craft::ui::primitives::{ContentPainterCx, PaintShape, Revision, StrokeWidth, ThumbRender, ThumbRequest};
use egui::{ColorImage, Pos2, Rect, pos2};
use texturecraft_engine::compose::ImageRes;
use texturecraft_engine::paint::{Alignment, BrushSettings};

use crate::brush_stroke_preview::{STROKE_ASPECT, stroke_image};
use crate::preview_image::stroke_strip;

/// The stamp's radius in the Orientation picture, as a share of half its side: room for the dial's ring around it
const STAMP_RADIUS_SHARE: f32 = 0.62;

/// The dial's ring radius, as a share of half the picture's side
const RING_RADIUS_SHARE: f32 = 0.86;

/// How far the Angle tick reaches in and out of the ring, in points
const TICK_REACH: f32 = 3.0;

/// How far a dab may reach from the strip's centre line, as a share of half its height
const STRIP_REACH_SHARE: f32 = 0.85;

/// The least spacing between the strip's dabs, in stamp diameters, so each dab reads on its own
const STRIP_DAB_SPACING: f32 = 1.4;

/// The pre-port strip was about 300 points wide by 40 high. At this aspect the default spacing leaves
/// room for six dabs, including the space on either side of their centres.
const JITTER_ASPECT: f32 = 7.5;

/// What a brush stroke picture's columns are tinted with
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StrokeTint {
    /// One sRGB colour along the whole stroke
    Flat([u8; 3]),
    /// A mask's gray read at even steps across the stroke, from its start to its end
    MaskGray(Arc<[u8]>),
}

impl StrokeTint {
    /// The tint of each of `width` pixel columns: a gray sample covers an equal share of the width
    fn columns(&self, width: usize) -> Vec<[u8; 3]> {
        match self {
            StrokeTint::Flat(color) => vec![*color; width],
            StrokeTint::MaskGray(samples) => (0..width)
                .map(|x| {
                    let across = (x as f32 + 0.5) / width as f32;
                    let sample = ((across * samples.len() as f32) as usize).min(samples.len().saturating_sub(1));
                    [samples.get(sample).copied().unwrap_or(u8::MAX); 3]
                })
                .collect(),
        }
    }
}

/// A picture of the brush, drawn through the app's thumbnail source. The brush's image alpha is held weakly: the
/// thumbnail store keeps its keys, and a strong reference there would keep every decoded alpha it ever showed alive.
/// Stamp, jitter and alpha pictures are drawn in the sRGB ink their host resolved, which is part of their key so a
/// theme change draws them again.
#[derive(Clone, Debug)]
pub(crate) enum BrushPicture {
    /// The brush's stamps along a hand-drawn gesture, tinted column by column
    Stroke { brush: BrushSettings, alpha: Option<Weak<ImageRes>>, tint: StrokeTint },
    /// The brush's own stamp turned to its Angle
    Stamp { brush: BrushSettings, alpha: Option<Weak<ImageRes>>, tint: [u8; 3] },
    /// A row of the brush's dabs scattered by its jitters
    Jitter { brush: BrushSettings, alpha: Option<Weak<ImageRes>>, tint: [u8; 3] },
    /// The brush's alpha as its Parameters shape it, upright
    Alpha { brush: BrushSettings, alpha: Option<Weak<ImageRes>>, tint: [u8; 3] },
}

impl BrushPicture {
    /// The stroke of `brush` with the image alpha `alpha`, its columns tinted by `tint`
    pub(crate) fn stroke(brush: &BrushSettings, alpha: Option<&Arc<ImageRes>>, tint: StrokeTint) -> Self {
        BrushPicture::Stroke { brush: brush.clone(), alpha: alpha.map(Arc::downgrade), tint }
    }

    /// The stamp of `brush` with the image alpha `alpha`, in the sRGB ink `tint`
    pub(crate) fn stamp(brush: &BrushSettings, alpha: Option<&Arc<ImageRes>>, tint: [u8; 3]) -> Self {
        BrushPicture::Stamp { brush: brush.clone(), alpha: alpha.map(Arc::downgrade), tint }
    }

    /// The jitter strip of `brush` with the image alpha `alpha`, in the sRGB ink `tint`
    pub(crate) fn jitter(brush: &BrushSettings, alpha: Option<&Arc<ImageRes>>, tint: [u8; 3]) -> Self {
        BrushPicture::Jitter { brush: brush.clone(), alpha: alpha.map(Arc::downgrade), tint }
    }

    /// The alpha of `brush`, the image alpha `alpha` when it has one, shaped by the brush's hardness and parameters, in
    /// the sRGB ink `tint`
    pub(crate) fn alpha(brush: &BrushSettings, alpha: Option<&Arc<ImageRes>>, tint: [u8; 3]) -> Self {
        BrushPicture::Alpha { brush: brush.clone(), alpha: alpha.map(Arc::downgrade), tint }
    }

    fn brush(&self) -> &BrushSettings {
        match self {
            BrushPicture::Stroke { brush, .. } | BrushPicture::Stamp { brush, .. } | BrushPicture::Jitter { brush, .. } | BrushPicture::Alpha { brush, .. } => {
                brush
            }
        }
    }

    fn image(&self) -> Option<&Weak<ImageRes>> {
        match self {
            BrushPicture::Stroke { alpha, .. } | BrushPicture::Stamp { alpha, .. } | BrushPicture::Jitter { alpha, .. } | BrushPicture::Alpha { alpha, .. } => {
                alpha.as_ref()
            }
        }
    }

    fn tint(&self) -> StrokeTint {
        match self {
            BrushPicture::Stroke { tint, .. } => tint.clone(),
            BrushPicture::Stamp { tint, .. } | BrushPicture::Jitter { tint, .. } | BrushPicture::Alpha { tint, .. } => StrokeTint::Flat(*tint),
        }
    }

    /// Which picture this is: the stroke, the stamp, the jitter strip or the alpha
    pub(crate) fn kind(&self) -> u8 {
        match self {
            BrushPicture::Stroke { .. } => 0,
            BrushPicture::Stamp { .. } => 1,
            BrushPicture::Jitter { .. } => 2,
            BrushPicture::Alpha { .. } => 3,
        }
    }

    /// Every brush setting as bytes: the renders read many of them (hardness, the alpha parameters, the library
    /// alpha, the jitters), so the whole brush is covered and no field a render reads is ever missed
    fn brush_bytes(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(self.brush()).ok()
    }

    /// What tells two pictures apart: the kind, the brush, the alpha image by identity and the tint. `None` when the
    /// brush cannot be written out, so the picture is never taken for another.
    #[allow(clippy::type_complexity)]
    fn fingerprint(&self) -> Option<(u8, Vec<u8>, Option<*const ImageRes>, StrokeTint)> {
        Some((self.kind(), self.brush_bytes()?, self.image().map(Weak::as_ptr), self.tint()))
    }

    /// The version of the picture: a new brush, alpha image or tint draws it again; a picture without a fingerprint
    /// takes a new version each time
    pub(crate) fn revision(&self) -> Revision {
        static UNFINGERPRINTED: AtomicU64 = AtomicU64::new(0);
        match self.fingerprint() {
            Some(fingerprint) => Revision::of(&fingerprint),
            None => Revision::of(&UNFINGERPRINTED.fetch_add(1, Ordering::Relaxed)),
        }
    }

    /// The lease on the alpha image's address while the store refers to it: the `Weak` keeps the allocation from
    /// being reused for another image without keeping the decoded pixels
    pub(crate) fn guard(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        self.image().map(|alpha| Arc::new(alpha.clone()) as Arc<dyn Any + Send + Sync>)
    }

    /// The picture's width for its height: the gesture's for a stroke, a square for a stamp or an alpha, a strip for
    /// the jitters
    pub(crate) fn aspect(&self) -> f32 {
        match self {
            BrushPicture::Stroke { .. } => STROKE_ASPECT,
            BrushPicture::Stamp { .. } | BrushPicture::Alpha { .. } => 1.0,
            BrushPicture::Jitter { .. } => JITTER_ASPECT,
        }
    }

    /// The picture at its aspect with its longest side `request.side`; blank once the brush's alpha image is gone
    pub(crate) fn render(&self, request: &ThumbRequest) -> ThumbRender {
        let image = match self.image() {
            Some(alpha) => match alpha.upgrade() {
                Some(image) => Some(image),
                None => return ThumbRender::Blank,
            },
            None => None,
        };
        let size = picture_size(self.aspect(), request.side);
        let pixels_per_point = request.pixels_per_point;
        let image = image.as_deref();
        let tints = self.tint().columns(size[0]);
        let picture = match self {
            BrushPicture::Stroke { brush, .. } => stroke_image(brush, image, size, pixels_per_point, &tints),
            BrushPicture::Stamp { brush, .. } => stamp_image(brush, image, size, pixels_per_point, &tints),
            BrushPicture::Jitter { brush, .. } => jitter_image(brush, image, size, pixels_per_point, &tints),
            BrushPicture::Alpha { brush, .. } => alpha_image(brush, image, size, pixels_per_point, &tints),
        };
        ThumbRender::Ready(picture)
    }
}

impl PartialEq for BrushPicture {
    fn eq(&self, other: &Self) -> bool {
        match (self.fingerprint(), other.fingerprint()) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
}

// A picture whose brush cannot be written out equals nothing, itself included; the others compare bytes and addresses
impl Eq for BrushPicture {}

impl Hash for BrushPicture {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.fingerprint().hash(state);
    }
}

/// The pixel size of a picture `aspect` times as wide as high whose longest side is `side`
fn picture_size(aspect: f32, side: u32) -> [usize; 2] {
    let side = side.max(1) as f32;
    let (width, height) = if aspect >= 1.0 { (side, side / aspect) } else { (side * aspect, side) };
    [width.round().max(1.0) as usize, height.round().max(1.0) as usize]
}

/// The brush's own stamp turned to its Angle, alone in a `size` square: jitter, flow and opacity left out so only the shape and its turn show
pub(crate) fn stamp_image(brush: &BrushSettings, image: Option<&ImageRes>, size: [usize; 2], _pixels_per_point: f32, tints: &[[u8; 3]]) -> ColorImage {
    let still = BrushSettings {
        jitter_size: 0.0,
        jitter_angle: 0.0,
        jitter_flow: 0.0,
        jitter_position: 0.0,
        follow_path: false,
        flow: 1.0,
        opacity: 1.0,
        ..brush.clone()
    };
    let center = (size[0] as f32 * 0.5, size[1] as f32 * 0.5);
    let radius = center.0.min(center.1) * STAMP_RADIUS_SHARE;

    // A curve that stays put lays exactly one stamp
    stroke_strip(&still, image, size, |_| radius, |_| center, |x| column_tint(tints, x))
}

/// The brush's alpha as its Parameters shape it, upright: the Alpha section's Parameters picture
pub(crate) fn alpha_image(brush: &BrushSettings, image: Option<&ImageRes>, size: [usize; 2], pixels_per_point: f32, tints: &[[u8; 3]]) -> ColorImage {
    stamp_image(&BrushSettings { angle: 0.0, ..brush.clone() }, image, size, pixels_per_point, tints)
}

/// A row of the brush's dabs across a `size` strip, scattered by its four jitters; dabs shrink as Position Jitter grows so the scatter stays inside
pub(crate) fn jitter_image(brush: &BrushSettings, image: Option<&ImageRes>, size: [usize; 2], _pixels_per_point: f32, tints: &[[u8; 3]]) -> ColorImage {
    let spaced = BrushSettings { spacing: brush.spacing.max(STRIP_DAB_SPACING), follow_path: false, flow: 1.0, opacity: 1.0, ..brush.clone() };
    let (width, middle) = (size[0] as f32, size[1] as f32 * 0.5);

    // A dab lands up to Position Jitter radii from the line, so its radius and that reach together fill the strip's half height
    let radius = middle * STRIP_REACH_SHARE / (1.0 + brush.jitter_position.max(0.0));
    let curve = |t: f32| (radius + t * (width - 2.0 * radius), middle);
    stroke_strip(&spaced, image, size, |_| radius, curve, |x| column_tint(tints, x))
}

fn column_tint(tints: &[[u8; 3]], x: usize) -> [u8; 3] {
    tints.get(x).copied().unwrap_or([u8::MAX; 3])
}

/// Outline the jitter well in the same control edge ink as the Angle dial.
pub(crate) fn jitter_border(cx: &ContentPainterCx, rect: Rect) {
    cx.with_draw(|draw| {
        let outline = PaintShape::Rect(rect, egui::CornerRadius::ZERO);
        draw.stroke(&outline, StrokeWidth::Thin, draw.role(|colors| colors.line.control_edge));
    });
}

/// The dial around the Orientation picture's stamp: a ring in the control edge ink and an accent tick at `angle`
/// degrees (counter-clockwise from the right, as the stamp turns)
pub(crate) fn dial_ring(cx: &ContentPainterCx, rect: Rect, angle: f32) {
    let center = rect.center();
    let ring = rect.width().min(rect.height()) * 0.5 * RING_RADIUS_SHARE;
    let (sin, cos) = angle.to_radians().sin_cos();
    let at = |reach: f32| pos2(center.x + reach * cos, center.y - reach * sin);
    cx.with_draw(|draw| {
        draw.stroke(&PaintShape::Circle(center, ring), StrokeWidth::Thin, draw.role(|colors| colors.line.control_edge));
        draw.stroke(&PaintShape::Path(vec![at(ring - TICK_REACH), at(ring + TICK_REACH)]), StrokeWidth::Medium, draw.role(|colors| colors.accent.indicator));
    });
}

/// Points along the Alignment picture's surface
const SURFACE_POINTS: usize = 16;

/// The surface's bulge and the stamp's height above it, as shares of the picture's height
const SURFACE_BULGE_SHARE: f32 = 0.45;
const STAMP_LIFT_SHARE: f32 = 0.12;

/// Margin inside the Alignment picture, in points
const ALIGNMENT_INSET: f32 = 2.0;

/// The middle share of the surface the stamp covers
const STAMP_SPAN_SHARE: f32 = 0.6;

/// How an Alignment lays the stamp on a curved surface: bent along it (Tangent | Wrap) or flat towards the view
/// (Camera); the surface in the muted text ink, the stamp in the accent
pub(crate) fn alignment_picture(cx: &ContentPainterCx, rect: Rect, alignment: Alignment) {
    let rect = rect.shrink(ALIGNMENT_INSET);
    let bulge = rect.height() * SURFACE_BULGE_SHARE;
    let surface_y = |across: f32| rect.bottom() - bulge * (1.0 - across * across);
    let point = |across: f32, lift: f32| pos2(rect.center().x + across * rect.width() * 0.5, surface_y(across) - lift);
    let line = |from: f32, to: f32, lift: f32| -> Vec<Pos2> {
        (0..=SURFACE_POINTS).map(|step| point(from + (to - from) * step as f32 / SURFACE_POINTS as f32, lift)).collect()
    };

    let lift = rect.height() * STAMP_LIFT_SHARE;
    let stamp = match alignment {
        Alignment::Tangent => line(-STAMP_SPAN_SHARE, STAMP_SPAN_SHARE, lift),
        Alignment::Camera => {
            let top = surface_y(0.0) - lift;
            vec![pos2(point(-STAMP_SPAN_SHARE, 0.0).x, top), pos2(point(STAMP_SPAN_SHARE, 0.0).x, top)]
        }
    };
    cx.with_draw(|draw| {
        draw.stroke(&PaintShape::Path(line(-1.0, 1.0, 0.0)), StrokeWidth::Thin, draw.role(|colors| colors.text.muted));
        draw.stroke(&PaintShape::Path(stamp), StrokeWidth::Medium, draw.role(|colors| colors.accent.indicator));
    });
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::paint::BrushAlpha;

    use super::*;

    const STAMP_SIZE: [usize; 2] = [48, 48];
    const STRIP_SIZE: [usize; 2] = [240, 40];

    fn white(width: usize) -> Vec<[u8; 3]> {
        vec![[u8::MAX; 3]; width]
    }

    #[test]
    fn the_stamp_turns_with_angle() {
        let upright = BrushSettings { alpha: BrushAlpha::Streaks, angle: 0.0, ..BrushSettings::default() };
        let turned = BrushSettings { angle: 45.0, ..upright.clone() };

        let picture = |brush: &BrushSettings| stamp_image(brush, None, STAMP_SIZE, 1.0, &white(STAMP_SIZE[0])).pixels;

        assert!(picture(&upright).iter().any(|pixel| pixel.a() > 0), "the stamp shows");
        assert_ne!(picture(&upright), picture(&turned));
    }

    /// With the default spacing, the pre-port strip shows six separate dabs across the Properties panel.
    #[test]
    fn the_default_jitter_preview_fits_six_distinct_dabs() {
        let picture = BrushPicture::jitter(&BrushSettings::default(), None, [u8::MAX; 3]);
        let ThumbRender::Ready(strip) = picture.render(&ThumbRequest::for_cell(288.0, 1.0)) else {
            panic!("the default brush has a preview");
        };

        let middle = strip.pixels.chunks(strip.size[0]).nth(strip.size[1] / 2).unwrap();
        let dabs = middle.split(|pixel| pixel.a() == 0).filter(|run| !run.is_empty()).count();

        assert_eq!(dabs, 6);
    }

    #[test]
    fn each_jitter_changes_the_strip() {
        let steady = BrushSettings { hardness: 1.0, ..BrushSettings::default() };
        let strip = |brush: &BrushSettings| jitter_image(brush, None, STRIP_SIZE, 1.0, &white(STRIP_SIZE[0])).pixels;
        let jittered = [
            BrushSettings { jitter_size: 0.8, ..steady.clone() },
            BrushSettings { jitter_flow: 0.8, ..steady.clone() },
            BrushSettings { jitter_angle: 0.8, alpha: BrushAlpha::Streaks, ..steady.clone() },
            BrushSettings { jitter_position: 1.0, ..steady.clone() },
        ];

        for brush in &jittered {
            let unjittered = BrushSettings { jitter_size: 0.0, jitter_flow: 0.0, jitter_angle: 0.0, jitter_position: 0.0, ..brush.clone() };
            assert_ne!(strip(brush), strip(&unjittered), "{brush:?}");
        }
    }

    /// A brush picture kind's constructor, tinted white
    type WhitePicture = fn(&BrushSettings, Option<&Arc<ImageRes>>) -> BrushPicture;

    #[test]
    fn a_held_picture_does_not_keep_the_brush_alpha_alive() {
        const ALPHA_SIDE_PX: u32 = 1024;
        let brush = BrushSettings::default();
        let request = ThumbRequest::for_cell(48.0, 1.0);
        let constructors: [WhitePicture; 4] = [
            |brush, alpha| BrushPicture::stroke(brush, alpha, StrokeTint::Flat([u8::MAX; 3])),
            |brush, alpha| BrushPicture::stamp(brush, alpha, [u8::MAX; 3]),
            |brush, alpha| BrushPicture::jitter(brush, alpha, [u8::MAX; 3]),
            |brush, alpha| BrushPicture::alpha(brush, alpha, [u8::MAX; 3]),
        ];

        for build in constructors {
            let pixels = vec![[0.5, 0.5, 0.5, 1.0]; (ALPHA_SIDE_PX * ALPHA_SIDE_PX) as usize];
            let alpha = Arc::new(ImageRes::new(ALPHA_SIDE_PX, ALPHA_SIDE_PX, pixels, false));
            let picture = build(&brush, Some(&alpha));
            // What the thumbnail store holds: the key and its revision's guard
            let kept = picture.clone();
            let guard = kept.guard();
            assert!(matches!(kept.render(&request), ThumbRender::Ready(_)), "{kept:?} draws while its alpha lives");

            let probe = Arc::downgrade(&alpha);
            drop(alpha);
            drop(picture);

            assert!(probe.upgrade().is_none(), "{kept:?} keeps the decoded alpha alive");
            assert!(guard.is_some(), "the store keeps a lease on the alpha's address");
            assert!(matches!(kept.render(&request), ThumbRender::Blank), "{kept:?} draws nothing once its alpha is gone");
        }
    }
}
