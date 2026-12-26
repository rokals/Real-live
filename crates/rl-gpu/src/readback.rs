use crate::compositor::{Compositor, Target};
use std::sync::{Arc, Mutex};

/// Images en route entre la carte graphique et leur destinataire. Au-delà, il
/// ne suit pas : on saute des images plutôt que d'accumuler du retard.
const MAX: usize = 4;

/// Copie d'une image du moteur vers la mémoire, sans jamais l'attendre.
#[derive(Default)]
pub struct Readback {
    pool: Arc<Mutex<Pool>>,
}

#[derive(Default)]
struct Pool {
    size: u64,
    free: Vec<wgpu::Buffer>,
    /// Tampons existants, libres ou non.
    count: usize,
}

/// Image RVBA lisible par le processeur ; son tampon resservira ensuite.
pub struct Picture {
    buffer: Option<wgpu::Buffer>,
    pool: Arc<Mutex<Pool>>,
    pub width: u32,
    pub height: u32,
    /// Octets par ligne.
    pub stride: u32,
}

impl Picture {
    pub fn read<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let data = self.buffer.as_ref()?.get_mapped_range(..).ok()?;
        Some(f(&data))
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        let Some(buffer) = self.buffer.take() else { return };
        buffer.unmap();
        let mut pool = self.pool.lock().unwrap();
        if buffer.size() == pool.size {
            pool.free.push(buffer);
        }
    }
}

impl Readback {
    /// Lance la copie ; `done` reçoit l'image une fois prête, au prochain
    /// passage du moteur. Faux si l'image est sautée.
    pub fn copy(
        &self,
        comp: &Compositor,
        target: &Target,
        done: impl FnOnce(Picture) + Send + 'static,
    ) -> bool {
        let device = comp.device();
        let (width, height) = (target.texture.width(), target.texture.height());
        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = (stride * height) as u64;
        let buffer = {
            let mut pool = self.pool.lock().unwrap();
            if pool.size != size {
                *pool = Pool { size, ..Default::default() };
            }
            match pool.free.pop() {
                Some(b) => b,
                None if pool.count >= MAX => return false,
                None => {
                    pool.count += 1;
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("sortie"),
                        size,
                        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    })
                }
            }
        };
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
        comp.queue().submit([encoder.finish()]);
        let picture =
            Picture { buffer: Some(buffer.clone()), pool: self.pool.clone(), width, height, stride };
        buffer.map_async(wgpu::MapMode::Read, .., move |r| match r {
            Ok(()) => done(picture),
            Err(e) => log::warn!("lecture d'une sortie : {e}"),
        });
        true
    }
}
