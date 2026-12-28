//! Clone and smudge: strokes that carry channel values picked up from the texture set instead of
//! painting the tool's material. The carried values are kept straight (not premultiplied) per
//! channel next to the stroke alpha, so the live preview and the commit read them directly.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use texturecraft_compose::eval::FlatTile;
use texturecraft_compose::{Composite, MASK_CHANNEL, PaintTarget};
use texturecraft_core::Channel;
use texturecraft_geom::{NO_TRI, UvGBuffer};
use texturecraft_texel::{TILE, TILE_AREA, TileImage, from_u16};

use crate::commit::{dec, enc};
use crate::{StampBlending, StampSource};

mod lane;
mod pickup_reads;
mod pickup_snapshot;
mod tile_history;

pub use pickup_snapshot::PickupSnapshot;

/// How a refusal to composite a clone or smudge source on the GPU starts (the CPU then evaluates it)
pub const PICKUP_SOURCE_REFUSED: &str = "The GPU compositor cannot write the clone or smudge source: ";

use lane::Lane;
use pickup_reads::PickupReads;
use tile_history::TileHistory;

/// Per carried channel the source's straight values, and per channel its coverage
type ChannelCoverage = (Vec<(Channel, TileImage)>, Vec<TileImage>);
type GatherDabPart<'a> = dyn FnMut(&[(u32, u32, f32)], [f32; 2]) + 'a;

/// How a pickup stroke finds the values it deposits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickupMode {
    /// Copy the values `offset` texels away (source = destination + offset).
    Clone { offset: [i64; 2] },
    /// Drag values along the stroke: each stamp deposits what lay under the previous stamp,
    /// blended by `strength` (0..1).
    Smudge { strength: f32 },
}

mod clone_source;
pub use clone_source::CloneSource;

mod smudge_source;
pub use smudge_source::SmudgeSource;

mod smudge_lane;
pub use smudge_lane::SmudgeLane;

/// The values a clone or smudge stroke carries.
#[derive(Clone, Debug)]
pub struct Pickup {
    /// Mixed-resolution UV pickup reads by displayed distance across tile boundaries.
    uv_layout: texturecraft_core::BlockScales,
    tile_history: Vec<TileHistory>,
    pub mode: PickupMode,
    /// The frozen source values, premultiplied only when reading a paint target directly.
    source: Composite,
    /// Present for raw paint, holding any source images that need per-tile resampling.
    paint_to_resample: Option<BTreeMap<Channel, TileImage>>,
    /// How much of `source` there is to read per channel and texel (a single layer's coverage);
    /// None reads every channel everywhere.
    coverage: Option<BTreeMap<Channel, TileImage>>,
    mask: bool,
    snapshot: Option<Arc<PickupSnapshot>>,
    loaded: BTreeSet<(u32, u32)>,
    /// Texels outside the texture set's UV islands are never read.
    gbuf: Arc<UvGBuffer>,
    /// Straight values per painted channel; the stroke alpha lives in the stroke canvas.
    pub values: BTreeMap<Channel, TileImage>,
    /// With per-channel coverage: how much each channel received per texel, which replaces the
    /// stroke alpha for that channel (a channel only takes deposits where the layer had it).
    alphas: BTreeMap<Channel, TileImage>,
    /// Previous smudge stamp center (texels).
    prev: Option<[f32; 2]>,
    /// Smudge with symmetry: each copy drags its own trail (see [`Pickup::isolate_copies`]).
    isolated: bool,
    lanes: Vec<Lane>,
    /// Per-stamp scratch: texels that receive values, and the values read for them.
    reads: Vec<(u32, u32, f32)>,
    read_values: Vec<[f32; 3]>,
    /// The alpha each channel of a read receives (per-channel coverage only).
    read_alphas: Vec<f32>,
}

fn get(img: &TileImage, c: Channel, x: u32, y: u32) -> [f32; 3] {
    let raw = img.get(x, y).map(|v| dec(c.kind(), v));
    if c.components() == 3 { [raw[0], raw[1], raw[2]] } else { [raw[0]; 3] }
}

fn put(img: &mut TileImage, c: Channel, x: u32, y: u32, v: [f32; 3]) {
    img.set(x, y, &v.map(|x| enc(c.kind(), x))[..c.components().min(3)]);
}

impl Pickup {
    /// A pickup reading `source` (whose resolution is the stroke's) for `channels`.
    pub fn new(mode: PickupMode, source: Composite, gbuf: Arc<UvGBuffer>, channels: impl IntoIterator<Item = Channel>) -> Pickup {
        let values = channels.into_iter().map(|c| (c, TileImage::new(source.resolution, source.height, c.components()))).collect();
        Pickup {
            mode,
            source,
            paint_to_resample: None,
            coverage: None,
            mask: false,
            snapshot: None,
            loaded: BTreeSet::new(),
            gbuf,
            values,
            alphas: BTreeMap::new(),
            uv_layout: Default::default(),
            tile_history: Vec::new(),
            prev: None,
            isolated: false,
            lanes: Vec::new(),
            reads: Vec::new(),
            read_values: Vec::new(),
            read_alphas: Vec::new(),
        }
    }

    fn enable_channel_alphas(&mut self, size: (u32, u32)) {
        self.alphas = self.values.keys().map(|c| (*c, TileImage::new(size.0, size.1, 1))).collect();
    }

    /// Per channel, the stroke alpha that replaces the stroke canvas's (None: every channel uses
    /// the canvas's).
    pub fn channel_alphas(&self) -> Option<&BTreeMap<Channel, TileImage>> {
        (!self.alphas.is_empty()).then_some(&self.alphas)
    }

    /// Smudge the pixels of the actual paint target before compositor effects and masking.
    /// Same-size images share their tiles with the document. Other sizes are resampled on demand.
    pub fn from_paint(mode: PickupMode, pixels: BTreeMap<Channel, TileImage>, gbuf: Arc<UvGBuffer>, channels: impl IntoIterator<Item = Channel>) -> Self {
        let size = (gbuf.width, gbuf.height);
        let mut source = Composite::with_size(&[], size.0, size.1);
        let mut paint_to_resample = BTreeMap::new();
        for (channel, image) in pixels {
            if (image.width(), image.height()) == size {
                source.channels.insert(channel, image);
            } else {
                source.channels.insert(channel, TileImage::new(size.0, size.1, image.comps()));
                paint_to_resample.insert(channel, image);
            }
        }

        let mut pickup = Self::new(mode, source, gbuf, channels);
        pickup.paint_to_resample = Some(paint_to_resample);
        pickup.enable_channel_alphas(size);
        pickup
    }

