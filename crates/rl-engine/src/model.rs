//! Ce que l'on peut régler, et donc enregistrer dans un projet.
use crate::timer::Timer;
use rl_audio::{Effects, Limiter};
use rl_gpu as gpu;
use rl_media::CaptureSpec;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InputId(pub u32);

/// Ce que l'on ajoute comme entrée.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SourceSpec {
    Bars,
    Color([u8; 3]),
    File(PathBuf),
    /// Carte d'acquisition, webcam…
    Capture(CaptureSpec),
    /// Fichiers à la suite : playlist ou diaporama.
    List(Playlist),
    /// Fond noir destiné à recevoir des calques.
    Scene,
    /// Mire fixe, pour régler un écran.
    TestCard,
    /// Décompte, chronomètre, compte à rebours vers une heure, horloge.
    Timer(Box<Timer>),
}

impl SourceSpec {
    /// Fichiers dont dépend cette source.
    pub fn files(&self) -> &[PathBuf] {
        match self {
            Self::File(f) => std::slice::from_ref(f),
            Self::List(l) => &l.files,
            _ => &[],
        }
    }

    pub fn files_mut(&mut self) -> &mut [PathBuf] {
        match self {
            Self::File(f) => std::slice::from_mut(f),
            Self::List(l) => &mut l.files,
            _ => &mut [],
        }
    }
}

/// Que faire quand un fichier arrive au bout, à l'antenne et sans boucle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AtEnd {
    /// La dernière image reste.
    #[default]
    Hold,
    /// Retour à la première image, à l'arrêt.
    Rewind,
    /// La réal enchaîne sur son aperçu, avec sa transition.
    Next,
}

/// Lecture d'une entrée.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playback {
    /// Morceau joué, en secondes ; une fin à zéro veut dire « jusqu'au bout ».
    pub start: f64,
    pub end: f64,
    /// Démarre en arrivant à l'antenne.
    pub auto: bool,
    /// Revient au départ en quittant l'antenne, au lieu de rester en pause.
    pub rewind: bool,
    pub at_end: AtEnd,
    /// Définition divisée par 1, 2 ou 4.
    pub reduce: u32,
    /// Retard de l'image, pour l'accorder à un son en retard.
    pub delay_ms: f32,
}

/// Au-delà, les images retenues occuperaient trop de mémoire.
pub const MAX_PICTURE_DELAY_MS: f32 = 1000.0;

impl Default for Playback {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 0.0,
            auto: true,
            rewind: false,
            at_end: AtEnd::Hold,
            reduce: 1,
            delay_ms: 0.0,
        }
    }
}

/// Tranche de console.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Strip {
    pub gain_db: f32,
    pub mute: bool,
    /// Le son s'entend quand l'image est à l'antenne, et suit ses fondus.
    pub follow: bool,
    /// Programmes où il s'entend en permanence, s'il ne suit pas l'image.
    pub sends: [bool; MIXES],
    pub effects: Effects,
}

impl Default for Strip {
    fn default() -> Self {
        Self { gain_db: 0.0, mute: false, follow: true, sends: [true; MIXES], effects: Effects::default() }
    }
}

impl Strip {
    /// Master : un limiteur veille d'office, car plusieurs sources ensemble saturent vite.
    pub fn master() -> Self {
        let limiter = Limiter { on: true, ..Default::default() };
        Self { effects: Effects { limiter, ..Default::default() }, ..Default::default() }
    }
}

/// Ce que l'on écoute sur une carte son.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Listen {
    Program(usize),
    /// Les entrées en solo ; sans aucune, le programme 1.
    Monitor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerConfig {
    /// Carte son ; absente, celle choisie dans le système.
    pub device: Option<String>,
    pub from: Listen,
}

/// Nombre de réals indépendantes.
pub const MIXES: usize = 2;

/// Ce que montre une sortie.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Route {
    Program(usize),
    Preview(usize),
    /// Une entrée en permanence, quoi que fassent les programmes.
    Input(InputId),
    /// Une entrée telle qu'elle arrive, image et son : ni recadrage, ni couleurs,
    /// ni calques, ni volume. Une composition, elle, n'a que ses calques.
    Clean(InputId),
    Black,
}

impl Route {
    pub fn input(self) -> Option<InputId> {
        match self {
            Self::Input(id) | Self::Clean(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    pub files: Vec<PathBuf>,
    /// Temps d'affichage de chaque image fixe.
    pub image_ms: u32,
    /// Fondu d'un fichier au suivant ; 0 pour une coupe.
    pub fade_ms: u32,
}

impl Default for Playlist {
    fn default() -> Self {
        Self { files: Vec::new(), image_ms: 5000, fade_ms: 1000 }
    }
}

/// Position d'une image dans la sortie. Les longueurs sont en fraction.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    /// Centre de l'image.
    pub x: f32,
    pub y: f32,
    /// 1 = la plus grande taille qui tient en entier.
    pub scale: f32,
    /// Part retirée à gauche, en haut, à droite, en bas.
    pub crop: [f32; 4],
    pub opacity: f32,
    /// Épaisseur du cadre et rayon des coins, en fraction de la hauteur de sortie.
    pub border: f32,
    pub border_color: [u8; 3],
    pub radius: f32,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            x: 0.5,
            y: 0.5,
            scale: 1.0,
            crop: [0.0; 4],
            opacity: 1.0,
            border: 0.0,
            border_color: [255; 3],
            radius: 0.0,
        }
    }
}

