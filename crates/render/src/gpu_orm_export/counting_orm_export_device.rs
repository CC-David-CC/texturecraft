use std::sync::atomic::{AtomicUsize, Ordering};
use texturecraft_compose::orm_export::{OrmExport, OrmExportDevice};

use super::GpuOrmExport;

pub(super) struct CountingOrmExportDevice {
    pub(super) device: GpuOrmExport,
    pub(super) succeeded: AtomicUsize,
}

impl OrmExportDevice for CountingOrmExportDevice {
    fn pack_orm(&self, input: OrmExport<'_>) -> Option<Vec<u8>> {
        let bytes = self.device.pack_orm(input)?;
        self.succeeded.fetch_add(1, Ordering::Relaxed);
        Some(bytes)
    }
}
