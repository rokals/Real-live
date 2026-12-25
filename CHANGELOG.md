# Journal des versions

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