    /// A pickup reading one layer alone, from its flattened tiles (premultiplied values plus
    /// coverage per channel, see `texturecraft_compose::flatten_layer`) at `size`: where the
    /// layer is empty the stroke deposits nothing.
    pub fn from_layer(mode: PickupMode, flat: &[FlatTile], size: (u32, u32), gbuf: Arc<UvGBuffer>, channels: impl IntoIterator<Item = Channel>) -> Pickup {
        let channels: Vec<Channel> = channels.into_iter().collect();
        let source = Composite::with_size(&channels, size.0, size.1);
        let mut pickup = Self::new(mode, source, gbuf, channels);
        pickup.enable_channel_alphas(size);
        pickup.coverage = Some(pickup.alphas.clone());
        pickup.add_layer_tiles(flat);
        pickup
    }

    fn add_layer_tiles(&mut self, flat: &[FlatTile]) {
        let Some(coverage) = self.coverage.as_mut() else { return };

        for (channel, (tile_x, tile_y), data) in flat {
            let (tile_x, tile_y) = (*tile_x, *tile_y);
            let Some(image) = self.source.channels.get_mut(channel) else { continue };
            let Some(alpha_tile) = coverage.get_mut(channel).and_then(|alpha| alpha.tile_mut(tile_x, tile_y, &[0])) else { continue };

            let (components, kind) = (channel.components(), channel.kind());
            let mut straight = vec![0u16; TILE_AREA * components];
            for (offset, texel) in data.chunks_exact(components + 1).enumerate() {
                let alpha = texel.get(components).copied().unwrap_or(0);
                if alpha == 0 {
                    continue;
                }

                let inverse_alpha = 1.0 / from_u16(alpha);
                let start = offset * components;
                if let Some(output) = straight.get_mut(start..start + components) {
                    for (slot, &value) in output.iter_mut().zip(texel) {
                        *slot = enc(kind, dec(kind, value) * inverse_alpha);
                    }
                }
                if let Some(slot) = alpha_tile.get_mut(offset) {
                    *slot = (*slot).max(alpha);
                }
            }

            image.set_tile(tile_x, tile_y, Some(Arc::new(straight)));
        }
    }

    /// A pickup reading mask `values` (one component per texel, at the stroke's size): the stroke
    /// carries mask values under [`MASK_CHANNEL`].
    pub fn from_mask(mode: PickupMode, values: TileImage, gbuf: Arc<UvGBuffer>) -> Pickup {
        let mut source = Composite::with_size(&[MASK_CHANNEL], values.width(), values.height());
        source.channels.insert(MASK_CHANNEL, values);
        let mut pickup = Pickup::new(mode, source, gbuf, [MASK_CHANNEL]);
        pickup.mask = true;
        pickup
    }

    /// Evaluate only the source tiles read by this stroke, sharing each tile across its stamps.
    pub fn from_snapshot(mode: PickupMode, snapshot: PickupSnapshot, gbuf: Arc<UvGBuffer>, channels: impl IntoIterator<Item = Channel>) -> Self {
        let mask = matches!(snapshot.target, Some(PaintTarget::Mask(_)));
        let channels = if mask { vec![MASK_CHANNEL] } else { channels.into_iter().collect() };
        let source = Composite::with_size(&channels, gbuf.width, gbuf.height);
        let size = (gbuf.width, gbuf.height);
        let mut pickup = Self::new(mode, source, gbuf, channels);

        // A layer weighs by its coverage per channel; the document's composite covers everything
        if matches!(snapshot.target, Some(PaintTarget::Layer(_))) {
            pickup.enable_channel_alphas(size);
            pickup.coverage = Some(pickup.alphas.clone());
        }
        pickup.mask = mask;
        pickup.snapshot = Some(Arc::new(snapshot));
        pickup
    }

    /// Only a mask pickup can supply coverage to a mask preview or commit.
    pub fn mask_values(&self) -> Option<&TileImage> {
        self.mask.then(|| self.values.get(&MASK_CHANNEL)).flatten()
    }

    /// Sample straight values and coverage from one source channel.
    fn sample(&self, channel: Channel, x: u32, y: u32) -> ([f32; 3], f32) {
        if self.paint_to_resample.is_some() {
            let Some(image) = self.source.channels.get(&channel) else { return ([0.0; 3], 0.0) };

            let stored = image.get(x, y);
            let coverage = from_u16(stored[channel.components()]);
            if coverage == 0.0 {
                return ([0.0; 3], 0.0);
            }

            let straight = |component: usize| (dec(channel.kind(), stored[component]) / coverage).clamp(-1.0, 1.0);
            let values = if channel.components() == 3 { [straight(0), straight(1), straight(2)] } else { [straight(0); 3] };
            return (values, coverage);
        }

        let coverage = self.coverage.as_ref().map_or(1.0, |images| images.get(&channel).map_or(0.0, |image| from_u16(image.get(x, y)[0])));
        (self.source.value(channel, x, y), coverage)
    }

    /// The device pickup accepts only one constant texel offset. Mixed UV tiles need a
    /// separate atlas lookup at each destination texel.
    pub fn set_uv_layout(&mut self, layout: texturecraft_core::BlockScales) {
        self.uv_layout = layout;
    }

    fn shifted_texel(&self, x: u32, y: u32, shift: [i64; 2]) -> [i64; 2] {
        if self.uv_layout.layout().2.is_empty() {
            return [i64::from(x).saturating_add(shift[0]), i64::from(y).saturating_add(shift[1])];
        }

        let (w, h) = (self.gbuf.width as f32, self.gbuf.height as f32);
        let uv = [(x as f32 + 0.5) / w, (y as f32 + 0.5) / h];
        let [u, v] = self.uv_layout.view_uv(uv, uv);
        let scale = match self.mode {
            PickupMode::Clone { .. } => 1.0,
            PickupMode::Smudge { .. } => self.uv_layout.at(x, y),
        };
        let view = [u + shift[0] as f32 / (w * scale), v + shift[1] as f32 / (h * scale)];
        if view.iter().any(|v| !(0.0..1.0).contains(v)) {
            return [-1, -1];
        }

        let [u, v] = self.uv_layout.atlas_uv(view);
        [(u * w).floor() as i64, (v * h).floor() as i64]
    }

    fn load_tiles(&mut self, texels: &[(u32, u32, f32)], shift: [i64; 2]) {
        if self.snapshot.is_none() && self.paint_to_resample.as_ref().is_none_or(BTreeMap::is_empty) {
            return;
        }

        let mut missing = Vec::new();
        let mut previous = None;
        for &(x, y, alpha) in texels {
            let [sx, sy] = self.shifted_texel(x, y, shift);
            let (Ok(x), Ok(y)) = (u32::try_from(sx), u32::try_from(sy)) else { continue };
            let tile = (x / TILE, y / TILE);
            if previous == Some(tile) || alpha <= 0.0 || !covered(&self.gbuf, x, y) {
                continue;
            }

            previous = Some(tile);
            if self.loaded.insert(tile) {
                missing.push(tile);
            }
        }
        self.evaluate(&missing);
    }

