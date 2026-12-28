//! Shared scaffolding for tests that paint red and read it back, in the 2D texture view or on the 3D surface

use serde_json::json;
use texturecraft_engine::core::Channel;
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_engine::geom::{Mesh, texel_at};
use texturecraft_engine::{Session, execute};

pub const RES: f32 = 256.0;

/// A 400x400 front view of `mesh` with the brush set to red
pub fn red_session(mesh: Mesh) -> Session {
    let mut s = Session::new_project("t", mesh, "builtin:test", None, 256).unwrap();
    s.viewport = Vec2::new(400.0, 400.0);
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.0;
    s.update();
    set_red(&mut s);
    s
}

/// Make the current brush paint pure red
pub fn set_red(s: &mut Session) {
    execute(s, "tool.material", &json!({"channel": "baseColor", "color": [1.0, 0.0, 0.0]})).unwrap();
}

pub fn red_uv(s: &Session, u: f32, v: f32) -> bool {
    let (x, y) = texel_at(Vec2::new(u, v), s.caches[0].size);
    let c = s.caches[0].composite.value(Channel::BaseColor, x, y);
    c[0] > 0.85 && c[1] < 0.15
}

/// Is the surface under a viewport point painted red?
pub fn red_at(s: &Session, x: f32, y: f32) -> bool {
    let hit = s.pick(Vec2::new(x, y), s.viewport).unwrap();
    red_uv(s, hit.uv.x, hit.uv.y)
}
