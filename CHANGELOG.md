# Journal des versions

## 0.5.9

Minuteur.

- « + Entrée », Minuteur : un décompte, un chronomètre, un compte à rebours vers une date et une heure, ou l'horloge ; il s'ajoute à la barre des entrées comme le reste
- Vert à temps, rouge une fois dépassé, sur le texte ou sur le fond ; les couleurs se changent et se coupent, et un orange peut prévenir avant la fin
- Continuer après zéro pour compter le dépassement, ou s'arrêter à zéro, avec un texte au choix à la place des chiffres
- Fond noir par défaut : couleur, transparence, sur toute l'image ou en étiquette autour du texte, à poser en incrustation sur une caméra
- Titre, trois polices dont une à segments, taille, neuf places, ombre, dixièmes, format des heures
- Lancer, remettre au départ, une minute de plus ou de moins, depuis la vignette ou l'inspecteur, même à l'antenne
- Départ automatique en arrivant à l'antenne, et passage à l'aperçu à la fin : de quoi lancer un stream tout seul à l'heure dite
- Après une chute, un minuteur en marche reprend sans avoir perdu de temps

## 0.5.8

Enregistrement ISO.

- Dans la fenêtre REC, coche les sources à garder à part : un fichier par source, image et son, en plus du programme
- Tous les fichiers démarrent à la même image : ils se posent alignés dans le logiciel de montage
- Sources brutes, image entière et son d'origine même si la tranche est muette, ou avec leurs réglages, au choix
- Un micro ou un fichier son donne un WAV 24 bits, sans limite de durée
- Une source se coche ou se décoche en plein enregistrement, sans toucher aux autres
- Enregistrer une source à part ne la met pas à l'antenne : ni voyant rouge sur la caméra, ni départ de la vidéo
- La liste des sources est gardée dans le projet, et reprise après une chute

## 0.5.7

Le socle : un logiciel qui ne lâche pas.

- Chaque vidéo, caméra, flux et page web est lu dans son propre processus : si un décodeur ou un pilote plante, la dernière image reste à l'antenne et la lecture reprend toute seule au même endroit
- Un fichier qui fait tomber le décodeur à chaque fois est déclaré illisible, sans rien couper
- Si le logiciel tombe ou se fige, il se relance seul sur le même show : antenne, aperçu, incrustations, position des vidéos, sorties, stream et enregistrement
- Après une coupure de courant, il propose de reprendre le dernier show
- Un rapport est écrit à chaque plantage, avec une photo de la mémoire et le journal
- Carte graphique perdue : relance automatique au lieu d'un écran figé
- La mémoire affichée compte tous les processus

## 0.5.6

Stream.

- Bouton STREAM : YouTube, Twitch, Facebook, un autre serveur RTMP ou RTMPS, ou SRT
- Jusqu'à six destinations à la fois, chacune lancée et arrêtée d'un clic ; un programme n'est encodé qu'une fois, quel que soit leur nombre
- Reconnexion automatique, sans limite d'essais : une plateforme qui coupe ne gêne ni les autres, ni l'antenne
- En double réal, chaque destination choisit son programme
- Image envoyée en 1080p, 720p ou 480p même si le programme est plus grand, débit au choix
- SRT en appel ou en attente, avec mot de passe et réserve de latence
- Les clés restent sur la machine : ni dans les projets, ni dans le journal

## 0.5.5

Enregistrement.

- Bouton REC : le programme, ou les deux, chacun dans son fichier, image et son
- Encodé par la carte graphique, NVIDIA, AMD ou Intel, en H.264, HEVC ou AV1 ; sans carte adaptée, le processeur prend le relais en H.264
- MP4 ou MKV, qualité au choix, dossier au choix, place restante sur le disque
- Un logiciel ou un ordinateur qui s'arrête en plein direct ne fait perdre que les dernières secondes : le fichier reste lisible
- Une image que la machine n'a pas eu le temps d'encoder est remplacée par la précédente : le son reste calé
- Barre du haut resserrée sur les petites fenêtres

## 0.5.4

