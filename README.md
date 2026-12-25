# Real-Live

Mixeur vidéo pour le direct, en Rust. Windows et Linux, macOS à venir.

**En développement : à ne pas utiliser sur un vrai show avant la 1.0.**

[Télécharger la dernière version](https://github.com/rokals/real-live/releases/latest) ·
[Roadmap](ROADMAP.md) · [Journal des versions](CHANGELOG.md)

Dézippe l'archive où tu veux (un dossier modifiable, pas `Program Files`) et
lance `real-live`. Les versions suivantes s'installent depuis le logiciel.

## Organisation

| Dossier | Rôle |
|---|---|
| `crates/rl-core` | Temps, budget mémoire, statistiques |
| `crates/rl-gpu` | Compositeur (wgpu) |
| `crates/rl-engine` | Moteur temps réel : entrées, programme |
| `crates/rl-update` | Mise à jour depuis GitHub |
| `app` | Interface (egui) |

## Compiler

```sh
cargo run --release
cargo test --workspace
```

## Publier une version

Changer `version` dans `Cargo.toml`, ajouter la section dans `CHANGELOG.md`,
pousser sur `main` : la release se construit et se publie toute seule.

Projet développé avec l'aide de Claude (Anthropic).