    /// Evaluate the source tiles `missing` from the snapshot, or resample them from the paint
    fn evaluate(&mut self, missing: &[(u32, u32)]) {
        if missing.is_empty() {
            return;
        }

        if let Some(paint_to_resample) = &self.paint_to_resample {
            for (&channel, image) in paint_to_resample {
                let Some(output) = self.source.channels.get_mut(&channel) else { continue };

                let empty = [enc(channel.kind(), 0.0); 3];
                for &(tile_x, tile_y) in missing {
                    if let Some(data) = image.resampled_tile(output.width(), output.height(), tile_x, tile_y, &empty[..channel.components()]) {
                        output.set_tile(tile_x, tile_y, Some(Arc::new(data)));
                    }
                }
            }

            return;
        }

        let Some(snapshot) = &self.snapshot else { return };
        let Some(inputs) = snapshot.inputs(&self.gbuf) else { return };

        match snapshot.target {
            Some(PaintTarget::Layer(id)) => {
                if let Some(flat) = texturecraft_compose::flatten_layer(&inputs, id, missing) {
                    self.add_layer_tiles(&flat);
                }
            }
            Some(PaintTarget::Mask(owner)) => {
                if let Some(output) = self.source.channels.get_mut(&MASK_CHANNEL) {
                    texturecraft_compose::eval::mask_values_into(&inputs, owner, missing, output);
                }
            }
            None => texturecraft_compose::composite_tiles(&inputs, &mut self.source, missing),
        }
    }

    /// Smudge with symmetry: every copy of the stamp (told apart by its [`StampSource`]) drags
    /// its own trail. A copy reads the texture as it was when the stroke began plus what it
    /// deposited itself, never what another copy deposited, so copies where they overlap (at the
    /// mirror plane) do not smear each other. Their deposits combine according to the brush's
    /// stamp blending mode.
    pub fn isolate_copies(&mut self) {
        self.isolated = true;
    }

    /// Blend one stamp's texels `(x, y, alpha)` (stamp center `center` in texels, `source` the
    /// symmetry copy it belongs to, None for the stroke itself) into the stroke `alpha` and the
    /// carried values. False when nothing was deposited: the first smudge stamp only picks up.
    pub fn stamp(&mut self, alpha: &mut TileImage, texels: &[(u32, u32, f32)], center: [f32; 2], source: Option<StampSource>, blending: StampBlending) -> bool {
        self.dab(alpha, source, blending, |gather| gather(texels, center))
    }

