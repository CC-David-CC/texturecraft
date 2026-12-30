use super::ExportSetPlan;

/// A running texture export: the texture sets still to write, one per frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExportJob {
    /// Each texture set still to write with its `file.exportTextures` parameters (output folder
    /// included), taken when Export was clicked: later edits of the settings do not reach them.
    pub pending: Vec<(usize, serde_json::Value)>,
    pub total: usize,
    /// The frame that started the export or last wrote a set: a frame writes at most one, and the
    /// frame Export was clicked in writes none.
    pub frame: u64,
    /// The original selection and the file names shown while the job runs.
    pub preview: Vec<ExportSetPlan>,
    /// Destination shown by the preview and Open output directory.
    pub directory: String,
    /// File names written so far.
    pub written: Vec<String>,
    /// UDIM file patterns referenced by materials written earlier in this export.
    pub material_udim_patterns: Vec<String>,
    /// Also write the mesh and materials as a USD asset with the last texture set, as ticked when
    /// Export was clicked.
    pub usd_asset: bool,
    /// Also write the shader parameters with the last texture set, listing every texture set of the export, as ticked when Export was clicked
    pub shader_parameters: bool,
    /// The params of the texture sets written so far, for the USD asset.
    pub sent: Vec<serde_json::Value>,
    /// Warning messages already shown in this export.
    pub shown_warnings: Vec<String>,
}
