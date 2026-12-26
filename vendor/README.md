# Bibliothèques modifiées

## wgpu-core 30.0.2

Copie de la version publiée (licence MIT ou Apache 2.0), avec un seul
changement, dans `Device::configure_surface` (`src/device/resource.rs`) :
quand un autre fil envoie du travail à la carte graphique pendant l'ouverture
d'une fenêtre, on attend à nouveau au lieu d'abandonner. Sans cela, ouvrir une
sortie ou le multiview pendant que le moteur tourne peut faire planter le
logiciel (« Surface is not configured for presentation »).

À retirer dès qu'egui utilisera une version de wgpu corrigée.