    /// Gather every part before depositing so a later part cannot sample the current dab.
    pub(crate) fn dab(
        &mut self,
        alpha: &mut TileImage,
        source: Option<StampSource>,
        blending: StampBlending,
        gather_parts: impl FnOnce(&mut GatherDabPart<'_>),
    ) -> bool {
        self.reads.clear();
        self.read_values.clear();
        self.read_alphas.clear();

        let isolated = self.isolated && matches!(self.mode, PickupMode::Smudge { .. });
        let mut lane = None;
        gather_parts(&mut |texels, center| {
            if texels.is_empty() {
                return;
            }

            if isolated && lane.is_none() {
                lane = Some(self.take_lane(source, alpha));
            }
            self.gather_part(alpha, texels, center, source, lane.as_mut());
        });

        let painted = !self.reads.is_empty();
        if painted {
            self.deposit_dab(alpha, blending, lane.as_mut());
        }
        self.lanes.extend(lane);
        painted
    }

    /// Gather a part against the previous dab's deposits, advancing the relevant movement history.
    fn gather_part(&mut self, alpha: &TileImage, texels: &[(u32, u32, f32)], center: [f32; 2], source: Option<StampSource>, mut lane: Option<&mut Lane>) {
        let (shift, strength, smudge) = match self.mode {
            PickupMode::Clone { offset } => (offset, 1.0, false),
            PickupMode::Smudge { strength } => {
                let (block, _, scales) = self.uv_layout.layout();
                let prev = if scales.is_empty() {
                    match &mut lane {
                        Some(l) => l.prev.replace(center),
                        None => self.prev.replace(center),
                    }
                } else {
                    // Each clipped part advances its own tile's movement history
                    let tile = [texels[0].0 / block, texels[0].1 / block];
                    match self.tile_history.iter_mut().find(|h| h.tile == tile && h.source == source) {
                        Some(h) => Some(std::mem::replace(&mut h.center, center)),
                        None => {
                            self.tile_history.push(TileHistory { tile, source, center });
                            None
                        }
                    }
                };
                let Some(prev) = prev else { return };
                let delta = [center[0] - prev[0], center[1] - prev[1]];

                // A jump across a UV seam or lifted cursor has nothing to drag along
                if delta[0].hypot(delta[1]) > extent(texels) {
                    return;
                }

                // Nearest-texel pickup avoids smoothing sub-texel stamp spacing
                ([-(delta[0].round() as i64), -(delta[1].round() as i64)], strength.clamp(0.0, 1.0), true)
            }
        };
        if strength <= 0.0 {
            return;
        }

        self.load_tiles(texels, shift);
        let (w, h) = (i64::from(self.source.resolution), i64::from(self.source.height));
        let per_channel = self.channel_alphas().is_some();

        // Each symmetry copy reads its own deposits
        let (seen_alpha, seen_alphas, seen_values) = match &lane {
            Some(lane) => (lane.alpha.as_ref(), &lane.alphas, &lane.values),
            None => (Some(alpha), &self.alphas, &self.values),
        };
        for &(x, y, footprint_alpha) in texels {
            let [sx, sy] = self.shifted_texel(x, y, shift);
            if !(footprint_alpha > 0.0 && (0..w).contains(&sx) && (0..h).contains(&sy) && covered(&self.gbuf, sx as u32, sy as u32)) {
                continue;
            }

            let (sx, sy) = (sx as u32, sy as u32);
            let shared_alpha = if smudge && !per_channel { seen_alpha.map_or(0.0, |image| from_u16(image.get(sx, sy)[0])) } else { 0.0 };

            // Earlier deposits extend the source coverage into empty texels
            let start = self.read_values.len();
            let mut strongest_alpha = 0.0f32;
            for &channel in self.values.keys() {
                let deposited_alpha =
                    if smudge && per_channel { seen_alphas.get(&channel).map_or(0.0, |image| from_u16(image.get(sx, sy)[0])) } else { shared_alpha };
                let (base, source_coverage) = self.sample(channel, sx, sy);
                let source_weight = source_coverage * (1.0 - deposited_alpha);
                let coverage = deposited_alpha + source_weight;
                let value = match seen_values.get(&channel) {
                    Some(image) if deposited_alpha > 0.0 => {
                        let carried = get(image, channel, sx, sy);
                        std::array::from_fn(|component| (carried[component] * deposited_alpha + base[component] * source_weight) / coverage)
                    }
                    _ => base,
                };
                let channel_alpha = footprint_alpha * strength * coverage;
                strongest_alpha = strongest_alpha.max(channel_alpha);
                self.read_values.push(value);
                if per_channel {
                    self.read_alphas.push(channel_alpha);
                }
            }
            if strongest_alpha <= 0.0 {
                self.read_values.truncate(start);
                self.read_alphas.truncate(start);
                continue;
            }

            self.reads.push((x, y, strongest_alpha));
        }
    }

    /// Apply the gathered deposits after every part of the logical dab has read its sources.
    fn deposit_dab(&mut self, alpha: &mut TileImage, blending: StampBlending, lane: Option<&mut Lane>) {
        let per_channel = self.channel_alphas().is_some();
        let reads = PickupReads { texels: &self.reads, values: &self.read_values, alphas: per_channel.then_some(&self.read_alphas) };
        if let Some(lane) = lane {
            reads.deposit(lane.alpha.as_mut(), &mut lane.alphas, &mut lane.values, blending);
        }
        reads.deposit(Some(alpha), &mut self.alphas, &mut self.values, blending);
    }

    /// A clone stroke's source for a GPU brush (None for smudge). A pickup evaluating its source
    /// lazily (the document's composite, a mask, or the brush material's fill, which covers every
    /// texel it reaches) leaves it to the GPU compositor and reads every covered texel fully; a
    /// cloned layer supplies its flattened values and weighs by its coverage.
    pub fn clone_source(&self) -> Option<CloneSource> {
        let PickupMode::Clone { offset } = self.mode else { return None };
        Some(match &self.snapshot {
            Some(snapshot) => CloneSource { offset, coverage: None, channels: self.channel_names(), composited: Some(snapshot.clone()) },
            None => CloneSource { offset, coverage: self.shared_coverage()?, channels: self.loaded_channels(), composited: None },
        })
    }

    /// The one coverage every carried channel shares (None: no coverage, every texel reads
    /// fully); refused (outer None) when the channels' coverages differ, which the GPU brush's
    /// single stroke alpha cannot carry.
    fn shared_coverage(&self) -> Option<Option<TileImage>> {
        let Some(coverages) = &self.coverage else { return Some(None) };
        let mut images = self.values.keys().map(|channel| coverages.get(channel));
        let first = images.next().flatten()?;
        images.all(|image| image.is_some_and(|image| same_texels(image, first))).then(|| Some(first.clone()))
    }

    /// A GPU clone painting one stroke alpha for every channel (its channels share their
    /// coverage, [`Pickup::clone_source`]) drops the per-channel alphas once the device takes the
    /// stroke, so the commit, the preview and a CPU continuation use the stroke alpha. A source
    /// with per-channel coverage ([`SmudgeSource::coverage`]) keeps them: the device paints them.
    pub fn use_stroke_alpha(&mut self) {
        self.alphas.clear();
    }

    /// A GPU stroke's alpha per channel (read back with its carried values), for a pickup whose
    /// device source has per-channel coverage
    pub fn carry_device_alphas(&mut self, alphas: BTreeMap<Channel, TileImage>) {
        for (channel, carried) in alphas {
            let Some(image) = self.alphas.get_mut(&channel) else { continue };
            for (tile_x, tile_y) in carried.allocated() {
                image.set_tile(tile_x, tile_y, carried.tile_handle(tile_x, tile_y).cloned());
            }
        }
    }

    /// A smudge stroke's source for a GPU brush, or a clone's whose channels differ in coverage
    /// (painted stamp by stamp like a smudge); None for any other clone. The document's composite
    /// or a mask's values evaluated lazily are composited by the GPU from their snapshot. A
    /// layer's own paint or a cloned layer supplies its straight values and per-channel coverage.
    pub fn smudge_source(&self) -> Option<SmudgeSource> {
        let (strength, clone_offset) = match self.mode {
            PickupMode::Smudge { strength } => (strength, None),
            PickupMode::Clone { offset } if self.snapshot.is_none() && self.shared_coverage().is_none() => (1.0, Some(offset)),
            PickupMode::Clone { .. } => return None,
        };
        let strength = strength.clamp(0.0, 1.0);

        // One layer's own paint (or its flattening) deposits per channel where the layer has it
        if !self.alphas.is_empty() || self.paint_to_resample.is_some() {
            if self.snapshot.is_some() {
                return None;
            }

            let (channels, coverage) = self.channel_coverage()?;
            return Some(SmudgeSource { strength, isolated: self.isolated, channels, composited: None, coverage: Some(coverage), clone_offset });
        }

        let Some(snapshot) = &self.snapshot else { return self.loaded_smudge_source(strength) };
        if matches!(snapshot.target, Some(PaintTarget::Layer(_))) {
            return None;
        }

        Some(SmudgeSource {
            strength,
            isolated: self.isolated,
            channels: self.channel_names(),
            composited: Some(snapshot.clone()),
            coverage: None,
            clone_offset: None,
        })
    }

    /// Per carried channel the source's straight values (encoded, every covered tile present) and
    /// its coverage, for a pickup reading one layer's paint (`from_paint`, resampled where the
    /// paint has another size) or a layer's flattening (`from_layer`)
    fn channel_coverage(&self) -> Option<ChannelCoverage> {
        let tiles = covered_tiles(&self.gbuf);
        let (width, height) = (self.source.resolution, self.source.height);
        let mut channels = Vec::new();
        let mut coverages = Vec::new();
        for &channel in self.values.keys() {
            let (components, kind) = (channel.components(), channel.kind());
            let mut values = TileImage::new(width, height, components);
            let mut coverage = TileImage::new(width, height, 1);
            let default: Vec<u16> = channel.default_value().iter().take(components).map(|value| enc(kind, *value)).collect();
            let make_default = || default.repeat(TILE_AREA);
            let mut default_tile = None;
            let mut blank = || default_tile.get_or_insert_with(|| Arc::new(make_default())).clone();
            let source = self.source.channels.get(&channel);
            let source_coverage = self.coverage.as_ref().and_then(|images| images.get(&channel));

            for &(tile_x, tile_y) in &tiles {
                let Some(resample) = &self.paint_to_resample else {
                    // Flattened values and coverage are already in the device's representation
                    let tile = source.filter(|image| image.comps() == components).and_then(|image| image.tile_handle(tile_x, tile_y));
                    values.set_tile(tile_x, tile_y, Some(tile.cloned().unwrap_or_else(&mut blank)));
                    if let Some(amounts) =
                        source_coverage.and_then(|image| image.tile_handle(tile_x, tile_y)).filter(|data| data.iter().any(|&amount| amount != 0))
                    {
                        coverage.set_tile(tile_x, tile_y, Some(amounts.clone()));
                    }
                    continue;
                };

                let stored = if let Some(image) = resample.get(&channel) {
                    let empty = [enc(kind, 0.0); 3];
                    image.resampled_tile(width, height, tile_x, tile_y, &empty[..components]).map(Arc::new)
                } else {
                    source.and_then(|image| image.tile_handle(tile_x, tile_y)).cloned()
                };
                let Some(stored) = stored else {
                    values.set_tile(tile_x, tile_y, Some(blank()));
                    continue;
                };

                // Stored paint carries premultiplied values followed by coverage
                let mut straight = make_default();
                let mut amounts = vec![0u16; TILE_AREA];
                for (texel, data) in stored.chunks_exact(components + 1).enumerate().take(TILE_AREA) {
                    let alpha = data[components];
                    amounts[texel] = alpha;
                    if alpha == 0 {
                        continue;
                    }

                    let inverse = 1.0 / from_u16(alpha);
                    for component in 0..components {
                        straight[texel * components + component] = enc(kind, (dec(kind, data[component]) * inverse).clamp(-1.0, 1.0));
                    }
                }

                values.set_tile(tile_x, tile_y, Some(Arc::new(straight)));
                if amounts.iter().any(|&amount| amount != 0) {
                    coverage.set_tile(tile_x, tile_y, Some(Arc::new(amounts)));
                }
            }
            channels.push((channel, values));
            coverages.push(coverage);
        }
        Some((channels, coverages))
    }

    /// The carried channels, each with an image holding no tiles
    fn channel_names(&self) -> Vec<(Channel, TileImage)> {
        self.values.iter().map(|(channel, image)| (*channel, TileImage::new(image.width(), image.height(), channel.components()))).collect()
    }

    /// Whether the pickup evaluates the document's composite lazily from its snapshot
    pub fn composites_lazily(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| snapshot.target.is_none())
    }