Réglages des entrées.

- Bouton « + Entrée » : tous les types d'entrées dans une seule fenêtre, avec les fichiers récents, une couleur au choix et une mire fixe
- Inspecteur à droite, en sections repliables, ou dans sa propre fenêtre sur un autre écran
- Infos : définition, cadence, codec, son, débit, poids, dossier
- Lecture : points de début et de fin, départ automatique, suite à la fin (garder l'image, revenir au début ou passer à l'aperçu), qualité réduite, retard de l'image
- Son : niveau du fichier en LUFS, et un bouton pour amener un média, ou tous, au même niveau
- LUFS du programme sous chaque master

## 0.5.3

Traitements du son.

- Bouton EFFETS sur chaque entrée et chaque master
- Égaliseur à quatre bandes, à régler à la souris sur sa courbe, et coupe-bas
- Porte de bruit, compresseur et limiteur, avec une jauge de ce qu'ils retiennent
- Retard jusqu'à deux secondes, pour recaler un son en avance sur son image
- « Voix » : un point de départ tout prêt pour un micro
- Le limiteur des masters veille d'office : le programme ne sature plus

## 0.5.2

Écoutes et sorties son.

- SOLO sur chaque entrée : à écouter au casque avant de la passer à l'antenne, sans rien changer à l'antenne
- Plusieurs cartes son à la fois : par exemple le programme dans la salle et le solo au casque
- Le son part avec l'image dans les sorties NDI®, Blackmagic et AJA, calé sur elle
- Une sortie réglée sur une entrée fixe emporte le son de cette entrée, seul

## 0.5.1

Entrées son.

- Micros et entrées ligne : « + Ajouter » → « Micro, entrée son », avec choix des voies, en stéréo ou en mono
- Sous Windows, le son que joue l'ordinateur devient une entrée
- Le son des caméras et des cartes est repris avec leur image : NDI®, Blackmagic, AJA, SRT, RTMP
- Une clé USB HDMI, une webcam ou une capture d'écran peut être accompagnée d'une entrée son ; celle de la clé est proposée d'office
- Une radio en ligne, sans image, fonctionne aussi
- Corrigé : les flux RTMP ne s'ouvraient pas

## 0.5.0

Le son.

- Les vidéos et les fichiers son s'entendent, calés sur l'image
- Le son suit l'image : fondus, coupes et fondu au noir compris, sans claquement
- Bouton « Son » : une tranche par entrée et un master par réal, avec fader, vumètre et muet
- Une musique, ou n'importe quelle entrée, peut rester à l'antenne quelle que soit l'image
- Choix de la carte son et du programme écouté ; elle se rouvre toute seule si on la rebranche
- Vumètre sur les vignettes, commandes de lecture sur les fichiers son

## 0.4.2

Sorties cartes et caméra virtuelle.

- Sorties SDI et HDMI des cartes Blackmagic et AJA, avec le pilote du fabricant
- Caméra virtuelle pour Teams, Zoom ou un navigateur : demande OBS Studio installé (v4l2loopback sous Linux)
- Une sortie en panne se rouvre toute seule et dit ce qui ne va pas

## 0.4.1

Sorties NDI®.

- Une sortie peut partir sur le réseau en NDI® : programme 1 ou 2, aperçu ou entrée fixe
- Nombre de récepteurs connectés affiché ; changer la source ne coupe pas la liaison
- Demande NDI Tools installé, comme pour la réception

NDI® is a registered trademark of Vizrt NDI AB. https://ndi.video

## 0.4.0

Double réal et sorties.

