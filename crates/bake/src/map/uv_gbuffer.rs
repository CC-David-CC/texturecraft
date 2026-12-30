use texturecraft_geom::{GeomError, Mesh, UvGBuffer, build_uv_gbuffer, gbuffer::MAX_EXACT_SIDE};

use crate::BakeError;

/// Rasterize the material's UVs at the requested width and height in texels.
pub(crate) fn uv_gbuffer(mesh: &Mesh, material: usize, (width, height): (usize, usize)) -> Result<UvGBuffer, BakeError> {
    let (Ok(columns), Ok(rows)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err(BakeError::Invalid(format!("UV map {width} x {height} requires sides in 1..={MAX_EXACT_SIDE}")));
    };

    build_uv_gbuffer(mesh, material, columns, rows).map_err(|error| match error {
        GeomError::OutOfMemory(_) => BakeError::OutOfMemory(format!("Not enough memory for a {width} x {height} UV map")),
        GeomError::Invalid(message) => BakeError::Invalid(message),
        other => BakeError::Invalid(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uv_buffer_wider_than_the_shared_default_limit_rasterizes() {
        let plane = texturecraft_geom::primitives::plane(1.0, 1);
        let width = texturecraft_geom::gbuffer::MAX_SIDE as usize + 1;

        let wide = uv_gbuffer(&plane, 0, (width, 2)).unwrap();
        assert_eq!(wide.covered_count(), width * 2);
    }

    #[test]
    fn invalid_uv_buffer_dimensions_report_the_exact_side_limit() {
        let plane = texturecraft_geom::primitives::plane(1.0, 1);
        for width in [0, MAX_EXACT_SIDE as usize + 1, usize::MAX] {
            let error = uv_gbuffer(&plane, 0, (width, 1)).unwrap_err();
            assert!(matches!(&error, BakeError::Invalid(text) if text.contains(&MAX_EXACT_SIDE.to_string())), "{error}");
        }
    }
}
