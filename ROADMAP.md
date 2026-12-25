# Roadmap de Real-Live

Une phase = un `0.X`. Une version = un incrément testable, publié automatiquement.
On ne passe à la phase suivante qu'après tes essais sur du vrai matériel.

Règles valables pour toutes les versions :

- le moteur tourne sur son propre fil : l'interface ne peut jamais ralentir l'antenne ;
- la RAM est plafonnée et mesurée, pas « optimisée plus tard » ;
- toute couleur ou mesure d'interface passe par `app/src/theme.rs` ;
- Windows est la cible validée en premier, Linux suit, macOS doit au moins compiler.

## Phase 1 — Moteur (0.1.x)

- [x] **0.1.0** Horloge sans dérive, compositeur GPU, mire et couleurs, coupe franche, releases et mise à jour intégrée
- [x] **0.1.1** Lecture de vidéos (FFmpeg) : lecture, pause, boucle, déplacement, glisser-déposer
- [x] **0.1.2** Budget mémoire réglable, décodage matériel, panneau de mesures
- [x] **0.1.3** Archive Windows autonome
- [x] **0.1.4** Image, vidéo et son traités séparément

## Phase 2 — Mixage (0.2.x)

- [x] **0.2.0** Aperçu / programme, coupe et fondu, barre de transition
- [x] **0.2.1** Transitions : volets, glissement, zoom, stinger vidéo avec alpha
- [x] **0.2.2** Calques et PiP : position, taille, recadrage, bordure, opacité
- [x] **0.2.3** Incrustations (canaux d'overlay) au-dessus du programme
- [x] **0.2.4** Chroma key et luma key, corrections de couleur
- [x] **0.2.5** Multiview configurable, sauvegarde et ouverture de projets

## Phase 3 — Entrées (0.3.x)

- [x] **0.3.0** Cartes d'acquisition USB et webcams (DirectShow, V4L2), désentrelacement, reprise après débranchement
- [x] **0.3.1** Blackmagic DeckLink en accès direct
- [ ] **0.3.2** AJA en accès direct
- [ ] **0.3.3** NDI en réception : découverte sur le réseau, alpha, tally
- [ ] **0.3.4** Diaporamas, playlists
- [ ] **0.3.5** Capture d'écran et de fenêtre
- [ ] **0.3.6** Flux réseau : SRT, RTMP, RTSP
- [ ] **0.3.7** Page web comme source

## Phase 4 — Audio (0.4.x)

- [ ] **0.4.0** Moteur audio, son des vidéos, synchro image/son, vumètres
- [ ] **0.4.1** Entrées son (cartes, ASIO sous Windows)
- [ ] **0.4.2** Bus et masters, solo, mute, son suivant l'image
- [ ] **0.4.3** Égaliseur, compresseur, porte, limiteur, retard

## Phase 5 — Sorties (0.5.x)

- [ ] **0.5.0** Sorties écran multiples, chacune avec sa source
- [ ] **0.5.1** Enregistrement du programme (encodeurs matériels)
- [ ] **0.5.2** Stream RTMP et SRT, reconnexion automatique
- [ ] **0.5.3** Enregistrement ISO de chaque source, audio et vidéo
- [ ] **0.5.4** Sortie NDI, sortie DeckLink, caméra virtuelle

## Phase 6 — Titrage et direct (0.6.x)

- [ ] **0.6.0** Éditeur de titres, modèles, animations d'entrée et de sortie
- [ ] **0.6.1** Minuteurs, horloges, scores
- [ ] **0.6.2** Titres pilotés par des données (CSV, Google Sheets, JSON)
- [ ] **0.6.3** Ralenti et replay instantané

## Phase 7 — Contrôle (0.7.x)

- [ ] **0.7.0** Raccourcis clavier configurables, macros
- [ ] **0.7.1** API HTTP et WebSocket, tally
- [ ] **0.7.2** Module Bitfocus Companion
- [ ] **0.7.3** MIDI, manettes, caméras PTZ
- [ ] **0.7.4** Pilotage depuis une tablette ou un téléphone

## Phase 8 — Thème (0.8.x)

- [ ] **0.8.0** Identité visuelle, icônes, typographie
- [ ] **0.8.1** Animations, confort en régie sombre
- [ ] **0.8.2** Dispositions d'interface par usage, panneaux déplaçables

## Phase 9 — Stabilisation (0.9.x → 1.0)

- [ ] **0.9.0** Reprise après crash et perte du GPU
- [ ] **0.9.1** Essais longue durée (24 h), fuites, matériel débranché en direct
- [ ] **0.9.2** Mises à jour signées, installeur Windows, paquet macOS
- [ ] **1.0.0** Prêt pour un vrai show

## Hors périmètre pour l'instant

Appels vidéo à distance.

## Points à trancher en route

- **NDI** : le SDK est gratuit mais propriétaire. L'application chargera la
  bibliothèque NDI installée sur la machine plutôt que de la redistribuer ;
  licence à relire avant la 0.3.1.
- **DeckLink et ASIO** : mêmes précautions.
- **H.264 logiciel** : x264 est sous GPL. Le FFmpeg livré est en LGPL, donc
  l'encodage passera par les encodeurs matériels ou OpenH264.
