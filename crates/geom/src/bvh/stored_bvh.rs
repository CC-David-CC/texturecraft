//! A mesh's BVH written to a stream and read back checked against that mesh, so a damaged stream is an error, never wrong hits

use std::io::{self, Read, Write};

use glam::{Vec3, Vec3A};

use super::{Bvh, Node};
use crate::Mesh;

/// Bytes of the header: the node count, then the triangle count (two u64)
const HEADER_BYTES: u64 = 16;

/// Bytes of one stored node's bounds (six f32), which come before its `first` and `count`
const BOUNDS_BYTES: u64 = 24;

/// Bytes of one stored node: bounds, then `first` and `count` (two u32)
const NODE_BYTES: u64 = BOUNDS_BYTES + 8;

/// Bytes of one stored f32 or u32
const WORD_BYTES: usize = 4;

/// Bytes of one stored triangle index (u32)
const TRIANGLE_BYTES: u64 = 4;

impl Bvh {
    /// Bytes [`Bvh::write_to`] writes for this tree
    pub fn stored_len(&self) -> u64 {
        HEADER_BYTES + self.nodes.len() as u64 * NODE_BYTES + self.order.len() as u64 * TRIANGLE_BYTES
    }

    /// Write the tree for [`Bvh::read_for`]: counts, nodes, then each entry's original triangle (little-endian)
    pub fn write_to(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&(self.nodes.len() as u64).to_le_bytes())?;
        out.write_all(&(self.order.len() as u64).to_le_bytes())?;
        for node in &self.nodes {
            out.write_all(&node_bytes(node))?;
        }
        for triangle in &self.order {
            out.write_all(&triangle.to_le_bytes())?;
        }
        Ok(())
    }

    /// The tree [`Bvh::write_to`] wrote for `mesh` from `input` (`len` bytes), refused unless it covers each triangle once inside its bounds
    pub fn read_for(mesh: &Mesh, input: &mut impl Read, len: u64) -> io::Result<Bvh> {
        let node_count = read_u64(input)?;
        let triangle_count = read_u64(input)?;
        let expected = node_count
            .checked_mul(NODE_BYTES)
            .and_then(|nodes| nodes.checked_add(triangle_count.checked_mul(TRIANGLE_BYTES)?))
            .and_then(|body| body.checked_add(HEADER_BYTES));
        if triangle_count != mesh.triangle_count() as u64 || triangle_count == 0 {
            return Err(invalid("the stored tree is for another mesh"));
        }

        // A binary tree with non-empty leaves has fewer than twice as many nodes as triangles
        if node_count == 0 || node_count >= triangle_count.saturating_mul(2) || expected != Some(len) {
            return Err(invalid("the stored tree's size does not match its counts"));
        }

        let mut nodes = Vec::with_capacity(node_count as usize);
        for _ in 0..node_count {
            nodes.push(node_from(read_array(input)?));
        }

        let mut order = Vec::with_capacity(triangle_count as usize);
        for _ in 0..triangle_count {
            order.push(u32::from_le_bytes(read_array(input)?));
        }

        let mut seen = vec![false; order.len()];
        for &triangle in &order {
            match seen.get_mut(triangle as usize) {
                Some(slot) if !*slot => *slot = true,
                _ => return Err(invalid("the stored triangle order is not a permutation")),
            }
        }

        // Release the permutation flags before allocating triangles and tree validation scratch
        drop(seen);

        let position = |i: usize| mesh.positions.get(i).copied().unwrap_or(Vec3::ZERO);
        let tris: Vec<[Vec3; 3]> =
            order.iter().map(|&triangle| mesh.tri(triangle as usize).map_or([Vec3::ZERO; 3], |[a, b, c]| [position(a), position(b), position(c)])).collect();
        check_tree(&nodes, &tris)?;

        Ok(Bvh { nodes, tris, order })
    }
}

/// Each node reached once from the root, leaves covering each entry once, bounds holding a leaf's triangles or a node's children
fn check_tree(nodes: &[Node], tris: &[[Vec3; 3]]) -> io::Result<()> {
    let past_tree = || invalid("a stored node points past the tree");
    let past_triangles = || invalid("a stored leaf points past the triangles");
    let contains = |node: &Node, lo: Vec3A, hi: Vec3A| node.lo.cmple(lo).all() && hi.cmple(node.hi).all();
    let mut reached = vec![false; nodes.len()];
    let mut covered = vec![false; tris.len()];
    let mut stack = vec![0usize];

    while let Some(index) = stack.pop() {
        let node = nodes.get(index).ok_or_else(past_tree)?;
        let slot = reached.get_mut(index).ok_or_else(past_tree)?;
        if std::mem::replace(slot, true) {
            return Err(invalid("a stored node is reached twice"));
        }

        if node.count == 0 {
            let left = node.first as usize;
            let right = left.checked_add(1).ok_or_else(past_tree)?;
            for child in [left, right] {
                let child_node = nodes.get(child).ok_or_else(past_tree)?;
                if child == 0 || !contains(node, child_node.lo, child_node.hi) {
                    return Err(invalid("a stored node's bounds miss its children"));
                }

                stack.push(child);
            }
            continue;
        }

        let range = node.first as usize..(node.first as usize).checked_add(node.count as usize).ok_or_else(past_triangles)?;
        let leaf = tris.get(range.clone()).ok_or_else(past_triangles)?;
        for &corner in leaf.iter().flatten() {
            if !contains(node, corner.into(), corner.into()) {
                return Err(invalid("a stored leaf's bounds miss its triangles"));
            }
        }

        for slot in covered.get_mut(range).ok_or_else(past_triangles)? {
            if std::mem::replace(slot, true) {
                return Err(invalid("the stored leaves overlap"));
            }
        }
    }

    // GPU uploads include every stored node, even one the CPU traversal would skip
    if reached.contains(&false) {
        return Err(invalid("the stored tree contains unreachable nodes"));
    }

    if covered.contains(&false) {
        return Err(invalid("the stored leaves leave triangles out"));
    }

    Ok(())
}

