//! Tiling: a set whose row-addressed inputs (UV surface, UV coverage, baked maps) exceed what
//! the device holds as one texture or binding composites in bands. Each paint-window chunk then
//! uploads only the input rows its texels and their filter halo read, and the shader subtracts
//! the band's first row (`Params.inputs`, [`packages::INPUTS`]). Sizes follow the device limits.

use super::{
    BAKE_ROW_MAPS, BakedInputs, CompositeProgram, IndexedParallelIterator, IntoParallelIterator, ParallelIterator, ROWS, UvGBuffer, coverage_word,
    encode_baked_normal, gpu_compositor::upload_composite_buffer, input_texture, packages, write_input,
};

/// Which of a program's row-addressed inputs the device cannot hold whole, so each chunk of
/// the update uploads only its rows
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BandedInputs {
    pub(super) surface: bool,
    pub(super) coverage: bool,
    pub(super) bake: bool,
}

mod band_inputs;
pub(super) use band_inputs::BandInputs;

/// The bytes one storage buffer may bind on `limits`
fn binding_bytes(limits: &wgpu::Limits) -> u64 {
    limits.max_storage_buffer_binding_size.min(limits.max_buffer_size)
}

/// Coverage words per row of `map`
fn coverage_pitch(map: &UvGBuffer) -> u64 {
    u64::from(map.width.div_ceil(32))
}

impl BandedInputs {
    /// Which inputs of `program` exceed the device whole. An error names an input that does
    /// not fit and cannot be banded: wider than the device, or read by a whole-set pass.
    pub(super) fn plan(limits: &wgpu::Limits, program: &CompositeProgram, whole_set_pass: bool) -> Result<Self, String> {
        // Validate the full triangle grid before slicing it into row bands
        if let Some((map, _)) = &program.coverage {
            super::validate_triangle_grid(map)?;
        }

        let dimension = limits.max_texture_dimension_2d;
        let mut banded = Self::default();
        if let Some((_, gbuf)) = &program.surface
            && gbuf.width.max(gbuf.height) > dimension
        {
            if gbuf.width > dimension {
                return Err("UV surface data exceeds the GPU limits".into());
            }

            banded.surface = true;
        }
        if let Some((map, _)) = &program.coverage
            && coverage_pitch(map) * u64::from(map.height) * 4 > binding_bytes(limits)
        {
            banded.coverage = true;
        }
        if let Some(baked) = &program.baked {
            let rows = u64::from(baked.height) * u64::from(baked.blocks());
            if !baked.separate() && u64::from(baked.width.max(1)).max(rows) > u64::from(dimension) {
                if baked.width > dimension {
                    return Err("Baked maps exceed the GPU texture dimensions".into());
                }

                banded.bake = true;
            }
        }
        if banded == Self::default() {
            return Ok(banded);
        }

        // Both inputs use the same first row from Params.inputs.x
        if banded.surface || banded.coverage {
            banded.surface = banded.surface || (program.surface.is_some() && (program.needs_surface || !program.geometry.parts.is_empty()));
            banded.coverage = program.coverage.is_some();
        }

        // Wrapping and whole-set stages need every input row
        let reason = if program.curvature_sizes.contains(&true) {
            Some("Curvature detail sizes")
        } else if !program.micro.is_empty() {
            Some("Micro Details")
        } else if !program.p3b_fields.requests.is_empty() {
            Some("Whole-map generator fields")
        } else if whole_set_pass {
            Some("A whole-set filter")
        } else if program.filters.wraps() {
            Some("A wrapping filter")
        } else {
            None
        };
        match reason {
            Some(reason) => Err(format!("{reason} read UV or baked inputs larger than the GPU holds at once.")),
            None => Ok(banded),
        }
    }

    pub(super) fn any(self) -> bool {
        self != Self::default()
    }

    /// The bake rows [low, high) that the set rows [low, high) read, with a row of slack for
    /// float rounding; a scaled UDIM tile reads within its whole block's rows
    fn bake_rows(program: &CompositeProgram, baked: &BakedInputs, source_height: u32, [low, high]: [u32; 2]) -> [u32; 2] {
        let (low, high) = match program.udim_layout.as_ref().filter(|layout| layout.scaled) {
            Some(layout) => {
                let block = layout.block.max(1);
                (low / block * block, high.div_ceil(block).saturating_mul(block).min(source_height))
            }
            None => (low, high),
        };
        let map = |row: u32| u64::from(row) * u64::from(baked.height) / u64::from(source_height.max(1));
        let first = map(low).saturating_sub(1) as u32;
        let last = (map(high) + 2).min(u64::from(baked.height)) as u32;
        [first, last.max(first + 1)]
    }