- Deux réals indépendantes, chacune avec son aperçu, sa transition, ses incrustations et son fondu au noir
- Trois vues au choix : PVW · PGM, PGM 1 · PGM 2 (un clic envoie à l'antenne) et PVW · PGM 1 · PGM 2
- Un clic sur un programme, ou la touche R, en prend les commandes
- Bouton « Sorties » : jusqu'à huit, chacune vers un écran en plein écran ou une fenêtre
- Chaque sortie montre un programme, un aperçu ou une entrée fixe en permanence
- Une sortie continue quand l'interface est réduite, et attend si son écran est débranché
- Corrigé : ouvrir le multiview pouvait faire planter le logiciel

## 0.3.6

Page web.

- Une page web ou un fichier .html comme source, fond transparent compris : scores, alertes, chat, titres
- Utilise Edge ou Chrome déjà installé, en arrière-plan : le logiciel ne grossit pas
- Taille au choix, « Recharger la page » au clic droit
- Le son des pages viendra avec le mélangeur audio (0.4)

## 0.3.5

Playlists et diaporamas.

- « + Ajouter → Playlist, diaporama… » : images et vidéos mélangées, dans l'ordre voulu
- Durée des images et fondu entre deux réglables, boucle, précédent / suivant
- La liste se modifie pendant qu'elle passe à l'antenne, sans coupure
- Un fichier illisible est passé et signalé
- Deux fichiers ouverts au plus : une longue liste ne remplit pas la mémoire

## 0.3.4

Écran et réseau.

- Capture d'un écran entier ou, sous Windows, d'une seule fenêtre
- Flux réseau en entrée : SRT (appel ou écoute), RTMP, RTSP, HLS, UDP, RTP
- Reconnexion automatique, la dernière image reste à l'antenne entre-temps
- Les adresses de flux ne sont jamais écrites dans le journal

## 0.3.3

NDI®.

- Sources NDI® du réseau dans la même liste que les cartes, dès que NDI Tools est installé
- Transparence conservée, retour automatique quand une source revient sur le réseau
- Voyant (tally) renvoyé aux caméras NDI : antenne et aperçu

NDI® is a registered trademark of Vizrt NDI AB. https://ndi.video

## 0.3.2

AJA.

- Entrées SDI et HDMI des cartes KONA, Io et Corvid, avec le pilote AJA installé
- Plusieurs entrées d'une même carte en même temps, chacune comme une source à part
- Format lu sur le signal, repris tout seul s'il change ou disparaît
- HDMI d'ordinateur (RVB) converti par la carte
- UHD pas encore prise en charge sur AJA

## 0.3.1

Blackmagic.

- Cartes DeckLink, UltraStudio et Intensity en accès direct, dès que le pilote Desktop Video est installé
- Signal reconnu tout seul, y compris quand il change en pleine capture
- SDI et HDMI, en progressif comme en entrelacé
- Carte débranchée ou occupée signalée, reprise automatique
- Couleurs exactes pour les signaux entrelacés (1080i) : elles étaient légèrement décalées

## 0.3.0

Le direct.

- Cartes d'acquisition USB, webcams et toute carte vue par Windows comme une source vidéo
- Meilleur format choisi tout seul (la HD fluide d'abord), ou au choix dans la liste
- Retard réduit au minimum : l'image la plus fraîche passe toujours en premier
- Câble débranché : la dernière image reste à l'antenne et la source revient toute seule
- Signal, définition et cadence réelle affichés sous chaque vignette
- Sources et fichiers entrelacés (1080i) convertis en 50 images fluides
- Recherche exacte dans les fichiers MPEG

## 0.2.5

Projets et multiview. Fin de la phase 2.

- Projets `.reallive` : entrées, réglages, calques, incrustations, transitions et multiview
- Un dossier de show déplacé ou copié sur un autre PC retrouve ses fichiers
- Fichiers manquants signalés, et « Changer de fichier » sans perdre les réglages d'une entrée
- Multiview dans sa fenêtre, plein écran sur un second moniteur (double-clic ou F11), quatre dispositions, contenu de chaque case au choix
- Fermer la fenêtre, redémarrer ou changer de projet demande confirmation : l'antenne ne se coupe plus par accident
- La mise à jour rouvre le projet en cours

## 0.2.4

Fond vert et couleurs.

- Chroma key avec pipette : un clic sur le fond dans l'aperçu suffit
- Seuil, douceur des bords et suppression des reflets verts sur le sujet
- Luma key pour les logos et effets sur fond noir
- Lumière, contraste, saturation, gamma et teinte pour chaque entrée
- Valable partout : programme, calques et incrustations

## 0.2.3

Incrustations.

- Quatre incrustations au-dessus du programme : logo, bandeau, score, invité en vignette
- Affichage au bouton ou avec F1 à F4, fondu d'apparition réglable
- Elles restent en place pendant les coupes et les transitions
- Position, taille, opacité, cadre et coins propres à chacune

## 0.2.2

Calques et PiP.

- Panneau de réglage d'une entrée (bouton en haut à droite de sa vignette) : nom, position, taille, opacité, recadrage, cadre, coins arrondis
- Calques : pose d'autres entrées par-dessus, dans l'ordre voulu, chacune affichable d'un clic
- Déplacement et redimensionnement à la souris directement dans l'aperçu, avec aimantation au centre
- Positions toutes faites : plein écran, moitiés, coins
- Nouvelle entrée « Composition » : un fond noir pour assembler des calques

## 0.2.1

Les transitions.

- Volet et poussée dans les quatre sens, zoom, en plus du fondu
- Stinger : une vidéo avec alpha jouée par-dessus, la coupe cachée au moment choisi
- Le stinger se rembobine tout seul ; s'il est illisible, le changement se fait quand même

## 0.2.0

Un vrai mélangeur.

- Aperçu et programme côte à côte : un clic prépare, un double-clic envoie à l'antenne
- Coupe (barre d'espace), fondu à durée réglable (Entrée), barre de transition à la main
- Fondu au noir général, l'aperçu restant visible pour préparer la suite
- Voyants : rouge pour tout ce qui est à l'antenne, vert pour l'aperçu
- Les vidéos partent dès le début du fondu et s'arrêtent une fois sorties
- Impossible de retirer par mégarde une entrée à l'antenne

## 0.1.4

- Images, vidéos et sons sont enfin distingués, d'après leur contenu et non leur extension
- Une image n'a plus de boutons de lecture ni de boucle, et ne garde aucun décodeur en mémoire
- Les fichiers son sont reconnus et rangés à part ; leur lecture arrive avec la phase 4
- Photos prises de côté redressées, très grandes photos réduites avant d'aller au GPU
- Menu « + Ajouter » séparé en Vidéo, Image et Son

## 0.1.3

- Fonctionne sur un Windows neuf, sans installer les composants Visual C++

## 0.1.2

Fin de la phase 1 : on mesure et on règle.

- Panneau « Réglages » : courbe du temps de travail, images perdues, RAM, carte graphique utilisée
- Mémoire des vidéos réglable de 64 Mo à 4 Go
- Décodage par la carte graphique, expérimental et désactivé par défaut ; retour automatique au processeur en cas de refus
- Si la machine peine, l'interface ralentit d'elle-même pour laisser la priorité à l'antenne
- Les pertes d'images du démarrage ne faussent plus le compteur

## 0.1.1

La lecture vidéo.

- Vidéos par le bouton « + Ajouter », par glisser-déposer ou « Ouvrir avec » : MP4, MOV, MKV, MXF, WebM…
- Lecture, pause, boucle sans coupure et déplacement exact à l'image près
- Une vidéo démarre en passant à l'antenne et s'arrête en la quittant
- Couleurs respectées (BT.601, 709, 2020), 10 bits, alpha, vidéos de téléphone tournées
- Images décodées envoyées au GPU sans copie, mémoire plafonnée à 512 Mo

Les vidéos sont muettes pour l'instant : le son arrive en phase 4.

## 0.1.0

Le socle.

- Moteur sur son propre fil, cadencé sans dérive de 25 à 60 i/s (59,94 exact compris)
- Compositeur sur carte graphique, sorties 720p, 1080p et 2160p
- Entrées de test : mire animée et couleurs, vignettes en direct
- Coupe franche au clic ou avec les touches 1 à 9
- Compteurs : cadence réelle, images perdues, temps de travail, RAM
- Mise à jour depuis le logiciel, vérifiée, avec retour arrière si elle échoue
