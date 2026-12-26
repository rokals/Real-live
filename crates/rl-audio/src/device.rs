//! Cartes son, par l'interface normale de chaque système.
use crate::{Bridge, Frame, RATE, SILENCE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Avance gardée côté carte son : les blocs du moteur ont une image de long.
const AHEAD: f64 = 0.012;
const RETRY: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

pub(crate) fn describe(d: &cpal::Device) -> Option<Device> {
    let name = d.description().map(|d| d.name().to_string()).unwrap_or_else(|_| d.to_string());
    Some(Device { id: d.id().ok()?.to_string(), name })
}

/// ALSA mêle aux cartes ses convertisseurs internes, que personne ne veut choisir.
pub(crate) fn is_card(d: &Device) -> bool {
    match d.id.strip_prefix("alsa:") {
        Some(name) => ["hw:", "pulse", "pipewire", "jack"].iter().any(|k| name.starts_with(k)),
        None => true,
    }
}

/// Cartes de sortie. Peut prendre un instant : hors de l'interface.
pub fn speakers() -> Vec<Device> {
    match cpal::default_host().output_devices() {
        Ok(list) => list.filter_map(|d| describe(&d)).filter(is_card).collect(),
        Err(e) => {
            log::warn!("cartes son : {e}");
            Vec::new()
        }
    }
}

pub(crate) fn find(id: &str) -> Option<cpal::Device> {
    cpal::default_host().device_by_id(&id.parse().ok()?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeakerState {
    Opening,
    Playing(String),
    Failed(String),
}

/// Une sortie son ouverte, qui se rouvre d'elle-même si la carte disparaît.
pub struct Speaker {
    bridge: Bridge,
    state: Arc<Mutex<SpeakerState>>,
    /// Le lâcher arrête le fil.
    _stop: Sender<()>,
}

impl Speaker {
    /// Sans carte désignée, celle que l'utilisateur a choisie dans son système.
    pub fn open(id: Option<String>) -> Self {
        let bridge = Bridge::new(AHEAD);
        let state = Arc::new(Mutex::new(SpeakerState::Opening));
        let (stop, stopped) = channel::<()>();
        let (b, s) = (bridge.clone(), state.clone());
        let run = move || {
            loop {
                let lost = Arc::new(AtomicBool::new(false));
                let stream = play(id.as_deref(), &b, &lost);
                let wait = if stream.is_ok() { Duration::from_millis(200) } else { RETRY };
                let now = match &stream {
                    Ok((_, name)) => SpeakerState::Playing(name.clone()),
                    Err(e) => SpeakerState::Failed(e.clone()),
                };
                let mut shared = s.lock().unwrap();
                if *shared != now {
                    log::info!("sortie son : {now:?}");
                    *shared = now;
                }
                drop(shared);
                loop {
                    use std::sync::mpsc::RecvTimeoutError::Timeout;
                    if stopped.recv_timeout(wait) != Err(Timeout) {
                        return;
                    }
                    if stream.is_err() || lost.load(Relaxed) {
                        break;
                    }
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("sortie son".into()).spawn(run) {
            *state.lock().unwrap() = SpeakerState::Failed(e.to_string());
        }
        Self { bridge, state, _stop: stop }
    }

    pub fn push(&self, block: &[Frame]) {
        self.bridge.push(block);
    }

    pub fn state(&self) -> SpeakerState {
        self.state.lock().unwrap().clone()
    }

    pub fn cuts(&self) -> u64 {
        self.bridge.cuts()
    }
}

/// Une erreur sans gravité ne vaut pas de tout rouvrir.
pub(crate) fn on_error(lost: &Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    let lost = lost.clone();
    move |e| match e.kind() {
        ErrorKind::Xrun => log::debug!("carte son : {e}"),
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => log::info!("carte son : {e}"),
        _ => {
            log::warn!("carte son : {e}");
            lost.store(true, Relaxed);
        }
    }
}

fn play(id: Option<&str>, bridge: &Bridge, lost: &Arc<AtomicBool>) -> Result<(cpal::Stream, String), String> {
    let device = match id {
        Some(id) => find(id),
        None => cpal::default_host().default_output_device(),
    };
    let device = device.ok_or("carte son absente")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    bridge.set_rates(RATE, config.sample_rate);
    let stream = match format {
        SampleFormat::F32 => output::<f32>(&device, config, bridge, lost),
        SampleFormat::I16 => output::<i16>(&device, config, bridge, lost),
        SampleFormat::I32 => output::<i32>(&device, config, bridge, lost),
        SampleFormat::I24 => output::<cpal::I24>(&device, config, bridge, lost),
        SampleFormat::U8 => output::<u8>(&device, config, bridge, lost),
        f => return Err(format!("format {f} non pris en charge")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, describe(&device).map(|d| d.name).unwrap_or_default()))
}

fn output<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    bridge: &Bridge,
    lost: &Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = config.channels as usize;
    let bridge = bridge.clone();
    let mut block: Vec<Frame> = Vec::new();
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            block.resize(data.len() / channels, SILENCE);
            bridge.pull(&mut block);
            for (out, f) in data.chunks_mut(channels).zip(&block) {
                let f = f.map(|v| v.clamp(-1.0, 1.0));
                for (c, o) in out.iter_mut().enumerate() {
                    *o = T::from_sample(match (channels, c) {
                        (1, _) => (f[0] + f[1]) / 2.0,
                        (_, 0 | 1) => f[c],
                        // Une sortie 5.1 ou une console n'a le son que sur ses deux premières voies.
                        _ => 0.0,
                    });
                }
            }
        },
        on_error(lost),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_cards_are_offered() {
        let ok = |id: &str| is_card(&Device { id: id.into(), name: String::new() });
        assert!(ok("alsa:hw:CARD=PCH,DEV=0") && ok("alsa:pulse") && ok("wasapi:{0.0.0}"));
        assert!(!ok("alsa:lavrate") && !ok("alsa:null") && !ok("alsa:upmix"));
    }
}