    /// Whether the inputs of the set rows [low, high) fit the device as one band
    pub(super) fn fit(self, limits: &wgpu::Limits, program: &CompositeProgram, source_height: u32, [low, high]: [u32; 2]) -> bool {
        let rows = u64::from(high - low);
        let surface = !self.surface || rows <= u64::from(limits.max_texture_dimension_2d);
        let coverage = !self.coverage || program.coverage.as_ref().is_none_or(|(map, _)| coverage_pitch(map) * rows * 4 <= binding_bytes(limits));
        let bake = !self.bake
            || program.baked.as_ref().is_none_or(|baked| {
                let [first, last] = Self::bake_rows(program, baked, source_height, [low, high]);
                u64::from(last - first) * u64::from(baked.blocks()) <= u64::from(limits.max_texture_dimension_2d)
            });
        surface && coverage && bake
    }

    /// Bytes [`Self::upload`] allocates on the device for the set rows [low, high)
    pub(super) fn bytes(self, program: &CompositeProgram, source_height: u32, [low, high]: [u32; 2]) -> u64 {
        let (low, high) = (low.min(source_height), high.min(source_height).max(low.min(source_height) + 1));
        let rows = u64::from(high - low);
        let surface = match &program.surface {
            Some((_, gbuf)) if self.surface => u64::from(gbuf.width) * rows * if program.needs_surface { 8 } else { 4 },
            _ => 0,
        };
        let coverage = match &program.coverage {
            Some((map, _)) if self.coverage => coverage_pitch(map) * rows * 4,
            _ => 0,
        };
        let baked = match &program.baked {
            Some(baked) if self.bake => {
                let [first, last] = Self::bake_rows(program, baked, source_height, [low, high]);
                u64::from(baked.width) * u64::from(last - first) * u64::from(baked.blocks()) * 16
            }
            _ => 0,
        };
        surface + coverage + baked
    }

    /// Upload the banded inputs of the set rows [low, high) (clamped to the set)
    pub(super) fn upload(
        self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        program: &CompositeProgram,
        source_height: u32,
        [low, high]: [u32; 2],
    ) -> Result<BandInputs, String> {
        let (low, high) = (low.min(source_height), high.min(source_height).max(low.min(source_height) + 1));
        #[cfg(all(test, not(target_arch = "wasm32")))]
        super::BANDED_UPLOADS.set(super::BANDED_UPLOADS.get() + 1);
        let mut words = [0; 4];
        if self.surface || self.coverage {
            words[0] = low;
        }
        let surface = match &program.surface {
            Some((_, gbuf)) if self.surface => Some(surface_band(device, queue, gbuf, program.needs_surface, [low, high])),
            _ => None,
        };
        let coverage = match &program.coverage {
            Some((map, _)) if self.coverage => Some(coverage_band(device, map, [low, high])?),
            _ => None,
        };
        let baked = match &program.baked {
            Some(baked) if self.bake => {
                let [first, last] = Self::bake_rows(program, baked, source_height, [low, high]);
                words[1..4].copy_from_slice(&[first, last - first, baked.height]);
                Some(bake_band(device, queue, baked, [first, last]))
            }
            _ => None,
        };
        Ok(BandInputs { surface, coverage, baked, words })
    }
}

/// The UV surface rows [low, high) of `gbuf`: triangles, with barycentrics when `full`
fn surface_band(device: &wgpu::Device, queue: &wgpu::Queue, gbuf: &UvGBuffer, full: bool, [low, high]: [u32; 2]) -> wgpu::TextureView {
    let width = gbuf.width;
    let format = if full { wgpu::TextureFormat::Rg32Uint } else { wgpu::TextureFormat::R32Uint };
    let texture = input_texture(device, "tc_composite_uv_surface_band", (width, high - low), 1, format);
    let start = low as usize * width as usize;
    let end = high as usize * width as usize;
    let stride = (width * ROWS) as usize;
    let mut pixels = Vec::new();
    for (band, rows) in (start..end).step_by(stride).enumerate() {
        let range = rows..(rows + stride).min(end);
        let count = (range.len() / width as usize) as u32;
        if full {
            range
                .into_par_iter()
                .map(|i| {
                    let pack = |x: f32| u32::from(texturecraft_texel::to_u16(x));
                    let [u, v] = gbuf.bary[i];
                    [gbuf.tri[i], pack(u) | (pack(v) << 16)]
                })
                .collect_into_vec(&mut pixels);
            write_input(queue, &texture, (width, count), (band as u32 * ROWS, 0), &pixels);
        } else {
            write_input(queue, &texture, (width, count), (band as u32 * ROWS, 0), &gbuf.tri[range]);
        }
    }
    texture.create_view(&Default::default())
}

