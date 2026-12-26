use crate::isolated::{Shape, Slot};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::{color, frame};
use rl_gpu::{Matrix, PixelLayout, Plane, VideoImage};

/// Image décodée. Elle garde le tampon de FFmpeg tel quel : aucune copie en RAM
/// entre le décodeur et la carte graphique.
pub struct VideoFrame(Pixels);

enum Pixels {
    /// Décodée ici.
    Ours { inner: frame::Video, layout: PixelLayout },
    /// Décodée par un autre processus, lignes serrées, plans à la suite.
    Shared { slot: Slot, shape: Shape },
}

/// Disposition GPU équivalente, si le format passe sans conversion.
pub(crate) fn layout_of(format: Pixel) -> Option<PixelLayout> {
    Some(match format {
        Pixel::YUV420P | Pixel::YUVJ420P => PixelLayout::Planar { sx: 1, sy: 1 },
        Pixel::YUV422P | Pixel::YUVJ422P => PixelLayout::Planar { sx: 1, sy: 0 },
        Pixel::YUV444P | Pixel::YUVJ444P => PixelLayout::Planar { sx: 0, sy: 0 },
        Pixel::NV12 => PixelLayout::Nv12,
        Pixel::RGBA => PixelLayout::Rgba,
        _ => return None,
    })
}

impl VideoFrame {
    /// `None` si l'image doit d'abord être convertie.
    pub(crate) fn wrap(inner: frame::Video) -> Result<Self, frame::Video> {
        // Un pas négatif désigne une image stockée à l'envers.
        let upright = (0..inner.planes()).all(|i| unsafe { (*inner.as_ptr()).linesize[i] } > 0);
        match layout_of(inner.format()) {
            Some(layout) if upright => Ok(Self(Pixels::Ours { inner, layout })),
            _ => Err(inner),
        }
    }

    /// `None` si l'emplacement ne contient pas ce que la description annonce.
    pub(crate) fn shared(slot: Slot, shape: Shape) -> Option<Self> {
        let sides = 1..=MAX_SIDE;
        let sane = sides.contains(&shape.width) && sides.contains(&shape.height);
        (sane && slot.read().len() >= packed(rows(&shape))).then_some(Self(Pixels::Shared { slot, shape }))
    }

    fn shape(&self) -> Shape {
        match &self.0 {
            Pixels::Ours { inner, layout } => {
                let (width, height) = (inner.width(), inner.height());
                let full_range = inner.color_range() == color::Range::JPEG
                    || matches!(inner.format(), Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ444P);
                let matrix = matrix(inner.color_space(), width, height);
                Shape { width, height, layout: *layout, matrix, full_range }
            }
            Pixels::Shared { shape, .. } => *shape,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        let s = self.shape();
        (s.width, s.height)
    }

    /// Octets occupés en mémoire centrale.
    pub fn bytes(&self) -> usize {
        match &self.0 {
            Pixels::Ours { inner, .. } => {
                let planes = rows(&self.shape()).into_iter().flatten().enumerate();
                planes.map(|(i, (_, count))| inner.stride(i) * count as usize).sum()
            }
            Pixels::Shared { slot, .. } => slot.read().len(),
        }
    }

    /// Octets nécessaires pour la donner à un autre processus.
    pub(crate) fn packed(&self) -> usize {
        packed(rows(&self.shape()))
    }

    /// Recopie l'image, lignes serrées. `to` doit faire au moins `packed` octets.
    pub(crate) fn pack(&self, mut to: &mut [u8]) -> Shape {
        let shape = self.shape();
        let planes = self.image().planes;
        for ((row, count), plane) in rows(&shape).into_iter().flatten().zip(planes.into_iter().flatten()) {
            let (row, stride) = (row as usize, plane.stride as usize);
            let (here, rest) = to.split_at_mut(row * count as usize);
            if stride == row {
                here.copy_from_slice(&plane.data[..here.len()]);
            } else {
                for (to, from) in here.chunks_exact_mut(row).zip(plane.data.chunks(stride)) {
                    to.copy_from_slice(&from[..row]);
                }
            }
            to = rest;
        }
        shape
    }

    pub fn image(&self) -> VideoImage<'_> {
        let shape = self.shape();
        let rows = rows(&shape);
        let planes = match &self.0 {
            Pixels::Ours { inner, .. } => std::array::from_fn(|i| {
                rows[i].map(|(row, count)| {
                    let stride = inner.stride(i);
                    let len = stride * (count as usize - 1) + row as usize;
                    // SAFETY: FFmpeg garantit `count` lignes de `stride` octets, la
                    // dernière contenant au moins `row` octets. Le tampon vit
                    // autant que `self`.
                    let data = unsafe { std::slice::from_raw_parts((*inner.as_ptr()).data[i], len) };
                    Plane { data, stride: stride as u32 }
                })
            }),
            Pixels::Shared { slot, .. } => {
                let mut rest = slot.read();
                rows.map(|r| {
                    r.map(|(row, count)| {
                        let (data, after) = rest.split_at(row as usize * count as usize);
                        rest = after;
                        Plane { data, stride: row }
                    })
                })
            }
        };
        let Shape { width, height, layout, matrix, full_range } = shape;
        VideoImage { width, height, layout, planes, matrix, full_range }
    }
}

/// Plus grand côté accepté d'un autre processus.
const MAX_SIDE: u32 = 16_384;

