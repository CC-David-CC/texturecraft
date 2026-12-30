use super::mesh_project_settings::MeshProjectSettings;

pub(super) enum LoadSource {
    Open { path: String },
    New(Box<MeshProjectSettings>),
}
