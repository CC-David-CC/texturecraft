/// What one texture set row shows, read before drawing so commands can run while the rows draw
pub(crate) struct SetRow {
    pub(crate) name: String,
    pub(crate) description: String,
    /// Whether the row can restore its original mesh material name
    pub(crate) renamed: bool,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) visible: bool,
    /// UDIM and resolution of each UV tile, in UDIM order
    pub(crate) tiles: Vec<(u32, u32)>,
    /// Whether the set is included in the bake (Baking mode)
    pub(crate) include: bool,
    /// What each UV tile carries beyond its size, one per entry of `tiles`, in the same order
    pub(crate) tile_flags: Vec<TileFlags>,
}

/// A UV tile's own size and bake choices
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TileFlags {
    /// The tile has its own resolution instead of following its set's
    pub(crate) overridden: bool,
    /// The tile is included in the bake
    pub(crate) included: bool,
}
