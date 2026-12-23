# Modules repris de PDF Toolkit

Ces bibliothèques viennent de PDF Toolkit 0.3.0, du même auteur, sous licence GPL 3.0 ou
ultérieure. Seul ce que REEMaker utilise a été repris.

| Dossier | Rôle |
| --- | --- |
| `repair` | réparation des PDF abîmés, à l'ouverture et dans les outils |
| `core` | fusion, découpage, images vers PDF |
| `images` | pages en images, allègement d'un PDF |
| `batch-images` | conversion et redimensionnement d'images par lot |
| `rename` | renommage de fichiers par lots, avec aperçu et annulation |

Écarts avec l'original : programmes en ligne de commande retirés ; `core` ne lit plus les fichiers
Office ni les photos HEIC, et ne répare plus lui-même (REEMaker le fait avant).
