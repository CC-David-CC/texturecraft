struct OrmExportParameters {
    width: u32,
    height: u32,
    background: u32,
    flags: u32,
}

@group(0) @binding(0) var<uniform> params: OrmExportParameters;
@group(0) @binding(1) var<storage, read> channels: array<u32>;
@group(0) @binding(2) var<storage, read> baked: array<f32>;
@group(0) @binding(3) var<storage, read> sources: array<u32>;
@group(0) @binding(4) var<storage, read_write> rgb: array<u32>;

// Native tile extent follows texturecraft_texel::TILE independently of the dispatch size
const TILE_SIDE: u32 = 64u;
const WORKGROUP_THREADS: u32 = 64u;
const HAS_BAKED_AO: u32 = 1u;
const HAS_COVERAGE_MASK: u32 = 2u;

fn byte(value: f32) -> u32 {
    return u32(clamp(value, 0.0, 1.0) * 255.0 + 0.5);
}

// A zero offset in the three-word tile table means an unallocated channel tile
fn scalar(source: u32, channel: u32, default_value: f32) -> f32 {
    let x = source % params.width;
    let y = source / params.width;
    let tiles_x = (params.width + (TILE_SIDE - 1u)) / TILE_SIDE;
    let base = channels[3u * ((y / TILE_SIDE) * tiles_x + x / TILE_SIDE) + channel];
    if base == 0u { return default_value; }

    let texel = (y % TILE_SIDE) * TILE_SIDE + x % TILE_SIDE;
    let word = channels[base + texel / 2u];
    return f32((word >> ((texel % 2u) * 16u)) & 65535u) * (1.0 / 65535.0);
}

fn pixel(index: u32) -> u32 {
    var source = index;
    if (params.flags & HAS_COVERAGE_MASK) != 0u {
        if (sources[index / 32u] & (1u << (index % 32u))) == 0u { return params.background; }
    } else {
        source = sources[index];
    }
    if source == 0xffffffffu { return params.background; }

    var occlusion = scalar(source, 0u, 1.0);
    if (params.flags & HAS_BAKED_AO) != 0u { occlusion *= baked[source]; }

    return byte(occlusion) | (byte(scalar(source, 1u, 0.5)) << 8u) | (byte(scalar(source, 2u, 0.0)) << 16u);
}

// Four RGB8 texels occupy three storage words without row padding
@compute @workgroup_size(WORKGROUP_THREADS)
fn pack(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) groups: vec3<u32>) {
    let block = id.x + id.y * groups.x * WORKGROUP_THREADS;
    if block >= (params.width * params.height) / 4u { return; }

    let start = block * 4u;
    let a = pixel(start);
    let b = pixel(start + 1u);
    let c = pixel(start + 2u);
    let d = pixel(start + 3u);

    rgb[3u * block] = a | (b << 24u);
    rgb[3u * block + 1u] = (b >> 8u) | (c << 16u);
    rgb[3u * block + 2u] = (c >> 16u) | (d << 8u);
}
