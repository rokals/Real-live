use crate::compositor::Target;

/// Périphérique GPU sans fenêtre, pour les tests et les mesures. `None` sans GPU.
pub fn headless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    pollster::block_on(async {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = instance.request_adapter(&Default::default()).await.ok()?;
        adapter.request_device(&Default::default()).await.ok()
    })
}

/// Relit une cible en RVBA. Bloquant : réservé aux tests et captures.
pub fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &Target) -> Vec<u8> {
    let (w, h) = (target.texture.width(), target.texture.height());
    let stride = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (stride * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        target.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        target.texture.size(),
    );
    queue.submit([encoder.finish()]);
    buffer.map_async(wgpu::MapMode::Read, .., |r| r.expect("lecture du tampon"));
    device.poll(wgpu::PollType::wait_indefinitely()).expect("attente du GPU");
    let data = buffer.get_mapped_range(..).expect("tampon lisible");
    data.chunks(stride as usize).flat_map(|row| &row[..(w * 4) as usize]).copied().collect()
}
