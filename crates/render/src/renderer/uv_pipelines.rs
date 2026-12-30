pub(super) struct UvPipelines {
    pub(super) surface: wgpu::RenderPipeline,
    pub(super) wire: wgpu::RenderPipeline,
    pub(super) missing_seam: wgpu::RenderPipeline,
}