    /// A pickup evaluating the document's composite lazily reads `whole` (the composite of every
    /// covered tile) instead: a smudge whose source the GPU compositor does not write.
    pub fn read_whole(&mut self, whole: Composite) {
        if self.composites_lazily() {
            self.source = whole;
            self.snapshot = None;
            self.loaded.clear();
        }
    }

    /// A pickup evaluating a mask's values or a layer lazily evaluates every covered tile now: a
    /// clone or smudge whose source the GPU compositor does not write reads them whole. The
    /// document's composite is read whole from the cache instead ([`Pickup::read_whole`]).
    pub fn evaluate_whole(&mut self) {
        if !self.snapshot.as_ref().is_some_and(|snapshot| snapshot.target.is_some()) {
            return;
        }

        let missing: Vec<(u32, u32)> = covered_tiles(&self.gbuf).into_iter().filter(|tile| !self.loaded.contains(tile)).collect();
        self.evaluate(&missing);
        self.snapshot = None;
        self.loaded.clear();
    }

    /// The smudge source from the values loaded so far
    fn loaded_smudge_source(&self, strength: f32) -> Option<SmudgeSource> {
        Some(SmudgeSource { strength, isolated: self.isolated, channels: self.loaded_channels(), composited: None, coverage: None, clone_offset: None })
    }

    /// The source values loaded so far per carried channel, every tile with covered texels present
    fn loaded_channels(&self) -> Vec<(Channel, TileImage)> {
        let tiles = covered_tiles(&self.gbuf);
        self.values
            .keys()
            .map(|channel| {
                let (components, kind) = (channel.components(), channel.kind());
                let mut image = self
                    .source
                    .channels
                    .get(channel)
                    .filter(|image| image.comps() == components)
                    .cloned()
                    .unwrap_or_else(|| TileImage::new(self.source.resolution, self.source.height, components));
                let default: Vec<u16> = channel.default_value().iter().take(components).map(|value| enc(kind, *value)).collect();
                let default_tile = Arc::new(default.iter().copied().cycle().take(TILE_AREA * components).collect::<Vec<u16>>());
                for &(tile_x, tile_y) in &tiles {
                    if !image.is_allocated(tile_x, tile_y) {
                        image.set_tile(tile_x, tile_y, Some(default_tile.clone()));
                    }
                }
                (*channel, image)
            })
            .collect()
    }

    /// A GPU clone's or smudge's carried values (straight, encoded), read back once when the
    /// device stroke ends or the CPU takes it over: kept in [`Pickup::values`] for the commit.
    /// The live compositor reads them on the device.
    pub fn carry_device_values(&mut self, values: BTreeMap<Channel, TileImage>) {
        for (channel, carried) in values {
            let Some(image) = self.values.get_mut(&channel) else { continue };
            if carried.comps() != channel.components() {
                continue;
            }

            for (tile_x, tile_y) in carried.allocated() {
                image.set_tile(tile_x, tile_y, carried.tile_handle(tile_x, tile_y).cloned());
            }
        }
    }

    /// Continue a GPU smudge on the CPU from its `lanes` ([`SmudgeLane`]); the carried values
    /// themselves were kept by [`Pickup::carry_device_values`].
    pub fn resume_smudge(&mut self, lanes: Vec<SmudgeLane>) {
        if !self.isolated {
            self.prev = lanes.into_iter().next().and_then(|lane| lane.previous);
            return;
        }

        self.lanes = lanes
            .into_iter()
            .map(|lane| {
                let (alpha, values) = lane.carried.unwrap_or_else(|| (TileImage::new(self.source.resolution, self.source.height, 1), BTreeMap::new()));
                let values = self
                    .values
                    .iter()
                    .map(|(channel, image)| {
                        let carried = values.get(channel).cloned().unwrap_or_else(|| TileImage::new(image.width(), image.height(), channel.components()));
                        (*channel, carried)
                    })
                    .collect();

                // Per-channel coverage: each channel's own alpha, no shared one (as `take_lane`)
                let per_channel = !self.alphas.is_empty();
                let alphas = if per_channel {
                    self.alphas
                        .iter()
                        .map(|(channel, image)| {
                            (*channel, lane.alphas.get(channel).cloned().unwrap_or_else(|| TileImage::new(image.width(), image.height(), 1)))
                        })
                        .collect()
                } else {
                    BTreeMap::new()
                };
                Lane { source: lane.source, prev: lane.previous, alpha: (!per_channel).then_some(alpha), alphas, values }
            })
            .collect();
    }

    /// Actual deposits of the last successful stamp, in footprint order.
    pub(crate) fn deposits(&self) -> &[(u32, u32, f32)] {
        &self.reads
    }

    /// The lane of the copy `source`, started when the copy first stamps.
    fn take_lane(&mut self, source: Option<StampSource>, alpha: &TileImage) -> Lane {
        match self.lanes.iter().position(|l| l.source == source) {
            Some(i) => self.lanes.swap_remove(i),
            None => {
                let values = self.values.iter().map(|(c, img)| (*c, TileImage::new(img.width(), img.height(), c.components()))).collect();
                let new_alpha = || TileImage::new(alpha.width(), alpha.height(), 1);
                let alphas = self.alphas.keys().map(|c| (*c, new_alpha())).collect();
                let shared_alpha = self.alphas.is_empty().then(new_alpha);
                Lane { source, prev: None, alpha: shared_alpha, alphas, values }
            }
        }
    }
}