impl Placement {
    pub fn at(x: f32, y: f32, scale: f32) -> Self {
        Self { x, y, scale, ..Default::default() }
    }

    /// (rectangle dans la sortie, zone lue) pour une image au rapport `source`.
    pub fn resolve(&self, source: f32, output: f32) -> (gpu::Rect, gpu::Rect) {
        let full = gpu::fit(source, output);
        let (w, h) = (full.w * self.scale, full.h * self.scale);
        let [l, t, r, b] = self.crop.map(|c| c.clamp(0.0, 1.0));
        let (cw, ch) = ((1.0 - l - r).max(0.0), (1.0 - t - b).max(0.0));
        let rect =
            gpu::Rect { x: self.x - w / 2.0 + l * w, y: self.y - h / 2.0 + t * h, w: cw * w, h: ch * h };
        (rect, gpu::Rect { x: l, y: t, w: cw, h: ch })
    }

    pub(crate) fn draw<'a>(&self, fill: gpu::Fill<'a>, source: f32, output: f32) -> gpu::Draw<'a> {
        let (rect, crop) = self.resolve(source, output);
        gpu::Draw {
            crop,
            opacity: self.opacity,
            frame: gpu::Frame { width: self.border, color: self.border_color, radius: self.radius },
            ..gpu::Draw::new(fill, rect)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Adjust {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
    pub hue: f32,
}

impl Default for Adjust {
    fn default() -> Self {
        Self { brightness: 0.0, contrast: 1.0, saturation: 1.0, gamma: 1.0, hue: 0.0 }
    }
}

impl Adjust {
    pub(crate) fn gpu(self) -> gpu::Adjust {
        let Self { brightness, contrast, saturation, gamma, hue } = self;
        gpu::Adjust { brightness, contrast, saturation, gamma, hue }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyMode {
    #[default]
    Off,
    Chroma,
    Luma,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Key {
    pub mode: KeyMode,
    pub color: [u8; 3],
    pub tolerance: f32,
    pub softness: f32,
    pub spill: f32,
}

impl Default for Key {
    fn default() -> Self {
        Self { mode: KeyMode::Off, color: [0, 177, 64], tolerance: 0.12, softness: 0.08, spill: 0.8 }
    }
}

impl Key {
    pub(crate) fn gpu(self) -> gpu::Key {
        let Self { mode, color, tolerance, softness, spill } = self;
        match mode {
            KeyMode::Off => gpu::Key::Off,
            KeyMode::Chroma => gpu::Key::Chroma { color, tolerance, softness, spill },
            KeyMode::Luma => gpu::Key::Luma { tolerance, softness },
        }
    }
}

/// Une autre entrée posée par-dessus. Elle garde son incrustation et ses
/// couleurs, mais prend la position donnée ici ; ses propres calques sont ignorés.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub source: InputId,
    #[serde(default)]
    pub placement: Placement,
    #[serde(default = "yes")]
    pub visible: bool,
}

fn yes() -> bool {
    true
}

/// Réglages d'une entrée.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputConfig {
    pub placement: Placement,
    pub adjust: Adjust,
    pub key: Key,
    /// Du fond vers l'avant.
    pub layers: Vec<Layer>,
    pub sound: Strip,
    pub playback: Playback,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    #[default]
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionKind {
    #[default]
    Fade,
    /// La nouvelle image recouvre l'ancienne, bord net.
    Wipe,
    /// La nouvelle image pousse l'ancienne dehors.
    Push,
    Zoom,
    /// Vidéo avec alpha jouée par-dessus, la coupe se cachant derrière.
    Stinger,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TransitionConfig {
    pub kind: TransitionKind,
    /// Sens du mouvement, pour les volets et la poussée.
    pub direction: Direction,
    pub duration_ms: u32,
    pub stinger: Option<InputId>,
    /// Instant de la coupe dans le stinger.
    pub stinger_cut_ms: u32,
}

impl Default for TransitionConfig {
    fn default() -> Self {
        Self {
            kind: TransitionKind::Fade,
            direction: Direction::Left,
            duration_ms: 500,
            stinger: None,
            stinger_cut_ms: 500,
        }
    }
}

pub const OVERLAYS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayConfig {
    pub source: Option<InputId>,
    pub placement: Placement,
    pub fade_ms: u32,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self { source: None, placement: Placement::default(), fade_ms: 300 }
    }
}