/// The UV coverage words of the set rows [low, high) of `map`
fn coverage_band(device: &wgpu::Device, map: &UvGBuffer, [low, high]: [u32; 2]) -> Result<wgpu::Buffer, String> {
    let width = map.width as usize;
    let pitch = width.div_ceil(32);
    let words: Vec<u32> = (low as usize * pitch..high as usize * pitch)
        .into_par_iter()
        .map(|i| {
            let row = i / pitch * width;
            let start = row + i % pitch * 32;
            coverage_word(&map.tri[start..(start + 32).min(row + width)])
        })
        .collect();
    upload_composite_buffer(device, "tc_composite_coverage_band", bytemuck::cast_slice(&words), wgpu::BufferUsages::STORAGE)
}

/// The bake rows [first, last) of each block, block after block
fn bake_band(device: &wgpu::Device, queue: &wgpu::Queue, baked: &BakedInputs, [first, last]: [u32; 2]) -> wgpu::TextureView {
    let rows = last - first;
    let texture = input_texture(device, "tc_composite_bakes_band", (baked.width, rows * baked.blocks()), 1, wgpu::TextureFormat::Rgba32Uint);
    let mut texels = Vec::new();
    for block in 0..baked.blocks() {
        for top in (first..last).step_by(ROWS as usize) {
            let end = (top + ROWS).min(last);
            pack_bake_rows(baked, block, [top, end], &mut texels);
            write_input(queue, &texture, (baked.width, end - top), (block * rows + top - first, 0), &texels);
        }
    }
    texture.create_view(&Default::default())
}

/// The bake texels of block `block`'s rows [top, end): AO, Curvature, Thickness and the packed
/// normal; in the second block the height and the stored world normal
pub(super) fn pack_bake_rows(baked: &BakedInputs, block: u32, [top, end]: [u32; 2], texels: &mut Vec<[u32; 4]>) {
    let width = baked.width as usize;
    let indices = top as usize * width..end as usize * width;
    if block == 0 {
        let value = |map: usize, i: usize, fallback: f32| baked.maps[map].as_ref().and_then(|data| data.get(i).copied()).unwrap_or(fallback);
        indices
            .into_par_iter()
            .map(|i| {
                let normal =
                    if baked.maps[1].is_some() { encode_baked_normal([value(1, i * 3, 0.5), value(1, i * 3 + 1, 0.5), value(1, i * 3 + 2, 1.0)]) } else { 0 };
                [value(0, i, 1.0).to_bits(), value(2, i, 0.5).to_bits(), value(3, i, 1.0).to_bits(), normal]
            })
            .collect_into_vec(texels);
        return;
    }

    // Height in x, the stored world normal in yzw; zeros where a map is not baked
    let row = |map: usize, i: usize, component: usize| {
        let components = BAKE_ROW_MAPS[map].components();
        baked.rows[map].as_ref().and_then(|data| data.get(i * components + component).copied()).unwrap_or(0.0).to_bits()
    };
    indices.into_par_iter().map(|i| [row(0, i, 0), row(1, i, 0), row(1, i, 1), row(1, i, 2)]).collect_into_vec(texels);
}

#[cfg(test)]
mod tests {
    use super::BandedInputs;
    use crate::gpu_composite::*;
    use texturecraft_core::TextureSet;

    /// A coverage grid whose triangles do not match its size is refused before banding, as the
    /// whole coverage upload refuses it, instead of slicing past its end in the last band
    #[test]
    fn a_mismatched_coverage_grid_is_refused_before_banding() {
        let mut project = Project::new("Banded coverage", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, 64));
        let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
        let mesh = texturecraft_geom::primitives::plane(1.0, 1);
        let mut grid = UvGBuffer::new(&mesh, 0, 64, 64).unwrap();
        grid.tri.pop();
        program.coverage = Some((Arc::new(grid), 0));
        let limits = wgpu::Limits { max_storage_buffer_binding_size: 64, ..Default::default() };
        let planned = BandedInputs::plan(&limits, &program, false);
        assert!(planned.is_err_and(|error| error.contains("does not match")), "a short triangle grid must be refused");
    }
}
