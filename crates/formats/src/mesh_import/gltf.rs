//! glTF 2.0 / GLB: the default scene's node tree, flattened to world space.

use std::collections::{HashMap, HashSet};

use texturecraft_geom::glam::{Mat3, Mat4, Vec2, Vec3, Vec4};

use super::{MeshUse, RawMesh, check_vertices};
use crate::{FormatError, Result, malformed};

const KIND: &str = "glTF";
/// Deepest node hierarchy followed (also stops cyclic node graphs).
const MAX_DEPTH: usize = 64;
/// Node instances visited (bounds exponential instancing in shared node graphs).
const MAX_NODE_VISITS: usize = 1_000_000;

/// A glTF or GLB from its bytes alone: buffers and images in other files must already be folded
/// in as data URIs ([`super::self_contained_mesh`]).
pub(super) fn read(bytes: &[u8], usage: MeshUse) -> Result<RawMesh> {
    crate::guard(KIND, || read_inner(bytes, usage, super::external::file_work_budget))
}

fn limits() -> craft_mesh::Limits {
    craft_mesh::Limits { max_depth: MAX_DEPTH, max_nodes: MAX_NODE_VISITS, ..super::mesh_reader_limits() }
}

fn convert_error(e: craft_mesh::Error) -> FormatError {
    match e {
        craft_mesh::Error::Missing(_) => FormatError::Unsupported(
            "this glTF's buffers are in files that were not found next to it; keep its .bin files beside the .gltf, or use a .glb".into(),
        ),
        craft_mesh::Error::TooLarge(s) => FormatError::TooLarge(s),
        craft_mesh::Error::Unsupported(s) => FormatError::Unsupported(s),
        craft_mesh::Error::Malformed(s) => malformed(KIND, s),
    }
}

pub(super) fn read_inner(bytes: &[u8], usage: MeshUse, budget: impl FnOnce() -> u64) -> Result<RawMesh> {
    let mut scene = craft_mesh::gltf::read(bytes, &limits(), &mut craft_mesh::no_external).map_err(convert_error)?;
    if matches!(usage, MeshUse::Bake) {
        // Bake attachments keep the original file bytes. Drop unused layouts before
        // flattening instances, so joining high polys never has to pad them either.
        for mesh in &mut scene.meshes {
            mesh.uv_sets.truncate(1);
        }
    }
    let extra_uv_budget = if scene.meshes.iter().any(|mesh| mesh.uv_sets.len() > 1) { budget() } else { 0 };
    let mut raw = RawMesh { extra_uv_budget, normals: Some(Vec::new()), warnings: scene.warnings.clone(), ..RawMesh::default() };
    if let MeshUse::Reopen(cap) = usage {
        raw.extra_uv_budget = extra_uv_budget.min(cap);
        raw.opening_project = true;
    }
    let mut attrs = Attrs::default();
    let mut stack: Vec<(usize, Mat4, usize)> = scene.roots.iter().rev().map(|&r| (r, Mat4::IDENTITY, 0)).collect();
    let mut visits = 0usize;
    while let Some((index, parent, depth)) = stack.pop() {
        visits += 1;
        if visits > MAX_NODE_VISITS {
            return Err(FormatError::TooLarge(format!("the glTF scene has more than {MAX_NODE_VISITS} node instances")));
        }

        let Some(node) = scene.nodes.get(index) else {
            return Err(malformed(KIND, format!("node {index} does not exist")));
        };

        let m = parent * Mat4::from_cols_array(&node.transform.map(|v| v as f32));
        if let Some(cam_idx) = node.camera
            && let Some(cam) = scene.cameras.get(cam_idx)
        {
            let (fov, ortho_half_height) = match cam.projection {
                craft_mesh::Projection::Perspective { yfov, .. } => (yfov.to_degrees() as f32, None),
                craft_mesh::Projection::Orthographic { ymag, .. } => (40.0, Some(ymag as f32)),
            };
            let name = if !cam.name.is_empty() {
                cam.name.clone()
            } else if !node.name.is_empty() {
                node.name.clone()
            } else {
                format!("Camera {}", raw.cameras.len() + 1)
            };
            raw.cameras.push(super::RawCamera::placed(name, m, Vec3::NEG_Z, fov, ortho_half_height));
        }
        if let Some(mesh_idx) = node.mesh
            && let Some(mesh) = scene.meshes.get(mesh_idx)
        {
            let part = if !node.name.is_empty() { node.name.as_str() } else { mesh.name.as_str() };
            for p in &mesh.parts {
                add_part(&mut raw, &mut attrs, &scene, mesh, p, m, part)?;
            }
        }
        if depth >= MAX_DEPTH {
            return Err(malformed(KIND, "the node hierarchy is nested too deeply (or cyclic)"));
        }

        stack.extend(node.children.iter().rev().map(|&c| (c, m, depth + 1)));
    }
    match attrs.uv_seen {
        (_, false) => raw.uvs = Some(attrs.uvs),
        (true, true) => raw.warnings.push("some primitives have no UVs; the whole mesh was unwrapped automatically".into()),
        (false, true) => {}
    }
    raw.warnings.extend(super::gltf_uv_limit_warning(raw.extra_uvs_seen + 1));
    if attrs.invalid_extra_uv {
        raw.warnings.push("invalid coordinates in additional UV sets were replaced with 0".into());
    }
    raw.colors = attrs.color_seen.then_some(attrs.colors);

    Ok(raw)
}