/// Tiles with texels on the UV islands, the only ones a clone or smudge reads
fn covered_tiles(gbuf: &UvGBuffer) -> Vec<(u32, u32)> {
    let (tiles_x, tiles_y) = (gbuf.width.div_ceil(TILE), gbuf.height.div_ceil(TILE));
    let mut covered = vec![false; (tiles_x * tiles_y) as usize];
    for (texel, triangle) in gbuf.tri.iter().enumerate() {
        if *triangle != NO_TRI {
            let (x, y) = (texel as u32 % gbuf.width, texel as u32 / gbuf.width);
            covered[((y / TILE) * tiles_x + x / TILE) as usize] = true;
        }
    }
    covered.iter().enumerate().filter(|(_, covered)| **covered).map(|(index, _)| (index as u32 % tiles_x, index as u32 / tiles_x)).collect()
}

/// Whether two images hold the same texels (an absent tile reads zero)
fn same_texels(a: &TileImage, b: &TileImage) -> bool {
    fn tile(image: &TileImage, x: u32, y: u32) -> Option<&[u16]> {
        image.tile(x, y).filter(|data| data.iter().any(|&value| value != 0))
    }
    (a.width(), a.height(), a.comps()) == (b.width(), b.height(), b.comps())
        && a.allocated().chain(b.allocated()).all(|(x, y)| match (a.tile_handle(x, y), b.tile_handle(x, y)) {
            (Some(left), Some(right)) if Arc::ptr_eq(left, right) => true,
            _ => tile(a, x, y) == tile(b, x, y),
        })
}

fn covered(gbuf: &UvGBuffer, x: u32, y: u32) -> bool {
    if x >= gbuf.width || y >= gbuf.height {
        return false;
    }

    let i = u64::from(y) * u64::from(gbuf.width) + u64::from(x);
    usize::try_from(i).ok().and_then(|i| gbuf.tri.get(i)).is_some_and(|t| *t != NO_TRI)
}

