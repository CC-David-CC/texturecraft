use crate::template_cmds::ProjectTemplate;

/// The settings of `file.new`, resolved when the task is created.
pub(super) struct MeshProjectSettings {
    pub(super) path: String,
    pub(super) name: String,
    pub(super) resolution: u64,
    pub(super) uv_tiles: Option<bool>,
    pub(super) rebuild_uvs: bool,
    pub(super) keep_cameras: bool,
    pub(super) template: Option<ProjectTemplate>,
}