/// One stored node: its bounds, then `first` and `count` (little-endian)
fn node_bytes(node: &Node) -> [u8; NODE_BYTES as usize] {
    let floats = node.lo.to_array().into_iter().chain(node.hi.to_array()).map(f32::to_le_bytes);
    let words = floats.chain([node.first.to_le_bytes(), node.count.to_le_bytes()]);
    let mut bytes = [0; NODE_BYTES as usize];
    for (slot, word) in bytes.as_chunks_mut::<WORD_BYTES>().0.iter_mut().zip(words) {
        *slot = word;
    }
    bytes
}

/// The node [`node_bytes`] stored
fn node_from(bytes: [u8; NODE_BYTES as usize]) -> Node {
    let word = |index: usize| std::array::from_fn(|offset| bytes[index * WORD_BYTES + offset]);
    let float = |index: usize| f32::from_le_bytes(word(index));
    Node {
        lo: Vec3A::new(float(0), float(1), float(2)),
        hi: Vec3A::new(float(3), float(4), float(5)),
        first: u32::from_le_bytes(word(6)),
        count: u32::from_le_bytes(word(7)),
    }
}

fn read_array<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_u64(input: &mut impl Read) -> io::Result<u64> {
    read_array(input).map(u64::from_le_bytes)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives;

    fn stored(bvh: &Bvh) -> Vec<u8> {
        let mut bytes = Vec::new();
        bvh.write_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn a_stored_tree_reads_back_with_the_same_hits() {
        let mesh = primitives::material_ball().unwrap();
        let built = Bvh::new(&mesh);
        let bytes = stored(&built);

        let read = Bvh::read_for(&mesh, &mut bytes.as_slice(), bytes.len() as u64).unwrap();

        let (lo, hi) = mesh.bounds();
        for i in 0..64 {
            let origin = Vec3::new(i as f32 / 16.0 - 2.0, (i % 7) as f32 / 3.0, 6.0);
            let direction = ((lo + hi) * 0.5 - origin).normalize();
            assert_eq!(read.closest(origin, direction, 100.0), built.closest(origin, direction, 100.0));
        }
    }

    #[test]
    fn a_damaged_or_foreign_tree_is_refused() {
        let mesh = primitives::material_ball().unwrap();
        let bytes = stored(&Bvh::new(&mesh));
        let read = |bytes: &[u8], mesh: &Mesh| Bvh::read_for(mesh, &mut &bytes[..], bytes.len() as u64);

        // Truncated, for another mesh, a moved vertex, the root's children pointing past the tree, a repeated triangle
        assert!(read(&bytes[..bytes.len() - 4], &mesh).is_err());
        assert!(read(&bytes, &primitives::sphere(1.0, 8, 4)).is_err());

        let mut moved = mesh.clone();
        moved.positions[0] += Vec3::splat(50.0);
        assert!(read(&bytes, &moved).is_err());

        let mut past = bytes.clone();
        let root_first = (HEADER_BYTES + BOUNDS_BYTES) as usize;
        past[root_first..root_first + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&past, &mesh).is_err());

        let mut repeated = bytes.clone();
        let triangle_bytes = TRIANGLE_BYTES as usize;
        let order_offset = bytes.len() - mesh.triangle_count() * triangle_bytes;
        repeated.copy_within(order_offset..order_offset + triangle_bytes, order_offset + triangle_bytes);
        assert!(read(&repeated, &mesh).is_err());
    }

    #[test]
    fn a_stored_tree_with_an_unreachable_node_is_refused() {
        let mesh = primitives::material_ball().unwrap();
        let mut bytes = stored(&Bvh::new(&mesh));
        let node_count = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let order_start = (HEADER_BYTES + node_count * NODE_BYTES) as usize;

        // The extra node leaves the reachable tree and its triangle coverage intact
        bytes[..8].copy_from_slice(&(node_count + 1).to_le_bytes());
        bytes.splice(order_start..order_start, [0; NODE_BYTES as usize]);

        assert!(Bvh::read_for(&mesh, &mut bytes.as_slice(), bytes.len() as u64).is_err());
    }

    #[test]
    fn a_tree_whose_leaves_leave_a_triangle_out_is_refused() {
        let mesh = primitives::material_ball().unwrap();
        let mut bytes = stored(&Bvh::new(&mesh));
        let node_count = u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
        let count_offset = |node: usize| HEADER_BYTES as usize + node * NODE_BYTES as usize + NODE_BYTES as usize - WORD_BYTES;
        let count = |bytes: &[u8], node: usize| u32::from_le_bytes(bytes[count_offset(node)..count_offset(node) + WORD_BYTES].try_into().unwrap());
        let leaf = (0..node_count).find(|&node| count(&bytes, node) > 1).unwrap();

        let shrunk = count(&bytes, leaf) - 1;
        bytes[count_offset(leaf)..count_offset(leaf) + WORD_BYTES].copy_from_slice(&shrunk.to_le_bytes());

        assert!(Bvh::read_for(&mesh, &mut bytes.as_slice(), bytes.len() as u64).is_err());
    }
}
