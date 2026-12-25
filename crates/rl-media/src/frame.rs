use ffmpeg_next::format::Pixel;
use ffmpeg_next::{color, frame};
use rl_gpu::{Matrix, PixelLayout, Plane, VideoImage};

/// Image décodée. Elle garde le tampon de FFmpeg tel quel : aucune copie en RAM
/// entre le décodeur et la carte graphique.
pub struct VideoFrame {
    inner: frame::Video,
    layout: PixelLayout,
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
            Some(layout) if upright => Ok(Self { inner, layout }),
            _ => Err(inner),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.inner.width(), self.inner.height())
    }

    /// Octets occupés en mémoire centrale.
    pub fn bytes(&self) -> usize {
        self.rows()
            .into_iter()
            .flatten()
            .map(|(_, rows)| rows)
            .zip(0..)
            .map(|(rows, i)| self.inner.stride(i) * rows as usize)
            .sum()
    }

    /// (octets utiles par ligne, nombre de lignes) de chaque plan.
    fn rows(&self) -> [Option<(u32, u32)>; 3] {
        let (w, h) = self.size();
        match self.layout {
            PixelLayout::Planar { sx, sy } => {
                let c = Some((w.div_ceil(1 << sx), h.div_ceil(1 << sy)));
                [Some((w, h)), c, c]
            }
            PixelLayout::Nv12 => [Some((w, h)), Some((w.div_ceil(2) * 2, h.div_ceil(2))), None],
            PixelLayout::Rgba => [Some((w * 4, h)), None, None],
        }
    }

    pub fn image(&self) -> VideoImage<'_> {
        let (width, height) = self.size();
        let rows = self.rows();
        let planes = std::array::from_fn(|i| {
            rows[i].map(|(row, count)| {
                let stride = self.inner.stride(i);
                let len = stride * (count as usize - 1) + row as usize;
                // SAFETY: FFmpeg garantit `count` lignes de `stride` octets, la
                // dernière contenant au moins `row` octets. Le tampon vit
                // autant que `self`.
                let data = unsafe { std::slice::from_raw_parts((*self.inner.as_ptr()).data[i], len) };
                Plane { data, stride: stride as u32 }
            })
        });
        let full_range = self.inner.color_range() == color::Range::JPEG
            || matches!(self.inner.format(), Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ444P);
        VideoImage {
            width,
            height,
            layout: self.layout,
            planes,
            matrix: matrix(self.inner.color_space(), width, height),
            full_range,
        }
    }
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
