use texturecraft_geom::Mesh;

/// Cage distance limit with Relative to Bounding Box on, as a share of the mesh's longest side (the relative slider's range)
const RELATIVE_CAGE_DISTANCE: f32 = 0.05;

/// Max Occluder Distance limit with Relative to Bounding Box on, in longest sides (the relative slider's range)
const RELATIVE_OCCLUDER_DISTANCE: f32 = 1.0;

/// Curvature Sampling Radius limit with Relative to Bounding Box on, in longest sides (the relative slider's range)
const RELATIVE_SAMPLING_RADIUS: f32 = 10.0;

// Scene-unit limits a small mesh keeps, so a setting valid before mesh-sized limits stays valid
const SCENE_CAGE_DISTANCE_FLOOR: f32 = 0.05;
const SCENE_OCCLUDER_DISTANCE_FLOOR: f32 = 10.0;
const SCENE_SAMPLING_RADIUS_FLOOR: f32 = 1.0;

/// Upper limits of the bake distances for one low-poly mesh: in scene units each reaches at least what it reaches relative to the bounding box
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeDistanceLimits {
    mesh_scale: f32,
}

impl BakeDistanceLimits {
    pub fn of(mesh: &Mesh) -> Self {
        Self { mesh_scale: texturecraft_bake::mesh_scale(mesh) }
    }

    /// The mesh's longest side, which converts a relative distance into scene units
    pub fn mesh_scale(&self) -> f32 {
        self.mesh_scale
    }

    pub fn cage(&self, relative_to_bounding_box: bool) -> f32 {
        self.limit(relative_to_bounding_box, RELATIVE_CAGE_DISTANCE, SCENE_CAGE_DISTANCE_FLOOR)
    }

    pub fn occluder(&self, relative_to_bounding_box: bool) -> f32 {
        self.limit(relative_to_bounding_box, RELATIVE_OCCLUDER_DISTANCE, SCENE_OCCLUDER_DISTANCE_FLOOR)
    }

    pub fn sampling_radius(&self, relative_to_bounding_box: bool) -> f32 {
        self.limit(relative_to_bounding_box, RELATIVE_SAMPLING_RADIUS, SCENE_SAMPLING_RADIUS_FLOOR)
    }

    /// The same distance in the other unit, so the cage or ray reach stays where it was
    pub fn convert(&self, distance: f32, to_relative: bool) -> f32 {
        if to_relative { distance / self.mesh_scale } else { distance * self.mesh_scale }
    }

    fn limit(&self, relative_to_bounding_box: bool, relative_limit: f32, scene_floor: f32) -> f32 {
        if relative_to_bounding_box { relative_limit } else { scene_floor.max(relative_limit * self.mesh_scale) }
    }
}
