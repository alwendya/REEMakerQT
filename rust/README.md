# REEMaker 7 (Rust)

Assistant de foliotage de procédures d'essai pour Windows x64. C'est le portage en Rust de
[REEMakerQT](https://github.com/alwendya/REEMakerQT) 6.0.7, sous la même licence GPL 3.0.

Un seul fichier, `REEMaker.exe`, sans installation ni programme annexe : Ghostscript, Poppler,
pdftk et 7-Zip ne sont plus nécessaires.

## Démarrer

Sortez `REEMaker.exe` du zip, placez-le dans un dossier et lancez-le. S'il peut écrire dans ce dossier, il y crée
ses réglages et ses modèles, comme la version Qt ; sinon il utilise `%APPDATA%\REEMaker`.

Pour reprendre votre configuration, placez l'exe à côté de votre ancien `REEMAKER.ini` et de vos
dossiers `PDG_modele`, `PDG_utilisateur` et `Img_resource` : ils sont relus tels quels. Gardez une
copie de l'ancien dossier le temps de vos essais.

| Dossier ou fichier | Contenu |
| --- | --- |
| `REEMAKER.ini` | réglages |
| `PDG_pdf` | PDF modèles de page de garde |
| `PDG_modele` | scripts repris d'une ancienne version, vide au départ |
| `PDG_utilisateur` | vos scripts |
| `Img_resource` | images utilisées par les scripts |
| `Catalogue` | saisies de page de garde enregistrées, une par fichier `.json` |

## Les deux modes

Le bouton en haut à droite passe d'un mode à l'autre sans perdre la saisie.

**Simplifié** : choisir la procédure, renseigner le tampon et les tranches, annuler des folios,
choisir une page de garde en PDF, générer un document par tranche (`REE_réf[indice]_TRn.pdf`).
Une tranche cochée sans cycle est signalée en rouge et empêche de passer à l'étape suivante.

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

## Mises à jour

Au premier démarrage de la journée, REEMaker cherche sur GitHub une version Rust plus récente. Sans réseau, il continue
sans rien dire. Si vous acceptez la mise à jour, il télécharge `REEMaker.zip`, contrôle son empreinte
SHA-256, en sort l'exe, le met à la place de l'ancien et propose de redémarrer. Le mode d'emploi,
`REEMaker - Mode d'emploi.pdf`, est remplacé en même temps : son nom ne change pas d'une version à l'autre. Les réglages et les modèles ne
bougent pas. En cas d'échec, l'ancienne version reste en place ou y est remise.

Si un logiciel de sécurité ou le réseau bloque le téléchargement ou le nouvel exe, REEMaker le dit et
ne cherche pas à passer outre : c'est au service informatique d'autoriser le programme.
Les versions 7.2.0 à 7.4.0 ne lisent pas les zip : remplacez leur exe à la main une fois.
Les versions 7.4.1 à 7.5.2 se mettent à jour, mais laissent le mode d'emploi dans le zip : il
arrive tout seul à partir de la mise à jour qui suit la 7.6.0.

Dans les options, vous pouvez couper cette recherche, la lancer à la main ou accepter aussi les
préversions. « Chercher maintenant » signale une préversion même si l'option est décochée. Si REEMaker n'a pas le droit d'écrire dans son dossier, il renvoie vers la page de la
version. La recherche suit le proxy et les certificats réglés dans Windows.

## Page de garde PDF à texte dynamique

1. Écrivez la page dans Word ou LibreOffice. `Page de garde simple (source Word).docx`, dans
   `PDG_pdf`, peut servir de base.
2. Placez des balises entre accolades là où le texte doit changer.
3. Exportez en PDF, puis « Ajouter un PDF... » à l'étape « Page de garde ».

Balises remplies par le foliotage : `{Site}`, `{Bigramme}`, `{NumeroTranche}`, `{ReferenceREE}`, `{IndiceREE}`,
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
| `ordre=1` | pose la question avant les autres, par numéro croissant |

Les questions suivent la page, de haut en bas puis de gauche à droite. Pour imposer un autre ordre,
numérotez les balises : celles sans numéro viennent ensuite, dans l'ordre de la page. Un modèle
exporté depuis un script garde l'ordre du script.

À savoir :

- écrivez chaque balise d'un seul tenant et sur une seule ligne ;
- le texte inséré est écrit en Roboto, quelle que soit la police du modèle ;
- dans un paragraphe centré, ajoutez `|centre`, sinon le texte part de la gauche de la balise ;
- une balise transformée en image ou en tracé n'est pas reconnue.

Les formulaires PDF conviennent aussi : les champs qui portent le nom d'une balise sont remplis,
les autres deviennent des questions. Un champ peut aussi contenir des balises avec leurs options,
dans sa valeur par défaut. Un script peut enfin être exporté en PDF modèle depuis l'éditeur.

### Champs modifiables dans le document folioté

Les champs du formulaire sont préremplis et restent modifiables dans le document produit, même ceux
laissés vides : textes, listes, cases, boutons radio et emplacements de signature. Pour figer leur
contenu, décochez « Garder les champs modifiables » à l'étape « Page de garde ».

- Seuls les vrais champs de formulaire restent modifiables. Une balise écrite dans le texte de la
  page, comme dans « Page de garde simple », devient du texte ordinaire.
- Un champ en lecture seule dans le modèle le reste.
- Un texte retouché dans le lecteur PDF prend la police du champ, et non plus Roboto.
- Si la procédure a déjà un champ du même nom, celui de la page de garde est renommé.
- Les boutons d'action du modèle ne sont pas repris.

## Catalogue des saisies

À l'étape « Page de garde », « Enregistrer la saisie » garde les réponses dans le dossier `Catalogue`,
sous le nom `Nom du site - Référence du REE - Indice.json`. Rien n'est envoyé sur le réseau.
« Catalogue... » permet de chercher une saisie, de la reprendre ou de la supprimer.

- Si ce nom existe déjà, REEMaker propose de remplacer la saisie ou de garder les deux ; la date les
  distingue. Les caractères refusés par Windows deviennent des tirets dans le nom du fichier.
- La reprise ramène les réponses et le modèle utilisé. Elle ne change le site, le bigramme, la
  référence et l'indice que si vous le demandez.
- Les réponses sont retrouvées par le libellé des questions. Si le modèle a changé, REEMaker liste
  les réponses qu'il n'a pas pu reprendre et les questions nouvelles.
- Les fichiers se copient d'un poste à l'autre.

## Différences avec la version Qt

- Le tampon se place toujours dans le coin visible de la page, y compris si elle est tournée ou
  rognée. Un texte trop long est réduit pour rester dans sa case.
- Les textes multilignes des scripts passent à la ligne avant d'être réduits.
- Les lignes de script non comprises sont signalées.
- La taille maximale des images ne concerne que le JPEG.
- La mise à jour ne propose que des versions Rust, et la version Qt ne propose pas la version Rust.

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
| `src/maj.rs` | recherche, contrôle et installation des mises à jour |
| `src/config.rs` | réglages et dossiers |
| `src/catalogue.rs` | saisies de page de garde enregistrées |
| `src/ui/` | interface (egui) |

### Publier une version

1. Changer `version` dans `Cargo.toml`, mettre à jour `REEMaker - Mode d'emploi.pdf` dans `rust/`
   sans changer son nom, puis créer une release GitHub.
2. Tag : `0-rust-` suivi de la version, par exemple `0-rust-7.4.1`. Ce préfixe est obligatoire :
   REEMaker Rust ne lit que ces tags, et la version Qt, qui lit le premier tag du dépôt, ne les voit pas.
3. L'action GitHub `REEMaker.zip` (`.github/workflows/rust-zip.yml`) teste, compile et joint le zip
   à la publication. Elle se lance aussi à la main dans l'onglet Actions, et ne remplace jamais un
   zip déjà joint.

Pour joindre le zip soi-même, lui donner le nom exact `REEMaker.zip` : un zip ordinaire, sans mot de
passe, qui contient `REEMaker.exe`, `LICENCES-TIERS.txt` et `REEMaker - Mode d'emploi.pdf`. Le dossier `__MACOSX` qu'ajoute un Mac est
ignoré.

Un `REEMaker.exe` joint seul est accepté aussi, mais le zip passe avant.

Une release cochée « pre-release » n'est proposée qu'à ceux qui ont accepté les préversions.
Décocher la case la propose à tous.

Pour essayer la mise à jour sans publier, compiler avec `REEMAKER_ESSAI_RELEASES` réglée sur
l'adresse d'un serveur local qui imite la réponse de GitHub. L'exe publié se compile sans elle.

Pour essayer le foliotage sur vos propres procédures :
`REEMAKER_ESSAIS=dossier cargo test documents_reels -- --nocapture`. Les résultats vont dans
`target/essais`.

`LICENCES-TIERS.txt` contient les licences des bibliothèques incluses, à joindre à l'exécutable.
