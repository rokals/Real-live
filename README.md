# Real-Live

Mixeur vidéo pour le direct, en Rust. Windows et Linux, macOS à venir.

**En développement : à ne pas utiliser sur un vrai show avant la 1.0.**

[Télécharger la dernière version](https://github.com/rokals/real-live/releases/latest) ·
[Roadmap](ROADMAP.md) · [Journal des versions](CHANGELOG.md)

Dézippe l'archive où tu veux (un dossier modifiable, pas `Program Files`) et
lance `real-live`. Les versions suivantes s'installent depuis le logiciel.

## Raccourcis

| Touche | Action |
|---|---|
| 1 à 9 | Entrée en aperçu |
| Espace | Coupe |
| Entrée | Transition |
| F1 à F4 | Incrustations |
| R | Passer d'une réal à l'autre |
| Ctrl+S, Ctrl+O, Ctrl+N | Enregistrer, ouvrir, nouveau |
| F11 ou double-clic (multiview) | Plein écran |

## Organisation

| Dossier | Rôle |
|---|---|
| `crates/rl-core` | Temps, budget mémoire, statistiques |
| `crates/rl-gpu` | Compositeur (wgpu) |
| `crates/rl-media` | Décodage vidéo (FFmpeg) |
| `crates/rl-engine` | Moteur temps réel : entrées, programme |
| `crates/rl-update` | Mise à jour depuis GitHub |
| `app` | Interface (egui) |
| `vendor` | Bibliothèque corrigée en attendant une version officielle |

## Compiler

Il faut les bibliothèques de développement de FFmpeg 6.1 ou plus : paquets
`libav*-dev` sous Linux, `brew install ffmpeg` sous macOS, ou une archive
[BtbN « shared »](https://github.com/BtbN/FFmpeg-Builds/releases) désignée par
la variable `FFMPEG_DIR` sous Windows.

```sh
cargo run --release
cargo test --workspace
```

## Publier une version

Changer `version` dans `Cargo.toml`, ajouter la section dans `CHANGELOG.md`,
pousser sur `main` : la release se construit et se publie toute seule.

Projet développé avec l'aide de Claude (Anthropic).

Real-Live utilise [FFmpeg](https://ffmpeg.org), sous licence LGPL, en bibliothèques séparées.
Les cartes Blackmagic sont pilotées par le SDK DeckLink (© Blackmagic Design), via le
pilote installé sur la machine. Les cartes AJA utilisent [libajantv2](https://github.com/aja-video/libajantv2) (licence MIT).

Réception et envoi [NDI®](https://ndi.video) avec le runtime installé sur la machine.
NDI® is a registered trademark of Vizrt NDI AB.
