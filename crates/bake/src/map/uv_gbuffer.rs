use texturecraft_geom::{GBufferLimits, Mesh, UvGBuffer};

use crate::BakeError;

/// Rasterize material `material`'s UVs at `size` (width, height) texels, whatever the size. Without size limits, the only error is a buffer that memory cannot hold
pub(crate) fn uv_gbuffer(mesh: &Mesh, material: usize, (width, height): (usize, usize)) -> Result<UvGBuffer, BakeError> {
    let out_of_memory = || BakeError::OutOfMemory(format!("Not enough memory for a {width} x {height} UV map"));
    let (Ok(columns), Ok(rows)) = (u32::try_from(width), u32::try_from(height)) else { return Err(out_of_memory()) };

    UvGBuffer::with_limits(mesh, material, columns, rows, GBufferLimits::UNLIMITED).map_err(|_| out_of_memory())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uv_buffer_wider_than_the_shared_default_limit_rasterizes_and_an_impossible_one_reports_memory() {
        let plane = texturecraft_geom::primitives::plane(1.0, 1);
        let width = texturecraft_geom::gbuffer::MAX_SIDE as usize + 1;

        let wide = uv_gbuffer(&plane, 0, (width, 2)).unwrap();
        assert_eq!(wide.covered_count(), width * 2);

        let error = uv_gbuffer(&plane, 0, (usize::MAX, 1)).unwrap_err();
        assert!(matches!(&error, BakeError::OutOfMemory(text) if text.contains("Not enough memory")), "{error}");
    }
}
