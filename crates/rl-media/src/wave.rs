//! Fichier WAV pour une source sans image : 24 bits, lisible à tout moment même
//! si la machine s'arrête, et sans limite de taille.
use crate::record::DISK_FULL;
use rl_audio::{Frame, RATE};
use std::fs::File;
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Octets d'un échantillon des deux voies.
const FRAME: u64 = 6;
const HEADER: u64 = 80;
/// Débit, en bits par seconde.
pub const WAVE_BITS: u64 = RATE as u64 * FRAME * 8;

pub struct WaveWriter {
    path: PathBuf,
    file: File,
    frames: u64,
    /// Échantillons annoncés dans l'en-tête.
    told: u64,
    bytes: Vec<u8>,
}

/// Au-delà de 4 Go, le format prévoit une taille sur 64 bits, à une place gardée
/// libre jusque-là.
fn header(frames: u64) -> Vec<u8> {
    let data = frames * FRAME;
    let riff = data + HEADER - 8;
    let large = riff >= u32::MAX as u64;
    let short = |n: u64| if large { u32::MAX } else { n as u32 }.to_le_bytes();
    let mut h = Vec::with_capacity(HEADER as usize);
    h.extend(if large { b"RF64" } else { b"RIFF" });
    h.extend(short(riff));
    h.extend(b"WAVE");
    h.extend(if large { b"ds64" } else { b"JUNK" });
    h.extend(28u32.to_le_bytes());
    let sizes = if large { [riff, data, frames] } else { [0; 3] };
    sizes.iter().for_each(|s| h.extend(s.to_le_bytes()));
    h.extend(0u32.to_le_bytes());
    h.extend(b"fmt ");
    h.extend(16u32.to_le_bytes());
    // PCM, deux voies.
    h.extend(1u16.to_le_bytes());
    h.extend(2u16.to_le_bytes());
    h.extend(RATE.to_le_bytes());
    h.extend((RATE * FRAME as u32).to_le_bytes());
    h.extend((FRAME as u16).to_le_bytes());
    h.extend(24u16.to_le_bytes());
    h.extend(b"data");
    h.extend(short(data));
    h
}

impl WaveWriter {
    pub fn create(path: &Path) -> Result<Self, String> {
        let explain = |e| format!("{} : {e}", path.display());
        let mut file = File::create(path).map_err(explain)?;
        file.write_all(&header(0)).map_err(explain)?;
        Ok(Self { path: path.to_path_buf(), file, frames: 0, told: 0, bytes: Vec::new() })
    }

    pub fn seconds(&self) -> f64 {
        self.frames as f64 / RATE as f64
    }

    pub fn bytes(&self) -> u64 {
        HEADER + self.frames * FRAME
    }

    pub fn push(&mut self, sound: &[Frame]) -> Result<(), String> {
        self.bytes.clear();
        for v in sound.iter().flatten() {
            let v = (v.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
            self.bytes.extend_from_slice(&v.to_le_bytes()[..3]);
        }
        let bytes = std::mem::take(&mut self.bytes);
        let written = self.file.write_all(&bytes);
        self.bytes = bytes;
        written.map_err(|e| self.explain(e))?;
        self.frames += sound.len() as u64;
        if self.frames - self.told >= RATE as u64 {
            self.tell().map_err(|e| self.explain(e))?;
        }
        Ok(())
    }

    fn tell(&mut self) -> std::io::Result<()> {
        self.told = self.frames;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header(self.frames))?;
        self.file.seek(SeekFrom::Start(self.bytes()))?;
        Ok(())
    }

    fn explain(&self, e: std::io::Error) -> String {
        match e.kind() {
            ErrorKind::StorageFull => DISK_FULL.into(),
            _ => format!("{} : {e}", self.path.display()),
        }
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.tell().map_err(|e| self.explain(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_right_on_both_sides_of_four_gigabytes() {
        let h = header(48_000);
        assert_eq!(h.len() as u64, HEADER);
        assert_eq!((&h[..4], &h[12..16]), (&b"RIFF"[..], &b"JUNK"[..]));
        assert_eq!(h[76..80], 288_000u32.to_le_bytes());
        let h = header(1 << 30);
        assert_eq!((&h[..4], &h[12..16]), (&b"RF64"[..], &b"ds64"[..]));
        assert_eq!(h[28..36], (6u64 << 30).to_le_bytes());
        assert_eq!(h[36..44], (1u64 << 30).to_le_bytes());
        assert_eq!(h[76..80], [255; 4]);
    }

    #[test]
    fn a_file_never_closed_is_still_readable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("micro.wav");
        let mut w = WaveWriter::create(&path).unwrap();
        for _ in 0..125 {
            w.push(&[[0.5, -0.5]; 960]).unwrap();
        }
        // Coupure nette : l'en-tête date d'au plus une seconde.
        drop(w);
        let b = std::fs::read(&path).unwrap();
        assert_eq!(b.len() as u64, HEADER + 120_000 * FRAME);
        assert_eq!(b[76..80], (96_000u32 * 6).to_le_bytes());
        assert_eq!(b[80..86], [0, 0, 0x40, 0, 0, 0xC0]);
    }
}