/// Largest side of a stamp's texel bounding box.
fn extent(texels: &[(u32, u32, f32)]) -> f32 {
    let (mut lo, mut hi) = ([u32::MAX; 2], [0u32; 2]);
    for &(x, y, _) in texels {
        lo = [lo[0].min(x), lo[1].min(y)];
        hi = [hi[0].max(x), hi[1].max(y)];
    }
    hi[0].saturating_sub(lo[0]).max(hi[1].saturating_sub(lo[1])) as f32 + 1.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_geom::primitives;
    use texturecraft_texel::{TILE, to_u16, to_u16_signed};

    /// A 64² plane (fully covered) whose roughness is `f(x)`.
    fn setup(f: impl Fn(u32) -> f32) -> (Composite, Arc<UvGBuffer>) {
        let m = primitives::plane(2.0, 4);
        let g = Arc::new(UvGBuffer::new(&m, 0, TILE, TILE).unwrap());
        let mut c = Composite::new(&[Channel::Roughness], TILE);
        if let Some(img) = c.channels.get_mut(&Channel::Roughness) {
            for y in 0..TILE {
                for x in 0..TILE {
                    img.set(x, y, &[to_u16(f(x))]);
                }
            }
        }
        (c, g)
    }

    fn disc(cx: u32, cy: u32, r: u32) -> Vec<(u32, u32, f32)> {
        let mut v = Vec::new();
        for y in cy - r..=cy + r {
            for x in cx - r..=cx + r {
                if (x.abs_diff(cx).pow(2) + y.abs_diff(cy).pow(2)) <= r * r {
                    v.push((x, y, 1.0));
                }
            }
        }
        v
    }

    #[test]
    fn lazy_pickups_only_evaluate_the_shifted_tiles_the_stroke_reads() {
        use texturecraft_core::{Fill, Layer, LayerKind, Mask, MaskBackground, Project, Source, TextureSet};

        let size = 4 * TILE;
        let mesh = Arc::new(primitives::plane(2.0, 4));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let mut project = Project::new("test", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Set", 0, size));
        let id = project.alloc_id();
        let fill = Fill {
            sources: [(Channel::Roughness, Source::Uniform([0.25; 3]))].into(),
            projection: Default::default(),
            sampling: Default::default(),
            link: None,
            material: None,
        };
        let mut layer = Layer::new(id, "fill", LayerKind::Fill(fill), &[Channel::Roughness]);
        layer.mask = Some(Mask::new(MaskBackground::White));
        project.insert_layer(0, layer, None, false).unwrap();

        for (target, expected) in [(Some(PaintTarget::Layer(id)), 0.25), (Some(PaintTarget::Mask(id)), 1.0), (None, 0.25)] {
            let snapshot = PickupSnapshot {
                project: project.clone(),
                ts: 0,
                target,
                mesh: mesh.clone(),
                bounds: mesh.bounds(),
                pixels: Default::default(),
                baked: Default::default(),
                images: Default::default(),
            };
            let mut pickup = Pickup::from_snapshot(PickupMode::Clone { offset: [i64::from(TILE), 0] }, snapshot, gbuf.clone(), [Channel::Roughness]);
            let mut alpha = TileImage::new(size, size, 1);

            assert!(pickup.loaded.is_empty());

            for x in [8, 12, TILE + 8] {
                assert!(pickup.stamp(&mut alpha, &[(x, 8, 1.0)], [x as f32, 8.0], None, StampBlending::Normal));
                let image = &pickup.values[&Channel::Roughness];
                assert!((from_u16(image.get(x, 8)[0]) - expected).abs() < 1e-4);
                assert_eq!(pickup.mask_values().is_some(), matches!(target, Some(PaintTarget::Mask(_))));
            }

            assert_eq!(pickup.loaded, [(1, 0), (2, 0)].into());
            assert_eq!(pickup.source.channels[&Channel::Roughness].allocated_count(), 2);
        }
    }

    #[test]
    fn clone_copies_values_from_the_offset() {
        let (c, g) = setup(|x| if x < 32 { 0.9 } else { 0.1 });
        let mut p = Pickup::new(PickupMode::Clone { offset: [-30, 0] }, c, g, [Channel::Roughness]);
        let mut alpha = TileImage::new(TILE, TILE, 1);
        assert!(p.stamp(&mut alpha, &disc(45, 32, 4), [45.0, 32.0], None, StampBlending::Normal));
        let v = get(&p.values[&Channel::Roughness], Channel::Roughness, 45, 32);
        assert!((v[0] - 0.9).abs() < 1e-3, "{v:?}");
        assert!(from_u16(alpha.get(45, 32)[0]) > 0.99);

        // Sources outside the image are skipped
        assert!(!p.stamp(&mut alpha, &disc(5, 5, 2), [5.0, 5.0], None, StampBlending::Normal));
    }

    #[test]
    fn clone_skips_offsets_outside_the_coordinate_range() {
        for offset in [[i64::MAX, 0], [0, i64::MAX], [i64::MIN, 0], [0, i64::MIN]] {
            let (composite, gbuf) = setup(|_| 0.5);
            let mut pickup = Pickup::new(PickupMode::Clone { offset }, composite, gbuf, [Channel::Roughness]);
            let mut alpha = TileImage::new(TILE, TILE, 1);

            let painted = pickup.stamp(&mut alpha, &[(1, 1, 1.0)], [1.0, 1.0], None, StampBlending::Normal);

            assert!(!painted);
            assert_eq!(alpha.allocated_count(), 0);
            assert_eq!(pickup.values[&Channel::Roughness].allocated_count(), 0);
        }
    }

    #[test]
    fn layer_clones_copy_only_where_the_layer_has_paint() {
        let (_, g) = setup(|_| 0.0);

        // The layer has roughness 0.8 at half coverage on its left half
        let mut data = vec![0u16; TILE_AREA * 2];
        for y in 0..TILE {
            for x in 0..TILE / 2 {
                let o = (y * TILE + x) as usize * 2;
                data[o] = to_u16(0.4);
                data[o + 1] = to_u16(0.5);
            }
        }
        let flat = vec![(Channel::Roughness, (0, 0), data)];
        let mut p = Pickup::from_layer(PickupMode::Clone { offset: [-30, 0] }, &flat, (TILE, TILE), g.clone(), [Channel::Roughness]);
        let mut alpha = TileImage::new(TILE, TILE, 1);
        assert!(p.stamp(&mut alpha, &disc(45, 32, 3), [45.0, 32.0], None, StampBlending::Normal));
        let v = get(&p.values[&Channel::Roughness], Channel::Roughness, 45, 32)[0];
        assert!((v - 0.8).abs() < 1e-3, "straight value: {v}");
        assert!((from_u16(alpha.get(45, 32)[0]) - 0.5).abs() < 1e-3, "the layer's coverage scales the stroke");

        // Reading the layer's empty right half deposits nothing
        let mut q = Pickup::from_layer(PickupMode::Clone { offset: [30, 0] }, &flat, (TILE, TILE), g, [Channel::Roughness]);
        assert!(!q.stamp(&mut TileImage::new(TILE, TILE, 1), &disc(20, 32, 3), [20.0, 32.0], None, StampBlending::Normal), "the source is the empty half");
    }

    /// A layer clone reaches the GPU brush (one stroke alpha) only when its channels share one
    /// coverage; once the device takes it, the commit uses the stroke alpha
    #[test]
    fn a_layer_clone_whose_channels_differ_in_coverage_goes_to_the_gpu_stamp_by_stamp() {
        let (_, gbuffer) = setup(|_| 0.0);
        let half = to_u16(0.5);
        let channels = [Channel::Roughness, Channel::Height];
        let texels = [to_u16(0.25), half].repeat(TILE_AREA);
        let clone = |tiles: &[(Channel, (u32, u32), Vec<u16>)]| {
            Pickup::from_layer(PickupMode::Clone { offset: [0; 2] }, tiles, (TILE, TILE), gbuffer.clone(), channels)
        };

        // Different Height and Roughness coverage requires per-channel alpha
        let unequal = clone(&[(Channel::Roughness, (0, 0), texels.clone())]);
        assert!(unequal.clone_source().is_none());
        let source = unequal.smudge_source().expect("a clone with per-channel coverage");
        assert_eq!(source.clone_offset, Some([0; 2]));
        let coverage = source.coverage.expect("per channel");
        let at = |channel| source.channels.iter().position(|(carried, _)| *carried == channel).unwrap();
        let (roughness, height) = (at(Channel::Roughness), at(Channel::Height));
        assert_eq!((coverage[roughness].get(8, 8)[0], coverage[height].get(8, 8)[0]), (half, 0));
        assert_eq!(source.channels[roughness].1.get(8, 8)[0], to_u16(0.5), "straight values: 0.25 over coverage 0.5");

        let mut shared = clone(&[(Channel::Roughness, (0, 0), texels.clone()), (Channel::Height, (0, 0), texels)]);
        let source = shared.clone_source().expect("both channels share one coverage");
        assert_eq!(source.coverage.map(|coverage| coverage.get(8, 8)[0]), Some(half));
        assert!(shared.channel_alphas().is_some());
        shared.use_stroke_alpha();
        assert!(shared.channel_alphas().is_none());
    }

    #[test]
    fn layer_pickup_accumulates_channels_using_the_brush_blending_mode() {
        let (_, gbuffer) = setup(|_| 0.0);
        let half = to_u16(0.5);
        let tiles = [(Channel::Roughness, (0, 0), [to_u16(0.25), half].repeat(TILE_AREA))];
        let channels = [Channel::Roughness, Channel::Height];

        let resulting_alpha = |blending| {
            let mut pickup = Pickup::from_layer(PickupMode::Clone { offset: [0; 2] }, &tiles, (TILE, TILE), gbuffer.clone(), channels);
            let mut alpha = TileImage::new(TILE, TILE, 1);
            for _ in 0..2 {
                assert!(pickup.stamp(&mut alpha, &[(8, 8, 0.6)], [8.0, 8.0], None, blending));
            }

            let alphas = pickup.channel_alphas().unwrap();
            let roughness = alphas[&Channel::Roughness].get(8, 8)[0];
            assert_eq!(alphas[&Channel::Height].get(8, 8)[0], 0);
            assert_eq!(alpha.get(8, 8)[0], roughness);
            roughness
        };

        assert!(resulting_alpha(StampBlending::Lighten) < resulting_alpha(StampBlending::Normal));
        assert!(resulting_alpha(StampBlending::Normal) < resulting_alpha(StampBlending::Add));
    }

    #[test]
    fn smudging_resamples_different_sized_paint_at_the_source() {
        let (_, gbuffer) = setup(|_| 0.0);
        let mut source = TileImage::new(TILE / 2, TILE / 2, 2);
        source.set(TILE / 2 - 3, 4, &[to_u16_signed(-0.4), to_u16(0.5)]);
        let mut pickup = Pickup::from_paint(PickupMode::Smudge { strength: 1.0 }, [(Channel::Height, source)].into(), gbuffer, [Channel::Height]);
        let mut alpha = TileImage::new(TILE, TILE, 1);

        assert!(!pickup.stamp(&mut alpha, &[(57, 8, 1.0)], [57.0, 8.0], None, StampBlending::Normal));
        assert!(pickup.stamp(&mut alpha, &[(58, 8, 1.0)], [58.0, 8.0], None, StampBlending::Normal));

        let height = get(&pickup.values[&Channel::Height], Channel::Height, 58, 8)[0];

        assert!(height < -0.7, "the resampled source retains negative height: {height}");
        assert!(alpha.get(58, 8)[0] > 0);
    }

    #[test]
    fn mixed_tile_pickup_uses_view_distances_and_independent_smudge_centers() {
        let mut set = texturecraft_core::TextureSet::new("Tiles", 0, TILE / 2);
        set.uv_tiles = vec![1001, 1002, 1011, 1012];
        set.tile_resolutions.insert(1012, TILE / 4);
        let (composite, gbuffer) = setup(|x| x as f32 / TILE as f32);
        let mut pickup = Pickup::new(PickupMode::Clone { offset: [-32, 0] }, composite, gbuffer, [Channel::Roughness]);
        pickup.set_uv_layout(set.block_scales());

        assert_eq!(pickup.shifted_texel(40, 8, [-32, 0]), [17, 17]);
        assert_eq!(pickup.shifted_texel(41, 8, [-32, 0]), [19, 17]);

        pickup.mode = PickupMode::Smudge { strength: 1.0 };
        let mut alpha = TileImage::new(TILE, TILE, 1);
        let mut dab = |x, y, center| pickup.stamp(&mut alpha, &disc(x, y, 2), center, None, StampBlending::Normal);

        assert!(!dab(29, 16, [31.0, 16.0]));
        assert!(!dab(34, 8, [31.5, 8.0]));
        assert!(dab(29, 16, [33.0, 16.0]));
        assert!(dab(34, 8, [32.5, 8.0]));
    }

    #[test]
    fn mixed_tile_smudge_reads_each_part_before_depositing() {
        use crate::{BrushAlpha, Shape, StrokeCanvas, UvStamp, rasterize_uv_smudge};
        use texturecraft_geom::glam::Vec2;

        let block = TILE / 2;
        let mut set = texturecraft_core::TextureSet::new("Tiles", 0, block);
        set.uv_tiles = vec![1001, 1002, 1011, 1012];
        set.tile_resolutions.insert(1012, block / 2);
        let (composite, gbuffer) = setup(|x| if x < block - 2 { 1.0 } else { 0.0 });
        let mut pickup = Pickup::new(PickupMode::Smudge { strength: 1.0 }, composite, gbuffer.clone(), [Channel::Roughness]);
        pickup.set_uv_layout(set.block_scales());
        let mut canvas = StrokeCanvas::new(TILE, TILE);
        canvas.pickup = Some(pickup);

        let part = |x, y, radius, clip| UvStamp {
            clip: Some(clip),
            center: Vec2::new(x, y) / TILE as f32,
            radius: radius / TILE as f32,
            angle: 0.0,
            flow: 1.0,
            hardness: 1.0,
            seed: 0,
            source: None,
        };
        let left = |x| part(x, 16.0, 8.0, [0, 0, block, block]);
        let right = |x| part(x, 8.0, 4.0, [block, 0, block + block / 2, block / 2]);
        let shape = Shape::new(BrushAlpha::Round, None, None, Default::default());

        rasterize_uv_smudge(&mut canvas, &gbuffer, shape, None, [left(30.0), right(31.0)]);
        rasterize_uv_smudge(&mut canvas, &gbuffer, shape, None, [left(32.0), right(32.0)]);

        let carried = &canvas.pickup.unwrap().values[&Channel::Roughness];
        assert!(carried.get(31, 17)[0] > 0, "left part picks up the white source");
        assert!(canvas.alpha.get(32, 8)[0] > 0, "right part deposits at the seam");
        assert_eq!(carried.get(32, 8)[0], 0, "right part reads the earlier black source");
    }

    #[test]
    fn smudge_drags_values_along_the_stroke() {
        let (c, g) = setup(|x| if x < 20 { 1.0 } else { 0.0 });
        let mut p = Pickup::new(PickupMode::Smudge { strength: 1.0 }, c, g, [Channel::Roughness]);
        let mut alpha = TileImage::new(TILE, TILE, 1);
        assert!(!p.stamp(&mut alpha, &disc(18, 32, 5), [18.0, 32.0], None, StampBlending::Normal), "the first stamp only picks up");
        for cx in 20..30 {
            p.stamp(&mut alpha, &disc(cx, 32, 5), [cx as f32, 32.0], None, StampBlending::Normal);
        }
        let v = get(&p.values[&Channel::Roughness], Channel::Roughness, 30, 32)[0];
        assert!(v > 0.5 && from_u16(alpha.get(30, 32)[0]) > 0.99, "white dragged to the right: {v}");

        // A jump larger than the stamp deposits nothing
        assert!(!p.stamp(&mut alpha, &disc(50, 10, 3), [50.0, 10.0], None, StampBlending::Normal));
    }

    /// Two copies smudging through the same texels: copy B drags exactly what it would alone.
    #[test]
    fn mirrored_smudge_copies_do_not_feed_each_other() {
        use texturecraft_geom::glam::{Mat3, Vec3};
        let source = |x: f32| Some(StampSource { origin: Vec3::ZERO, to_source: Mat3::from_diagonal(Vec3::new(x, 1.0, 1.0)) });
        let (a, b) = (source(1.0), source(-1.0));
        let smudge = || {
            let (c, g) = setup(|x| if x < 20 { 1.0 } else { 0.0 });
            Pickup::new(PickupMode::Smudge { strength: 1.0 }, c, g, [Channel::Roughness])
        };

        // A drags white right along row 32 while B drags left through the same texels
        let (mut alone, mut isolated) = (smudge(), smudge());
        isolated.isolate_copies();
        let (mut alpha_alone, mut alpha_isolated) = (TileImage::new(TILE, TILE, 1), TileImage::new(TILE, TILE, 1));
        for i in 0..24 {
            let (xa, xb) = (18.0 + i as f32, 46.0 - i as f32);
            for (pickup, alpha, copies) in [(&mut isolated, &mut alpha_isolated, true), (&mut alone, &mut alpha_alone, false)] {
                if copies {
                    pickup.stamp(alpha, &disc(xa as u32, 32, 5), [xa, 32.0], a, StampBlending::Normal);
                }
                pickup.stamp(alpha, &disc(xb as u32, 32, 5), [xb, 32.0], b, StampBlending::Normal);
            }
        }
        let lane_b = isolated.lanes.iter().find(|l| l.source == b).expect("copy B has its lane");
        let (mut stroke_differs, mut lane_differs) = (false, false);
        for x in 14..52 {
            let alone_value = get(&alone.values[&Channel::Roughness], Channel::Roughness, x, 32)[0];
            lane_differs |= (get(&lane_b.values[&Channel::Roughness], Channel::Roughness, x, 32)[0] - alone_value).abs() > 1e-4;
            stroke_differs |= (get(&isolated.values[&Channel::Roughness], Channel::Roughness, x, 32)[0] - alone_value).abs() > 1e-4;
        }
        assert!(!lane_differs, "copy B drags what it would drag alone");
        assert!(stroke_differs, "the stroke shows both copies where they overlap");
    }
}
