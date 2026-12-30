/// Keep successive large uploads inside the host-visible staging heap.
#[derive(Default)]
pub(crate) struct StagingBudget {
    staged: usize,
    defer_to_frame: bool,
}

impl StagingBudget {
    pub(crate) const BYTES: usize = 8 << 20;

    /// A small, successful viewport upload can share the frame's submission.
    pub(crate) fn for_frame() -> Self {
        Self { defer_to_frame: true, ..Self::default() }
    }

    /// Flush outstanding writes before staging another band. The receiving GPU buffer
    /// or texture may be much larger than one transfer.
    pub(crate) fn before(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, bytes: usize) -> Result<(), String> {
        if self.staged > 0 && self.staged.saturating_add(bytes) > Self::BYTES {
            super::upload_budget::drain(device, queue, false)?;
            self.staged = 0;
            self.defer_to_frame = false;
        }
        self.staged += bytes;
        Ok(())
    }

    /// Retire pending writes before returning unless a single window can share the next frame.
    pub(crate) fn upload_mesh<T>(
        mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        upload: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        #[cfg(not(target_arch = "wasm32"))]
        let result = crate::gpu_trace::scoped(device, label, || upload(&mut self)).flatten();
        // WebGPU reports asynchronous allocation errors to the device handler
        #[cfg(target_arch = "wasm32")]
        let result = {
            let _ = label;
            upload(&mut self)
        };

        if self.staged > 0 && (!self.defer_to_frame || result.is_err()) {
            let drained = super::upload_budget::drain(device, queue, false);
            return result.and_then(|mesh| drained.map(|()| mesh));
        }
        result
    }

    /// The destination stays on the GPU while successive pieces reuse the staging heap
    pub(crate) fn write_buffer(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer, offset: u64, bytes: &[u8]) -> Result<(), String> {
        self.write_buffer_with(device, queue, buffer, offset, bytes.len(), |start, mut view| {
            view.copy_from_slice(&bytes[start..start + view.len()]);
            Ok(())
        })
    }

    /// Fill each transfer's staging view directly when the bytes are assembled on demand.
    pub(crate) fn write_buffer_with(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        offset: u64,
        byte_count: usize,
        mut fill: impl FnMut(usize, wgpu::WriteOnly<'_, [u8]>) -> Result<(), String>,
    ) -> Result<(), String> {
        for start in (0..byte_count).step_by(Self::BYTES) {
            let piece_bytes = (byte_count - start).min(Self::BYTES);
            self.before(device, queue, piece_bytes)?;
            let view = wgpu::BufferSize::new(piece_bytes as u64).and_then(|size| queue.write_buffer_with(buffer, offset + start as u64, size));
            let mut view = view.ok_or_else(|| "The GPU could not stage a mesh buffer upload.".to_owned())?;
            fill(start, view.slice(..))?;
        }
        Ok(())
    }

    pub(crate) fn upload_buffer(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        bytes: &[u8],
        usage: wgpu::BufferUsages,
    ) -> Result<wgpu::Buffer, String> {
        let buffer = Self::mesh_buffer(device, label, bytes.len() as u64, usage);
        self.write_buffer(device, queue, &buffer, 0, bytes)?;
        Ok(buffer)
    }

    pub(crate) fn mesh_buffer(device: &wgpu::Device, label: &str, bytes: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.max(wgpu::COPY_BUFFER_ALIGNMENT),
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }
}