// Every extra set covers the flattened mesh, including instances without that set
fn check_capacity(count: usize, needed: usize, budget: u64, opening_project: bool) -> Result<Option<usize>> {
    let affordable = budget / size_of::<Vec2>() as u64 / count as u64;
    if opening_project && needed as u64 > affordable {
        return Ok(None);
    }

    let limit = affordable.min((isize::MAX as usize / size_of::<Vec2>()) as u64) as usize;
    if needed > limit {
        return Err(FormatError::TooLarge(format!("additional glTF UV sets exceed the file work memory budget of {budget} bytes")));
    }

    Ok(Some(limit))
}

// Both layout builders retain the originals while allocating up to one new vertex per corner
pub(super) fn check_remap(mesh: &mut texturecraft_geom::Mesh, budget: u64, opening_project: bool) -> Result<()> {
    if let Some(old) = mesh.extra_uvs.iter().map(Vec::capacity).max()
        && check_capacity(mesh.extra_uvs.len(), old.saturating_add(mesh.indices.len()), budget, opening_project)?.is_none()
    {
        mesh.extra_uvs.clear();
    }

    Ok(())
}

fn reserve_sets(sets: &mut Vec<Vec<Vec2>>, count: usize, needed: usize, budget: u64, opening_project: bool) -> Result<()> {
    let capacity = sets.first().map_or(0, Vec::capacity);
    if sets.len() == count && needed <= capacity {
        return Ok(());
    }

    let Some(limit) = check_capacity(count, needed, budget, opening_project)? else {
        sets.clear();
        return Ok(());
    };

    let target = if needed > capacity { capacity.saturating_mul(2).max(needed) } else { capacity }.min(limit);
    sets.resize_with(count, Vec::new);
    for set in sets {
        // A newly encountered set can reduce the allowance for earlier ones
        if set.capacity() > limit {
            set.shrink_to(limit);
        }

        set.try_reserve_exact(target - set.len()).map_err(|e| FormatError::TooLarge(format!("additional glTF UV sets: {e}")))?;
    }

    Ok(())
}

/// Per-vertex attributes gathered across primitives.
#[derive(Default)]
struct Attrs {
    uvs: Vec<Vec2>,
    /// (some primitive had UVs, some primitive had none)
    uv_seen: (bool, bool),
    invalid_extra_uv: bool,
    /// White where a primitive has no COLOR_0.
    colors: Vec<Vec4>,
    color_seen: bool,
    seen_materials: HashSet<String>,
}

