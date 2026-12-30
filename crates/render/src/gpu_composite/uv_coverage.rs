use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::{NO_TRI, UvGBuffer};

/// Whether a UV map leaves texels no triangle covers. A shared map never changes, so each map is
/// scanned once instead of on every composite (an 8K map holds 67 million entries).
pub(super) fn partly_covered(gbuf: &Arc<UvGBuffer>) -> bool {
    static SCANNED: Mutex<Vec<(Weak<UvGBuffer>, bool)>> = Mutex::new(Vec::new());
    let find = |scanned: &[(Weak<UvGBuffer>, bool)]| scanned.iter().find(|(map, _)| std::ptr::eq(map.as_ptr(), Arc::as_ptr(gbuf))).map(|&(_, partly)| partly);
    if let Some(partly) = find(&SCANNED.lock().unwrap_or_else(PoisonError::into_inner)) {
        return partly;
    }

    // Scan without the lock; another thread may scan the same map meanwhile
    let partly = gbuf.tri.contains(&NO_TRI);
    let mut scanned = SCANNED.lock().unwrap_or_else(PoisonError::into_inner);
    scanned.retain(|(map, _)| map.strong_count() > 0);
    if find(&scanned).is_none() {
        scanned.push((Arc::downgrade(gbuf), partly));
    }
    partly
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_remembered_coverage_matches_a_scan_of_each_map() {
        let mesh = texturecraft_geom::primitives::plane(1.0, 1);
        let full = Arc::new(UvGBuffer::new(&mesh, 0, 64, 64).unwrap());
        let mut gaps = UvGBuffer::new(&mesh, 0, 64, 64).unwrap();
        gaps.tri[5] = NO_TRI;
        let gaps = Arc::new(gaps);

        for _ in 0..2 {
            assert_eq!(partly_covered(&full), full.tri.contains(&NO_TRI));
            assert_eq!(partly_covered(&gaps), gaps.tri.contains(&NO_TRI));
        }

        assert!(partly_covered(&gaps) && !partly_covered(&full));
    }
}
