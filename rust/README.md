# REEMaker 7 (Rust)

Assistant de foliotage de procédures d'essai pour Windows x64. C'est le portage en Rust de
[REEMakerQT](https://github.com/alwendya/REEMakerQT) 6.0.7, sous la même licence GPL 3.0.

Un seul fichier, `REEMaker.exe`, sans installation ni programme annexe : Ghostscript, Poppler,
pdftk et 7-Zip ne sont plus nécessaires.

## Démarrer

Copiez `REEMaker.exe` dans un dossier et lancez-le. S'il peut écrire dans ce dossier, il y crée
ses réglages et ses modèles, comme la version Qt ; sinon il utilise `%APPDATA%\REEMaker`.

Pour reprendre votre configuration, placez l'exe à côté de votre ancien `REEMAKER.ini` et de vos
dossiers `PDG_modele`, `PDG_utilisateur` et `Img_resource` : ils sont relus tels quels. Gardez une
copie de l'ancien dossier le temps de vos essais.

| Dossier ou fichier | Contenu |
| --- | --- |
| `REEMAKER.ini` | réglages |
| `PDG_pdf` | PDF modèles de page de garde |
| `PDG_modele` | scripts de page de garde livrés |
| `PDG_utilisateur` | vos scripts |
| `Img_resource` | images utilisées par les scripts |

## Les deux modes

Le bouton en haut à droite passe d'un mode à l'autre sans perdre la saisie.

**Simplifié** : choisir la procédure, renseigner le tampon et les tranches, annuler des folios,
choisir une page de garde en PDF, générer un document par tranche (`REE_réf[indice]_TRn.pdf`).

**Avancé** : le même assistant, plus

- les pages de garde scriptées (`.txt`), avec questions et modèles personnels ;
- l'éditeur de scripts, où les éléments se déplacent à la souris dans l'aperçu ;
- les outils PDF : fusion de PDF et d'images, découpage, allègement, conversion en images,
  réparation ;
- le traitement d'images par lot, le renommage de fichiers par lots et les outils de texte.

Dans les deux modes, chaque procédure est contrôlée à l'ouverture. Si elle est abîmée, elle est
réparée en mémoire et l'écran dit ce qui a été trouvé ; le fichier d'origine n'est jamais modifié.
Ce contrôle se désactive dans les options.

## Outils repris de PDF Toolkit

- **Fusionner** garde les liens, les signets, les formulaires et les calques.
- **Découper** : une sélection, une page par fichier, toutes les N pages, après certaines pages, ou
  par groupes comme `1-3; 4, 6; 7-fin`.
- **Alléger** recompresse les images d'un PDF, avec une estimation de la taille avant d'écrire.
- **Réparer** traite aussi les polices abîmées ou absentes et affiche un bilan.
- **Images** garde les données EXIF et le profil de couleurs, sauf avec une rotation, un miroir, un
  filigrane ou une taille maximale.
- **Renommer** applique des règles avec un aperçu, n'écrase aucun fichier et peut s'annuler, même
  après un redémarrage.

Les fichiers Office, les photos HEIC et les PDF qui demandent un mot de passe à l'ouverture ne sont
pas pris en charge.

## Page de garde PDF à texte dynamique

1. Écrivez la page dans Word ou LibreOffice. `Page de garde simple (source Word).docx`, dans
   `PDG_pdf`, peut servir de base.
2. Placez des balises entre accolades là où le texte doit changer.
3. Exportez en PDF, puis « Ajouter un PDF... » à l'étape « Page de garde ».

Balises remplies par le foliotage : `{Site}`, `{NumeroTranche}`, `{ReferenceREE}`, `{IndiceREE}`,
`{Cycle}`, `{PremierFolio}`, `{DernierFolio}`, `{NombreFolios}`, `{DateDuJour}`.

Toute autre balise devient une question : `{Chargé d'essais}` affiche un champ du même nom.
Options, séparées par des barres : `{Désignation|obligatoire|max=60}`.

| Option | Effet |
| --- | --- |
| `centre`, `droite` | garde le texte centré ou aligné à droite sur la place de la balise |
| `couleur` | écrit dans la couleur de la tranche |
| `largeur=200` | largeur maximale en points |
| `multiligne` | accepte plusieurs lignes |
| `case` | case à cocher |
| `obligatoire` | une réponse est exigée |
| `majuscule`, `minuscule`, `chiffre`, `max=10` | limite la saisie |
| `defaut=...`, `aide=...` | réponse proposée, aide au survol |

À savoir :

- écrivez chaque balise d'un seul tenant et sur une seule ligne ;
- le texte inséré est écrit en Roboto, quelle que soit la police du modèle ;
- dans un paragraphe centré, ajoutez `|centre`, sinon le texte part de la gauche de la balise ;
- une balise transformée en image ou en tracé n'est pas reconnue.

Les formulaires PDF conviennent aussi : les champs qui portent le nom d'une balise sont remplis,
les autres deviennent des questions. Un script peut enfin être exporté en PDF modèle depuis
l'éditeur ; les quatre scripts d'origine sont livrés sous les deux formes.

## Différences avec la version Qt

- Le tampon se place toujours dans le coin visible de la page, y compris si elle est tournée ou
  rognée. Un texte trop long est réduit pour rester dans sa case.
- Les textes multilignes des scripts passent à la ligne avant d'être réduits.
- Les lignes de script non comprises sont signalées.
- La taille maximale des images ne concerne que le JPEG.
- La recherche de mise à jour n'est pas reprise : elle aurait proposé la version Qt.

## Compiler

```
cargo test
cargo build --release
```

Les tests des modules se lancent avec `cargo test --workspace`. Depuis Linux, avec `mingw-w64` : `cargo build --release --target x86_64-pc-windows-gnu`.

| Fichier | Rôle |
| --- | --- |
| `src/tampon.rs` | foliotage, tampons, folios annulés |
| `src/modele.rs` | PDF modèle à texte dynamique |
| `src/script.rs` | scripts de page de garde et export en modèle |
| `src/pdf.rs`, `canvas.rs`, `polices.rs`, `rendu.rs` | lecture, dessin, polices et affichage des PDF |
| `src/outils.rs`, `texte.rs` | outils |
| `src/ouverture.rs` | contrôle et réparation à l'ouverture |
| `modules/` | bibliothèques reprises de PDF Toolkit, voir `modules/README.md` |
| `src/config.rs` | réglages et dossiers |
| `src/ui/` | interface (egui) |

Pour essayer le foliotage sur vos propres procédures :
`REEMAKER_ESSAIS=dossier cargo test documents_reels -- --nocapture`. Les résultats vont dans
`target/essais`.

`LICENCES-TIERS.txt` contient les licences des bibliothèques incluses, à joindre à l'exécutable.
