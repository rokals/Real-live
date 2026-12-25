use crate::frame::{VideoFrame, matrix};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{Error, color, ffi, frame};
use rl_gpu::Matrix;

/// Ramène les formats rares (10 bits, alpha YUV, RVB…) à un format du GPU.
#[derive(Default)]
pub(crate) struct Converter {
    scaler: Option<(Key, scaling::Context)>,
}

type Key = (Pixel, u32, u32, Matrix, bool);

fn target(format: Pixel) -> Pixel {
    let Some(d) = format.descriptor() else { return Pixel::YUV420P };
    // SAFETY: descripteur statique de FFmpeg.
    let flags = unsafe { (*d.as_ptr()).flags };
    let has = |flag: i32| flags & flag as u64 != 0;
    if has(ffi::AV_PIX_FMT_FLAG_ALPHA) || has(ffi::AV_PIX_FMT_FLAG_RGB) || has(ffi::AV_PIX_FMT_FLAG_PAL) {
        return Pixel::RGBA;
    }
    match (d.log2_chroma_w(), d.log2_chroma_h()) {
        (0, 0) if d.nb_components() >= 3 => Pixel::YUV444P,
        (1, 0) => Pixel::YUV422P,
        _ => Pixel::YUV420P,
    }
}

impl Converter {
    pub fn run(&mut self, source: frame::Video) -> Result<VideoFrame, Error> {
        let source = match VideoFrame::wrap(source) {
            Ok(done) => return Ok(done),
            Err(source) => source,
        };
        let (format, w, h) = (source.format(), source.width(), source.height());
        let matrix = matrix(source.color_space(), w, h);
        let full = source.color_range() == color::Range::JPEG;
        let key = (format, w, h, matrix, full);
        if self.scaler.as_ref().is_none_or(|s| s.0 != key) {
            let to = target(format);
            log::info!("conversion {format:?} → {to:?} en {w}x{h}");
            let mut ctx = scaling::Context::get(format, w, h, to, w, h, scaling::Flags::POINT)?;
            // Entre deux YUV, la plage est conservée ; vers RVB, elle est étendue.
            let out_full = full || to == Pixel::RGBA;
            let cs = match matrix {
                Matrix::Bt601 => ffi::SWS_CS_ITU601,
                Matrix::Bt709 => ffi::SWS_CS_ITU709,
                Matrix::Bt2020 => ffi::SWS_CS_BT2020,
            };
            // SAFETY: contexte valide, table statique de FFmpeg.
            unsafe {
                let table = ffi::sws_getCoefficients(cs as _);
                ffi::sws_setColorspaceDetails(
                    ctx.as_mut_ptr(),
                    table,
                    full as i32,
                    table,
                    out_full as i32,
                    0,
                    1 << 16,
                    1 << 16,
                );
            }
            self.scaler = Some((key, ctx));
        }
        let mut out = frame::Video::empty();
        self.scaler.as_mut().unwrap().1.run(&source, &mut out)?;
        out.set_color_space(source.color_space());
        out.set_color_range(source.color_range());
        VideoFrame::wrap(out).map_err(|_| Error::InvalidData)
    }
}