fn add_part(
    raw: &mut RawMesh,
    attrs: &mut Attrs,
    scene: &craft_mesh::Scene,
    mesh: &craft_mesh::Mesh,
    part: &craft_mesh::Part,
    transform: Mat4,
    part_name: &str,
) -> Result<()> {
    let tris = part.corners.as_chunks::<3>().0;
    if tris.is_empty() {
        return Ok(());
    }

    let linear_transform = Mat3::from_mat4(transform);
    let normal_transform = linear_transform.inverse().transpose();
    let flip = linear_transform.determinant() < 0.0;

    let mat_name = match part.material {
        None => "Default".to_string(),
        Some(i) => scene.materials.get(i).filter(|m| !m.name.is_empty()).map(|m| m.name.clone()).unwrap_or_else(|| format!("Material_{i}")),
    };
    if let Some(i) = part.material
        && attrs.seen_materials.insert(mat_name.clone())
        && let Some(mat) = scene.materials.get(i)
    {
        base_color(raw, scene, mat, &mat_name);
    }

    let uv_set = mesh.uv_sets.first();
    let has_uvs = part.corners.iter().all(|c| c.uv != craft_mesh::NONE && uv_set.is_some_and(|s| (c.uv as usize) < s.len()));
    if has_uvs {
        attrs.uv_seen.0 = true;
    } else {
        attrs.uv_seen.1 = true;
    }

    let has_normals = part.corners.iter().all(|c| c.normal != craft_mesh::NONE && (c.normal as usize) < mesh.normals.len());
    let has_colors = !mesh.colors.is_empty();
    attrs.color_seen |= has_colors;

    let pos_of = |i: u32| -> Vec3 {
        let p = mesh.positions.get(i as usize).copied().unwrap_or_default();
        transform.transform_point3(Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32))
    };

    // Every TEXCOORD_n uses the same corner index. Pad earlier instances when a later
    // mesh introduces another set, just as the reader pads primitives in one mesh
    // Once the budget drops the arrays, don't recreate them with zeros for earlier instances
    let omitted = raw.extra_uvs_seen > 0 && raw.extra_uvs.is_empty();
    raw.extra_uvs_seen = raw.extra_uvs_seen.max(mesh.uv_sets.len().saturating_sub(1));
    let extra_count = raw.extra_uvs_seen;

    // With normals only distinct remapped vertices need storage
    let needed = raw.positions.len().saturating_add(if has_normals { 1 } else { tris.len() * 3 });
    check_vertices(needed)?;
    if extra_count > 0 && !omitted {
        reserve_sets(&mut raw.extra_uvs, extra_count, needed, raw.extra_uv_budget, raw.opening_project)?;
        for set in &mut raw.extra_uvs {
            set.resize(raw.positions.len(), Vec2::ZERO);
        }
    }
    let mut push_uv = |index: u32| -> Result<()> {
        if raw.extra_uvs.first().is_some_and(|set| set.len() == set.capacity()) {
            reserve_sets(&mut raw.extra_uvs, extra_count, attrs.uvs.len() + 1, raw.extra_uv_budget, raw.opening_project)?;
        }
        let read = |set: usize| mesh.uv_sets.get(set).and_then(|uvs| uvs.get(index as usize)).copied().map(Vec2::from).unwrap_or_default();
        attrs.uvs.push(read(0));
        for (i, set) in raw.extra_uvs.iter_mut().enumerate() {
            let uv = read(i + 1);
            if uv.is_finite() && uv.abs().max_element() <= texturecraft_geom::mesh::MAX_UV {
                set.push(uv);
            } else {
                attrs.invalid_extra_uv = true;
                set.push(Vec2::ZERO);
            }
        }

        Ok(())
    };
    let color_of = |i: u32| -> Vec4 { if has_colors { mesh.colors.get(i as usize).copied().map(Vec4::from).unwrap_or(Vec4::ONE) } else { Vec4::ONE } };

    let raw_normals = raw.normals.get_or_insert_with(Vec::new);
    if has_normals {
        let mut remap: HashMap<(u32, u32, u32), u32> = HashMap::new();
        let mut out_tris = Vec::with_capacity(part.corners.len());
        for t in tris {
            let order = if flip { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] };
            for c in order {
                let id = match remap.entry((c.position, c.normal, c.uv)) {
                    std::collections::hash_map::Entry::Occupied(e) => *e.get(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let id = raw.positions.len();
                        check_vertices(id + 1)?;
                        let n = mesh.normals.get(c.normal as usize).copied().unwrap_or([0.0, 1.0, 0.0]);
                        let n = (normal_transform * Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32)).try_normalize().unwrap_or(Vec3::Y);
                        raw.positions.push(pos_of(c.position));
                        raw_normals.push(n);
                        push_uv(c.uv)?;
                        attrs.colors.push(color_of(c.position));
                        *e.insert(id as u32)
                    }
                };
                out_tris.push(id);
            }
        }
        raw.group(&mat_name, part_name).extend_from_slice(&out_tris);
    } else {
        // glTF: flat normals when none are given, so every triangle gets its own corners
        let mut out_tris = Vec::with_capacity(part.corners.len());
        for t in tris {
            let order = if flip { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] };
            let p = order.map(|c| pos_of(c.position));
            let face = (p[1] - p[0]).cross(p[2] - p[0]).try_normalize().unwrap_or(Vec3::Y);
            for (k, c) in order.iter().enumerate() {
                out_tris.push(raw.positions.len() as u32);
                raw.positions.push(p[k]);
                raw_normals.push(face);
                push_uv(c.uv)?;
                attrs.colors.push(color_of(c.position));
            }
        }
        raw.group(&mat_name, part_name).extend_from_slice(&out_tris);
    }

    Ok(())
}

/// Record `material`'s base color factor and embedded texture unless it is plain white.
fn base_color(raw: &mut RawMesh, scene: &craft_mesh::Scene, material: &craft_mesh::Material, name: &str) {
    let factor = Vec4::from(material.base_color);
    let image = material.base_color_texture.and_then(|info| {
        if info.uv_set != 0 {
            raw.warnings.push(format!("the base color texture of {name} uses UV set {}; base color import uses only the first set", info.uv_set));
            return None;
        }

        scene.images.get(info.image).and_then(|im| im.data.clone())
    });
    if image.is_some() || factor != Vec4::ONE {
        raw.base_colors.push(super::RawBaseColor { material: name.to_string(), factor, image });
    }
}

pub(crate) fn percent_decode(s: &str) -> Option<String> {
    craft_mesh::gltf::uri_decode_strict(s)
}

#[cfg(test)]
mod uri_decode_tests {
    use super::percent_decode;

    #[test]
    fn strict_shared_uri_decoder_preserves_reference_policy() {
        assert_eq!(percent_decode("texture%20é%2B.png"), Some("texture é+.png".into()));
        assert_eq!(percent_decode("a+b%GG%2"), Some("a+b%GG%2".into()));
        assert_eq!(percent_decode("%252e%252e"), Some("%2e%2e".into()));
        // Decoding does not replace the external-reference confinement checks.
        assert_eq!(percent_decode("%2e%2e%2fsecret"), Some("../secret".into()));
        assert_eq!(percent_decode("%00"), Some("\0".into()));
        for uri in ["%FF", "%C0%AF", "%ED%A0%80", "%E2%82"] {
            assert_eq!(percent_decode(uri), None, "{uri}");
        }
    }
}
