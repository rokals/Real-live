//! Décodage par la carte graphique. Toujours facultatif : au moindre refus du
//! pilote, on revient au décodage logiciel.
use ffmpeg_next::{Error, ffi, frame};
use std::ptr;

#[cfg(windows)]
const DEVICE: (ffi::AVHWDeviceType, ffi::AVPixelFormat) =
    (ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA, ffi::AVPixelFormat::AV_PIX_FMT_D3D11);
#[cfg(target_os = "macos")]
const DEVICE: (ffi::AVHWDeviceType, ffi::AVPixelFormat) =
    (ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX, ffi::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX);
#[cfg(not(any(windows, target_os = "macos")))]
const DEVICE: (ffi::AVHWDeviceType, ffi::AVPixelFormat) =
    (ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI, ffi::AVPixelFormat::AV_PIX_FMT_VAAPI);

/// Bibliothèques du système que FFmpeg charge pour parler à la carte.
#[cfg(all(unix, not(target_os = "macos")))]
const LIBRARIES: &[&str] = &["libva.so.2", "libva-drm.so.2", "libva-x11.so.2", "libdrm.so.2", "libX11.so.6"];

/// Le FFmpeg livré arrête tout le processus si l'une d'elles manque, au lieu
/// de renvoyer une erreur : on s'assure donc avant qu'elles sont là.
#[cfg(all(unix, not(target_os = "macos")))]
fn libraries_present() -> bool {
    // SAFETY: bibliothèques système, dont l'initialisation est sans effet de bord.
    match LIBRARIES.iter().find(|l| unsafe { libloading::Library::new(l) }.is_err()) {
        Some(missing) => {
            log::info!("décodage matériel indisponible : {missing} absente");
            false
        }
        None => true,
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn libraries_present() -> bool {
    true
}

/// Prépare un contexte pas encore ouvert. Faux si le matériel ne convient pas.
///
/// # Safety
/// `context` doit être un contexte de décodage valide et pas encore ouvert.
pub(crate) unsafe fn attach(context: *mut ffi::AVCodecContext) -> bool {
    unsafe {
        let codec = ffi::avcodec_find_decoder((*context).codec_id);
        if codec.is_null() || !supported(codec) || !libraries_present() {
            return false;
        }
        let mut device = ptr::null_mut();
        let r = ffi::av_hwdevice_ctx_create(&mut device, DEVICE.0, ptr::null(), ptr::null_mut(), 0);
        if r < 0 {
            log::info!("décodage matériel indisponible : {}", Error::from(r));
            return false;
        }
        // Le contexte devient propriétaire de la référence et la libérera.
        (*context).hw_device_ctx = device;
        (*context).get_format = Some(choose);
        true
    }
}

unsafe fn supported(codec: *const ffi::AVCodec) -> bool {
    (0..).map(|i| unsafe { ffi::avcodec_get_hw_config(codec, i) }).take_while(|c| !c.is_null()).any(
        |c| unsafe {
            (*c).device_type == DEVICE.0
                && (*c).methods & ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32 != 0
        },
    )
}

/// Appelé par FFmpeg quand il connaît les formats possibles pour ce fichier.
unsafe extern "C" fn choose(
    context: *mut ffi::AVCodecContext,
    formats: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    unsafe {
        let mut f = formats;
        while *f != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            if *f == DEVICE.1 {
                return *f;
            }
            f = f.add(1);
        }
        ffi::avcodec_default_get_format(context, formats)
    }
}

/// Ramène en mémoire centrale une image restée sur la carte graphique.
pub(crate) fn fetch(source: frame::Video) -> Result<frame::Video, Error> {
    // SAFETY: les deux images sont valides ; FFmpeg alloue la destination.
    unsafe {
        if (*source.as_ptr()).hw_frames_ctx.is_null() {
            return Ok(source);
        }
        let mut out = frame::Video::empty();
        let r = ffi::av_hwframe_transfer_data(out.as_mut_ptr(), source.as_ptr(), 0);
        if r < 0 {
            return Err(Error::from(r));
        }
        let r = ffi::av_frame_copy_props(out.as_mut_ptr(), source.as_ptr());
        if r < 0 { Err(Error::from(r)) } else { Ok(out) }
    }
}
