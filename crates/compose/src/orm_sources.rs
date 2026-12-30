/// How an output texel finds its source, borrowed until the device accepts the export.
#[derive(Clone, Copy)]
pub enum OrmSources<'a> {
    Coverage(&'a [bool]),
    /// `flat` maps each texel to its source, with `u32::MAX` for unfilled texels.
    /// `crossed` supplies seam overrides in ascending output texel order.
    Padding {
        flat: &'a [u32],
        crossed: &'a [(u32, u32)],
    },
}
