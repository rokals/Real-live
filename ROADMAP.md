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
- [x] **0.3.2** AJA en accès direct
- [x] **0.3.3** NDI en réception : découverte sur le réseau, alpha, tally
- [x] **0.3.4** Capture d'écran et de fenêtre, flux réseau (SRT, RTMP, RTSP, HLS)
- [x] **0.3.5** Diaporamas, playlists
- [x] **0.3.6** Page web comme source

## Phase 4 — Double réal et sorties (0.4.x)

Avant l'audio : le son devra savoir quel programme il suit.

- [x] **0.4.0** Double réal (aperçu, transition, incrustations et noir propres à chacune), trois vues, sorties écran avec leur source : programme, aperçu ou entrée fixe
- [x] **0.4.1** Sorties NDI
- [x] **0.4.2** Sorties DeckLink et AJA, caméra virtuelle

## Phase 5 — Audio et diffusion (0.5.x)

- [x] **0.5.0** Moteur audio, son des vidéos, synchro image/son, vumètres
- [x] **0.5.1** Entrées son (cartes, son de l'ordinateur, son des caméras et des flux)
- [x] **0.5.2** Masters, solo, muet, plusieurs écoutes, son dans les sorties NDI et cartes
- [x] **0.5.3** Égaliseur, compresseur, porte, limiteur, retard
- [x] **0.5.4** Inspecteur des entrées, fenêtre « + Entrée », niveaux en LUFS
- [x] **0.5.5** Enregistrement de chaque programme (encodeurs matériels)
- [x] **0.5.6** Stream RTMP et SRT, reconnexion automatique
- [x] **0.5.7** Le socle : lecture isolée, relance automatique sur le même show, rapports de plantage
- [x] **0.5.8** Enregistrement ISO : chaque source dans son fichier, image et son
- [ ] **0.5.9** Minuteur : décompte, chronomètre, compte à rebours vers une heure

## Phase 6 — Titrage et direct (0.6.x)

- [ ] **0.6.0** Éditeur de titres, modèles, animations d'entrée et de sortie
- [ ] **0.6.1** Scores et horloge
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

- [ ] **0.9.0** Encodage et sorties dans leurs propres processus
- [ ] **0.9.1** Essais longue durée (24 h), fuites, matériel débranché en direct
- [ ] **0.9.2** Mises à jour signées, installeur Windows, paquet macOS
- [ ] **1.0.0** Prêt pour un vrai show

## Hors périmètre pour l'instant

Appels vidéo à distance.

## Points à trancher en route

- **NDI, DeckLink, AJA** : rien n'est redistribué, on parle au pilote ou au
  runtime installé sur la machine.
- **ASIO** : la licence de Steinberg impose la GPLv3 ou un contrat signé ; à décider. Les cartes passent par WASAPI.
- **H.264 logiciel** : x264 est sous GPL. Le FFmpeg livré est en LGPL, donc
  l'encodage passera par les encodeurs matériels ou OpenH264.
