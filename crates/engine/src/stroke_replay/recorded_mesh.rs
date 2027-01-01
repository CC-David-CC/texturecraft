use std::sync::{Arc, OnceLock, Weak};

use texturecraft_geom::Mesh;

use super::mesh_fingerprint;

/// Journal identity is cheap while painting. A fingerprint is needed only for the archive.
#[derive(Clone, Debug)]
pub(super) struct RecordedMesh {
    mesh: Weak<Mesh>,
    fingerprint: Arc<OnceLock<u64>>,
}

impl RecordedMesh {
    pub(super) fn new(mesh: &Arc<Mesh>) -> Self {
        Self { mesh: Arc::downgrade(mesh), fingerprint: Arc::default() }
    }

    /// An unchanged project should still replay on its original writer, including older readers.
    pub(super) fn restore(mesh: &Arc<Mesh>, source: &str, saved: u64) -> Option<Self> {
        let rebuilt = mesh_fingerprint(mesh);
        if saved != rebuilt {
            let variants = builtin_variants(source);
            if !variants.contains(&saved) || !variants.contains(&rebuilt) {
                return None;
            }
        }

        Some(Self { mesh: Arc::downgrade(mesh), fingerprint: Arc::new(OnceLock::from(saved)) })
    }

    pub(super) fn matches(&self, mesh: &Arc<Mesh>) -> bool {
        std::ptr::eq(self.mesh.as_ptr(), Arc::as_ptr(mesh))
    }

    pub(super) fn fingerprint(&self, mesh: &Mesh) -> u64 {
        *self.fingerprint.get_or_init(|| mesh_fingerprint(mesh))
    }
}

/// A built-in is reconstructed from its name. Native and WebAssembly trigonometry can give
/// slightly different vertices. These are complete mesh fingerprints measured with craft-libs
/// d8847631a8 on Linux x86-64, wasm32 and Windows x64. Keep exact matches for imported and edited meshes.
fn builtin_variants(source: &str) -> &'static [u64] {
    match source {
        "builtin:sphere" => &[10_518_734_762_569_661_384, 9_740_962_054_210_033_636, 3_265_325_378_825_021_214],
        "builtin:cylinder" => &[5_491_259_401_436_750_301, 4_901_274_873_095_703_903, 10_578_740_990_982_759_276],
        "builtin:torus" => &[10_334_266_387_212_293_478, 8_704_854_930_548_736_750, 11_556_163_298_041_983_400],
        "builtin:ball" | "builtin:material_ball" | "builtin:materialball" => {
            &[2_485_073_433_125_462_994, 16_245_853_801_004_191_927, 11_373_977_293_156_983_022]
        }
        "builtin:crate" => &[3_256_280_823_329_188_697, 16_161_604_392_300_793_120, 10_979_993_241_787_831_038],
        _ => &[],
    }
}