/// (octets utiles par ligne, nombre de lignes) de chaque plan.
fn rows(s: &Shape) -> [Option<(u32, u32)>; 3] {
    let (w, h) = (s.width, s.height);
    match s.layout {
        PixelLayout::Planar { sx, sy } => {
            let c = Some((w.div_ceil(1 << sx), h.div_ceil(1 << sy)));
            [Some((w, h)), c, c]
        }
        PixelLayout::Nv12 => [Some((w, h)), Some((w.div_ceil(2) * 2, h.div_ceil(2))), None],
        PixelLayout::Rgba => [Some((w * 4, h)), None, None],
    }
}

fn packed(rows: [Option<(u32, u32)>; 3]) -> usize {
    rows.into_iter().flatten().map(|(row, count)| row as usize * count as usize).sum()
}

/// Sans indication, l'usage veut BT.709 en HD et BT.601 en SD.
pub(crate) fn matrix(space: color::Space, width: u32, height: u32) -> Matrix {
    use color::Space::*;
    match space {
        BT709 => Matrix::Bt709,
        BT470BG | SMPTE170M | SMPTE240M | FCC => Matrix::Bt601,
        BT2020NCL | BT2020CL => Matrix::Bt2020,
        _ if width >= 1280 || height > 576 => Matrix::Bt709,
        _ => Matrix::Bt601,
    }
}

/// Image brute sortie d'une carte SDI ou HDMI, en UYVY ou BGRX.
/// `top_first` : présent si le signal est entrelacé.
pub(crate) fn from_card(
    format: Pixel,
    (width, height): (u32, u32),
    pixels: &[u8],
    pitch: usize,
    top_first: Option<bool>,
) -> Option<frame::Video> {
    let row = width as usize * if format == Pixel::UYVY422 { 2 } else { 4 };
    if row == 0 || row > pitch || pixels.len() < pitch * height as usize {
        return None;
    }
    let mut out = frame::Video::new(format, width, height);
    let stride = out.stride(0);
    for (to, from) in out.data_mut(0).chunks_mut(stride).zip(pixels.chunks(pitch)) {
        to[..row].copy_from_slice(&from[..row]);
    }
    out.set_color_space(if height >= 720 { color::Space::BT709 } else { color::Space::SMPTE170M });
    if let Some(top) = top_first {
        // SAFETY: image que l'on vient de créer.
        #[allow(clippy::unnecessary_cast)] // Le type de la constante change selon le système.
        unsafe {
            let flags = &mut (*out.as_mut_ptr()).flags;
            *flags |= ffmpeg_next::ffi::AV_FRAME_FLAG_INTERLACED as std::ffi::c_int;
            if top {
                *flags |= ffmpeg_next::ffi::AV_FRAME_FLAG_TOP_FIELD_FIRST as std::ffi::c_int;
            }
        }
    }
    Some(out)
}

/// Mire fixe : barres à 75 %, bandes de contrôle, cadre et cercle pour vérifier
/// les bords, les proportions et la netteté d'un écran.
pub fn test_card(width: u32, height: u32) -> VideoFrame {
    let (width, height) = (width & !1, height & !1);
    let mut inner = frame::Video::new(Pixel::RGBA, width, height);
    let stride = inner.stride(0);
    let (w, h) = (width as f32, height as f32);
    let grey = |v: f32| [v, v, v];
    const C: f32 = 0.75;
    let bars =
        [[C, C, C], [C, C, 0.0], [0.0, C, C], [0.0, C, 0.0], [C, 0.0, C], [C, 0.0, 0.0], [0.0, 0.0, C]];
    let color = |x: f32, y: f32| {
        let (u, v) = (x / w, y / h);
        let line = (h / 540.0).max(1.0);
        // Cadre au bord exact : s'il manque un côté, l'écran rogne l'image.
        if x < line || y < line || x >= w - line || y >= h - line {
            return grey(1.0);
        }
        let (dx, dy) = (x - w / 2.0, y - h / 2.0);
        if ((dx * dx + dy * dy).sqrt() - h * 0.42).abs() < line {
            return grey(1.0);
        }
        if dx.abs() < line && dy.abs() < h * 0.05 || dy.abs() < line && dx.abs() < h * 0.05 {
            return grey(1.0);
        }
        match v {
            v if v < 0.68 => bars[((u * 7.0) as usize).min(6)],
            // Dégradé continu : montre les marches d'un écran en 8 bits ou moins.
            v if v < 0.78 => grey(u),
            // Noir, noir à peine plus clair, gris et blanc pour régler la lumière.
            _ => match u {
                u if u < 0.40 => grey(0.0),
                u if u < 0.45 => grey(0.02),
                u if u < 0.50 => grey(0.0),
                u if u < 0.55 => grey(0.04),
                u if u < 0.60 => grey(0.0),
                u if u < 0.80 => grey(0.5),
                _ => grey(1.0),
            },
        }
    };
    let data = inner.data_mut(0);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let c = color(x as f32 + 0.5, y as f32 + 0.5);
            let at = y * stride + x * 4;
            for (n, v) in c.into_iter().enumerate() {
                data[at + n] = (v * 255.0).round() as u8;
            }
            data[at + 3] = 255;
        }
    }
    inner.set_color_range(color::Range::JPEG);
    VideoFrame(Pixels::Ours { inner, layout: PixelLayout::Rgba })
}
