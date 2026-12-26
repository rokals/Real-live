use crate::compositor::{Compositor, Target};
use rl_core::Hold;
use std::sync::{Arc, Mutex};

/// Images en route entre la carte graphique et leur destinataire. Au-delà, il
/// ne suit pas : on saute des images plutôt que d'accumuler du retard.
const MAX: usize = 4;

/// Dimensions d'une image NV12 : la carte écrit par mots de quatre octets.
pub fn nv12_size(width: u32, height: u32) -> (u32, u32) {
    (width & !3, height & !1)
}

/// Copie d'une image du moteur vers la mémoire, sans jamais l'attendre.
pub struct Readback {
    pool: Arc<Mutex<Pool>>,
    max: usize,
    /// Image NV12 sur la carte graphique, avant sa copie.
    packed: Option<wgpu::Buffer>,
}

impl Default for Readback {
    fn default() -> Self {
        Self::new(MAX)
    }
}

#[derive(Default)]
struct Pool {
    size: u64,
    free: Vec<wgpu::Buffer>,
    /// Tampons existants, libres ou non.
    count: usize,
}

/// Image lisible par le processeur ; son tampon resservira ensuite.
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
        let mut pool = self.pool.hold();
        if buffer.size() == pool.size {
            pool.free.push(buffer);
        }
    }
}

impl Readback {
    /// `max` : images en attente au plus.
    pub fn new(max: usize) -> Self {
        Self { pool: Default::default(), max, packed: None }
    }

    fn buffer(&self, comp: &Compositor, size: u64) -> Option<wgpu::Buffer> {
        let mut pool = self.pool.hold();
        if pool.size != size {
            *pool = Pool { size, ..Default::default() };
        }
        if let Some(b) = pool.free.pop() {
            return Some(b);
        }
        if pool.count >= self.max {
            return None;
        }
        pool.count += 1;
        Some(comp.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("sortie"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }))
    }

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
        let Some(buffer) = self.buffer(comp, size) else { return false };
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
        self.map(buffer, (width, height), stride, done);
        true
    }
    fn map(
        &self,
        buffer: wgpu::Buffer,
        (width, height): (u32, u32),
        stride: u32,
        done: impl FnOnce(Picture) + Send + 'static,
    ) {
        let picture =
            Picture { buffer: Some(buffer.clone()), pool: self.pool.clone(), width, height, stride };
        buffer.map_async(wgpu::MapMode::Read, .., move |r| match r {
            Ok(()) => done(picture),
            Err(e) => log::warn!("lecture d'une sortie : {e}"),
        });
    }

    /// Comme `copy`, mais l'image arrive en NV12, convertie par la carte
    /// graphique : 2,6 fois moins de données à rapatrier qu'en RVBA.
    pub fn copy_nv12(
        &mut self,
        comp: &Compositor,
        target: &Target,
        done: impl FnOnce(Picture) + Send + 'static,
    ) -> bool {
        let (width, height) = nv12_size(target.texture.width(), target.texture.height());
        let size = width as u64 * height as u64 * 3 / 2;
        if size == 0 || !comp.can_encode() {
            return false;
        }
        let Some(buffer) = self.buffer(comp, size) else { return false };
        let packed = self.packed.take().filter(|b| b.size() == size).unwrap_or_else(|| {
            comp.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("NV12"),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        });
        let mut encoder = comp.device().create_command_encoder(&Default::default());
        comp.pack_nv12(&mut encoder, target, &packed);
        encoder.copy_buffer_to_buffer(&packed, 0, &buffer, 0, size);
        comp.queue().submit([encoder.finish()]);
        self.packed = Some(packed);
        self.map(buffer, (width, height), width, done);
        true
    }
}
