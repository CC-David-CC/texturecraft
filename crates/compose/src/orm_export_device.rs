use crate::orm_export::OrmExport;

pub trait OrmExportDevice: Send + Sync {
    /// Apply a changed device-memory limit to subsequent exports and cached inputs.
    fn set_memory_budget(&self, _bytes: u64) {}

    /// Return tightly packed RGB8 pixels, or decline so the export uses its CPU sampler.
    fn pack_orm(&self, input: OrmExport<'_>) -> Option<Vec<u8>>;
}
