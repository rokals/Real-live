//! Ce que se disent le logiciel et un processus de lecture, par leurs tuyaux.
use crate::capture::{CaptureDevice, CaptureMode, CaptureSpec};
use crate::encode::Encoder;
use crate::live::Signal;
use crate::output::Destination;
use crate::player::{MediaInfo, Range};
use rl_audio::Frame;
use rl_gpu::{Matrix, PixelLayout};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};
use std::path::PathBuf;

/// Les deux côtés doivent être de la même version : après une mise à jour, le
/// fichier du programme change alors que l'ancien tourne encore.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Job {
    File { path: PathBuf, hardware: bool },
    Capture(CaptureSpec),
    Ask(Question),
}

/// Question ponctuelle à un pilote ou à un fichier.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Question {
    Measure { path: PathBuf, range: Range },
    Devices,
    Modes(CaptureDevice),
    Destinations,
    Encoders,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Answer {
    Progress(f64),
    Measure(Result<Option<(f32, f32)>, String>),
    Devices(Vec<CaptureDevice>),
    Modes(Vec<CaptureMode>),
    Destinations(Vec<Destination>),
    Encoders { found: Vec<Encoder>, outdated: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Wanted {
    pub generation: u64,
    pub seek_to: f64,
    pub range: Range,
    pub reduce: u32,
    pub looping: bool,
}

/// Où poser une image.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Place {
    pub id: u32,
    pub name: String,
    pub bytes: usize,
}

/// Comment lire l'image posée.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Shape {
    pub width: u32,
    pub height: u32,
    pub layout: PixelLayout,
    pub matrix: Matrix,
    pub full_range: bool,
}

/// Du logiciel vers le processus de lecture.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Order {
    Start(Box<Job>),
    Picture(Wanted),
    Sound(Wanted),
    /// Réponse à `News::Room` ; rien si l'image n'intéresse plus personne.
    Place(Option<Place>),
    /// Réponse à `News::SoundRoom`.
    SoundPlace,
    /// Place pour une image à venir d'une source en direct.
    Grant(Place),
    Forget(u32),
    Tally(bool, bool),
}

/// Du processus de lecture vers le logiciel.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum News {
    Hello(String),
    Log(u8, String),
    /// `opened` : l'ouverture vient de réussir ; sinon simple correction.
    Info {
        info: MediaInfo,
        opened: bool,
    },
    Failed(String),
    /// Demande une place pour une image de cette taille.
    Room {
        bytes: usize,
        generation: u64,
    },
    Picture {
        place: u32,
        shape: Shape,
        generation: u64,
        time: f64,
        start: f64,
        end: f64,
    },
    End {
        generation: u64,
    },
    SoundPresent,
    SoundRoom {
        generation: u64,
    },
    /// Suivi des échantillons.
    Sound {
        generation: u64,
        time: f64,
    },
    SoundEnd {
        generation: u64,
        at: f64,
    },
    Signal(Signal),
    /// Taille des images à venir d'une source en direct.
    Need {
        bytes: usize,
    },
    Live {
        place: u32,
        shape: Shape,
        aspect: f32,
        interlaced: bool,
    },
    OnlyChanges,
    OnlySound,
    /// Suivi des échantillons.
    Heard {
        rate: u32,
    },
    Answer(Answer),
    /// Travail fini : la sortie qui suit n'est pas une panne.
    Done,
}

/// Longueurs du message et des échantillons, puis les deux.
pub(crate) fn send(out: &mut impl Write, message: &impl Serialize, sound: &[Frame]) -> io::Result<()> {
    let mut bytes = vec![0; 8];
    bytes = postcard::to_extend(message, bytes).map_err(io::Error::other)?;
    let length = bytes.len() as u32 - 8;
    bytes[..4].copy_from_slice(&length.to_le_bytes());
    bytes[4..8].copy_from_slice(&(sound.len() as u32).to_le_bytes());
    bytes.extend(sound.iter().flatten().flat_map(|s| s.to_le_bytes()));
    out.write_all(&bytes)?;
    out.flush()
}

pub(crate) fn receive<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<(T, Vec<Frame>)> {
    let mut head = [0; 8];
    from.read_exact(&mut head)?;
    let [a, b, c, d, e, f, g, h] = head;
    let (length, count) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes([e, f, g, h]));
    // Un processus abîmé peut envoyer n'importe quoi : on ne le croit pas sur parole.
    if length > 1 << 24 || count > 1 << 22 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut bytes = vec![0; length as usize];
    from.read_exact(&mut bytes)?;
    let message = postcard::from_bytes(&bytes).map_err(io::Error::other)?;
    let mut raw = vec![0; count as usize * 8];
    from.read_exact(&mut raw)?;
    let value = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let sound = raw.as_chunks::<8>().0.iter().map(|b| [value(&b[..4]), value(&b[4..])]).collect();
    Ok((message, sound))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_the_pipe() {
        let mut pipe = Vec::new();
        let range = Range { start: 1.0, end: f64::INFINITY };
        let wanted = Wanted { generation: 3, seek_to: 0.5, range, reduce: 2, looping: true };
        send(&mut pipe, &Order::Picture(wanted), &[]).unwrap();
        send(&mut pipe, &News::Heard { rate: 48_000 }, &[[0.5, -1.0], [0.0, 1.0]]).unwrap();
        let mut from = pipe.as_slice();
        let (order, sound) = receive::<Order>(&mut from).unwrap();
        assert!(matches!(order, Order::Picture(w) if w == wanted) && sound.is_empty());
        let (news, sound) = receive::<News>(&mut from).unwrap();
        assert!(matches!(news, News::Heard { rate: 48_000 }));
        assert_eq!(sound, [[0.5, -1.0], [0.0, 1.0]]);
        // Fin du tuyau, puis charabia.
        assert!(receive::<News>(&mut from).is_err());
        assert!(receive::<News>(&mut [255u8; 64].as_slice()).is_err());
    }
}
