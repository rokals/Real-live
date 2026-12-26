use crate::compositor::Compositor;

/// Disposition des pixels acceptée telle quelle par le GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PixelLayout {
    /// Trois plans Y, U, V ; chroma divisée par `2^sx`, `2^sy`.
    Planar { sx: u32, sy: u32 },
    /// Plan Y puis plan UV entrelacé (sortie des décodeurs matériels).
    Nv12,
    /// RVBA, alpha non prémultiplié.
    Rgba,
}

impl PixelLayout {
    /// (largeur, hauteur, octets par pixel) de chaque plan.
    fn planes(self, w: u32, h: u32) -> [Option<(u32, u32, u32)>; 3] {
        match self {
            Self::Planar { sx, sy } => {
                let c = (w.div_ceil(1 << sx), h.div_ceil(1 << sy), 1);
                [Some((w, h, 1)), Some(c), Some(c)]
            }
            Self::Nv12 => [Some((w, h, 1)), Some((w.div_ceil(2), h.div_ceil(2), 2)), None],
            Self::Rgba => [Some((w, h, 4)), None, None],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
}

impl Matrix {
    /// Lignes de la matrice YUV → RVB, décalages compris.
    pub(crate) fn rows(self, full_range: bool) -> [[f32; 4]; 3] {
        let (kr, kb) = match self {
            Self::Bt601 => (0.299, 0.114),
            Self::Bt709 => (0.2126, 0.0722),
            Self::Bt2020 => (0.2627, 0.0593),
        };
        let kg = 1.0 - kr - kb;
        let (ys, yo, cs) =
            if full_range { (1.0, 0.0, 1.0) } else { (255.0 / 219.0, 16.0 / 255.0, 255.0 / 224.0) };
        let row = |u: f32, v: f32| {
            let (u, v) = (u * cs, v * cs);
            [ys, u, v, -ys * yo - (u + v) * 128.0 / 255.0]
        };
        [
            row(0.0, 2.0 * (1.0 - kr)),
            row(-2.0 * kb * (1.0 - kb) / kg, -2.0 * kr * (1.0 - kr) / kg),
            row(2.0 * (1.0 - kb), 0.0),
        ]
    }
}

#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: u32,
}

/// Image vidéo en mémoire centrale, empruntée le temps de l'envoi au GPU.
pub struct VideoImage<'a> {
    pub width: u32,
    pub height: u32,
    pub layout: PixelLayout,
    pub planes: [Option<Plane<'a>>; 3],
    pub matrix: Matrix,
    pub full_range: bool,
}

/// Textures d'une source, réutilisées d'une image à l'autre.
pub struct SourceTexture {
    pub(crate) key: (u32, u32, PixelLayout),
    textures: Vec<wgpu::Texture>,
    pub(crate) group: wgpu::BindGroup,
    pub(crate) yuv: [[f32; 4]; 3],
}

impl SourceTexture {
    pub fn size(&self) -> (u32, u32) {
        (self.key.0, self.key.1)
    }

    pub fn gpu_bytes(&self) -> u64 {
        let (w, h, l) = self.key;
        l.planes(w, h).into_iter().flatten().map(|(w, h, b)| (w * h * b) as u64).sum()
    }

    /// Envoie `image` dans `slot`, en ne recréant les textures que si le format change.
    pub fn upload(slot: &mut Option<Self>, comp: &Compositor, image: &VideoImage) {
        let key = (image.width, image.height, image.layout);
        if slot.as_ref().is_none_or(|s| s.key != key) {
            *slot = Some(Self::create(comp, key));
        }
        let this = slot.as_mut().unwrap();
        this.yuv = image.matrix.rows(image.full_range);
        let sizes = image.layout.planes(image.width, image.height);
        for ((tex, plane), size) in
            this.textures.iter().zip(image.planes.iter().flatten()).zip(sizes.iter().flatten())
        {
            let extent = wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 };
            comp.queue.write_texture(
                tex.as_image_copy(),
                plane.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(plane.stride),
                    rows_per_image: None,
                },
                extent,
            );
        }
    }

    fn create(comp: &Compositor, key: (u32, u32, PixelLayout)) -> Self {
        let textures: Vec<_> = key
            .2
            .planes(key.0, key.1)
            .into_iter()
            .flatten()
            .map(|(width, height, bpp)| {
                comp.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("source"),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: match bpp {
                        1 => wgpu::TextureFormat::R8Unorm,
                        2 => wgpu::TextureFormat::Rg8Unorm,
                        _ => wgpu::TextureFormat::Rgba8Unorm,
                    },
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            })
            .collect();
        let views: Vec<_> = textures.iter().map(|t| t.create_view(&Default::default())).collect();
        let group = comp.texture_group([views.first(), views.get(1), views.get(2)]);
        Self { key, textures, group, yuv: Matrix::Bt709.rows(false) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(m: Matrix, full: bool, yuv: [u8; 3]) -> [u8; 3] {
        let r = m.rows(full);
        let c = yuv.map(|v| v as f32 / 255.0);
        r.map(|r| ((r[0] * c[0] + r[1] * c[1] + r[2] * c[2] + r[3]).clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    #[test]
    fn reference_levels() {
        assert_eq!(rgb(Matrix::Bt709, false, [16, 128, 128]), [0, 0, 0]);
        assert_eq!(rgb(Matrix::Bt709, false, [235, 128, 128]), [255, 255, 255]);
        assert_eq!(rgb(Matrix::Bt601, true, [255, 128, 128]), [255, 255, 255]);
        // Rouge pur en BT.709 limité : Y=63 U=102 V=240.
        let [r, g, b] = rgb(Matrix::Bt709, false, [63, 102, 240]);
        assert!(r >= 253 && g <= 2 && b <= 2, "{r} {g} {b}");
    }
}
