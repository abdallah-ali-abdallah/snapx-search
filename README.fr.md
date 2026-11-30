# Snapx — trouvez vos fichiers en un clin d’œil

<img src="app/data/snapx-logo.png" width="96" alt="Snapx">

[English](README.md) · [العربية](README.ar.md) · [简体中文](README.zh-CN.md) · [Deutsch](README.de.md) · [Français](README.fr.md)

**Retrouvez la page, la photo ou le passage d’un enregistrement à partir de quelques mots.**

[Installer](#install) · [Fonctionnement](#architecture) · [Commandes du lanceur](#commands) · [Comparer les outils](#compare)

Snapx est un outil libre de recherche sur le bureau et un lanceur d’applications au clavier pour Linux et macOS. Décrivez ce dont vous vous souvenez, recherchez une expression exacte ou saisissez un nom de fichier. Snapx explore les dossiers que vous choisissez, y compris le contenu des documents, des numérisations, des captures d’écran, des photos, des fichiers audio et des vidéos.

<p align="center"><img src="assets/brand/document-search.png" width="850" alt="Snapx ouvre la deuxième page d’un manuel fictif de serre et surligne les termes trouvés."></p>

## Essayez une recherche

| Saisissez | Ce que Snapx peut trouver |
| --- | --- |
| `comment réinitialiser le minuteur de la serre` | Un passage pertinent du manuel, avec la page du PDF dans l’aperçu |
| `DEMO-014` | Un identifiant exact dans un document ou dans le texte extrait d’une numérisation |
| `un vélo jaune à côté d’un mur de briques` | Une photo correspondant à la description de son contenu visuel |
| `du piano suivi d’applaudissements` | Un passage pertinent d’un enregistrement, avec lecture près du point correspondant |

Recherchez par le sens ou par mots-clés, puis filtrez par type de fichier. Utilisez `code:` pour les dossiers de code source sélectionnés et `note:` pour les sources Obsidian et Joplin configurées. Le lanceur ouvre aussi les applications installées et permet de rechercher dans l’historique du presse-papiers. Les agents peuvent explorer les mêmes dossiers via les entrées et sorties standard locales avec `snapx mcp`. L’accès se règle dans la rubrique **MCP et agents de codage** des paramètres.

<a id="install"></a>

## Installer depuis les sources

Téléchargez les sources avec **Code → Download ZIP**, décompressez l’archive et ouvrez un terminal dans le dossier du Makefile. Vous pouvez aussi cloner le dépôt avec son adresse HTTPS, disponible dans le menu **Code**.

Exécutez les commandes à la racine de votre copie du dépôt. Installez Rust via rustup pour qu’il sélectionne la version fixée dans [rust-toolchain.toml](rust-toolchain.toml).

### Linux

Sous Debian et Ubuntu, installez les outils de compilation et les dépendances de bureau ci-dessous. Pour les autres distributions, utilisez les paquets équivalents.

```sh
sudo apt install build-essential git cmake ninja-build pkg-config libgtk-4-dev libshumate-dev \
  ffmpeg poppler-utils unzip catdoc libvips-tools libarchive-tools
scripts/build-llama.sh
make install
```

### macOS 13+ sur Apple Silicon

Installez les outils en ligne de commande de Xcode, CMake, Ninja, pkg-config et conda (Miniconda ou Anaconda). Exécutez ensuite les commandes suivantes.

```sh
make macos-gtk
scripts/build-llama.sh
make install
```

Au premier lancement, sélectionnez vos dossiers et fonctionnalités dans l’assistant de configuration, puis laissez Snapx indexer vos fichiers. La configuration peut télécharger des modèles et des utilitaires. Sous Linux, ouvrez **Snapx** depuis le menu des applications. Sur macOS, **Snapx.app** est installé dans `~/Applications`. Pour retirer l’application tout en conservant vos paramètres et votre index, exécutez `make uninstall`.

Pour l’OCR et l’indexation des visages, installez [uv](https://docs.astral.sh/uv/getting-started/installation/) avant d’activer ces fonctions dans l’assistant. Sous Debian et Ubuntu, ajoutez `libgtk-4-media-gstreamer` et `gstreamer1.0-libav` pour lire les médias dans l’application.

<a id="architecture"></a>

## Fonctionnement

```mermaid
flowchart TB
  subgraph indexing["Indexation des dossiers choisis"]
    F["Lire les fichiers modifiés"] --> E["Texte, OCR, pages et segments multimédias"]
    E --> V["EmbeddingGemma 2 via llama.cpp"]
    E --> I[("Texte intégral et vecteurs SQLite")]
    V --> I
    E -.-> D["YuNet et SFace"]
    D --> G[("Groupes de visages locaux")]
  end
  subgraph search["Pendant la saisie"]
    Q["Lanceur ou CLI"] --> P["Exécuter la commande"]
    Q --> H["Recherche de fichiers et filtres"]
    API["MCP"] --> H
    H -.-> VQ["Vecteur de requête calculé ou en cache"]
    VQ --> R
    Q -.-> FQ["Recherche de visage"]
    FQ --> FH["Visages correspondants"]
    H -.-> M["Modèle de décision facultatif"]
    H --> R["Classer et situer les résultats"]
    M -.-> R
    R --> O["Résultat, aperçu ou action"]
    P --> O
    FH --> O
  end
  I --> R
  G --> FH
```

**Indexer une fois, chercher à volonté.** Snapx traite les fichiers nouveaux ou modifiés. Déplacer un fichier dont le contenu est intact met à jour son chemin. SQLite FTS5 indexe les noms et les textes, y compris ceux issus de l’OCR. EmbeddingGemma 2 représente les passages, images, trames vidéo et segments audio par des vecteurs comparables à une requête textuelle ou visuelle. Chaque résultat conserve sa page, sa ligne de code ou sa position dans l’enregistrement.

**Un parcours adapté à la requête.** Un calcul va directement à la calculatrice. Pour les fichiers, le moteur applique les filtres, combine correspondances lexicales et vectorielles, et réutilise les vecteurs de requête et les instantanés d’index compatibles. Un modèle de décision facultatif comme D3 Lite peut interpréter l’intention ou affiner les résultats. En mode équilibré, les filtres déduits restent des suggestions afin de préserver les correspondances possibles.

**Retrouver des personnes en local.** Lorsque l’indexation des visages est activée, YuNet les détecte et SFace encode les visages recadrés et alignés. Snapx regroupe les visages similaires dans un index local distinct. Nommez un groupe ou recherchez un visage à partir d’une image pour retrouver des photos, des pages ou des trames vidéo.

## Confidentialité

Avec des modèles locaux, l’indexation et la recherche s’exécutent sur votre appareil. Snapx ne requiert aucun compte et ne collecte aucune donnée de télémétrie. Un serveur de vectorisation sur votre réseau privé reçoit les requêtes et le contenu des fichiers qu’il traite. Si vous configurez un modèle de décision distant, il peut recevoir des requêtes et des extraits de l’index. Les clients MCP connectés peuvent également envoyer les résultats à leurs propres fournisseurs.

Les cours de bourse, les taux de change et les raccourcis web font appel à leurs services en ligne à la demande.

<a id="commands"></a>

## Référence de recherche rapide

Pour les commandes du lanceur, commencez dans **Tout**. Recherchez un nom de fichier ou son contenu, collez une image ou parcourez un chemin comme `~/Documents/`. Les catégories et filtres restreignent les résultats par type, extension, dossier, taille ou date. Une expression comme `PDFs modified last week` décrit des filtres de fichiers. Sélectionnez un résultat pour voir son aperçu et ses actions. Entrée ouvre, copie ou exécute l’action sélectionnée.

<p align="center"><img src="assets/brand/quick-search.png" width="780" alt="Le lanceur Snapx sous Linux calcule une expression saisie au clavier."></p>

| À saisir | Fonction |
| --- | --- |
| `code: retry` · `note: meeting` · `notes:` · `nt:` | Recherche dans le code indexé ou dans les sources Obsidian et Joplin configurées. Les catégories Notes et Code proposent les mêmes périmètres. |
| `location: Cairo` · `photos-in:` · `photos in:` · `موقع:` · `الموقع:` · `صور-في:` · `صور في:` | Recherche un lieu ou des photos avec des coordonnées GPS. Indiquez un lieu après le préfixe. Pour les expressions de recherche de photos, un espace peut aussi précéder le lieu. |
| `tm: Cairo` · `time: Europe/London` · `tm` · `time` | Affiche l’heure d’une ville, d’une région ou d’un fuseau IANA. Entrée copie l’heure affichée. |
| `2 + 2` · `= 10 / 2` · `calc 10 / 2` · `5 km to miles` · `10 USD to EUR` · `base 255 to hex` · `graph x^2 - 4 = 0` · `z = x^2 + y^2` | Calcule, convertit les unités, les devises et les bases entières, et trace des courbes 2D ou des surfaces 3D. Saisissez l’expression seule, précédée du signe égal ou de `calc` suivi d’une espace. La conversion de devises nécessite des taux disponibles. |
| `cpu:` · `ram:` · `disk:` · `net:` | Affiche l’activité du processeur, de la mémoire, du disque ou du réseau. macOS affiche les connexions TCP/UDP visibles et les débits. Sous Linux, les débits par processus nécessitent NetHogs et des droits de capture. |
| `kill` · `kill:ram` · `kill:cpu` · `kill example-app` · `kill 1234` | Recherche un processus par nom ou PID, ou classe les processus par occupation mémoire ou CPU. Après `kill` et une espace ou un deux-points, utilisez `ram`, `--ram`, `-r` ou `cpu`, `--cpu`, `-c`. Activer une ligne de terminaison envoie SIGTERM. |
| `docker: web` · `dk:` · `podman: web` · `pd:` | Liste les conteneurs en cours d’exécution, avec un filtre par nom, image ou identifiant. Activez Docker ou Podman séparément dans Réglages → Conteneurs. Rendez leur CLI et leur moteur en cours d’exécution accessibles à Snapx. L’aperçu affiche état, ports et mesures CPU/RAM disponibles. Les actions ouvrent les journaux ou un shell, arrêtent ou redémarrent un conteneur. |
| `stocks: AAPL` · `stock: US:AAPL` · `st: NASDAQ:AAPL 1W` · `st: gold` | Recherche des actions, indices et métaux au comptant. Utilisez un symbole, `VENUE:TICKER` pour une bourse ou `COUNTRY:TICKER` pour un pays. Le graphique affiche les cours et les variations en pourcentage selon les données disponibles. Les périodes sont `1D` / `day` / `today`, `1W` / `week` / `weekly` et `1M` / `month` / `monthly`. |
| `:smile` · `emoji heart` · `emoji recent` · `symbol` · `symbols` · `emoticon` · `emoticons` | Recherche et copie emoji, symbole ou émoticône. Faites suivre le caractère initial `:` d’un mot-clé. |
| `cb` · `clipboard` · `cb recent` · `cb pause` · `cb resume` · `cb status` | Parcourt ou recherche l’historique local du presse-papiers et contrôle son enregistrement lorsqu’il est activé. Les formes longue et courte acceptent les mêmes mots. |
| `notes` · `notes meeting` · `note new Check the greenhouse` · `snip` · `snippet` · `snippets edit` · `links` · `links edit` · `buffer` | Recherche ou crée des notes locales Snapx, filtre les extraits et liens rapides en ajoutant des mots, les modifie ou ouvre la sélection de fichiers. `Ctrl+B` ajoute ou retire le fichier sélectionné. |
| `timer 5m tea` · `timer status` · `timer cancel tea` · `calendar 2026-11` · `date in 2 days` · `events` · `event add 2026-11-30 Demo` · `reminders` | Démarre, consulte ou annule un minuteur de session. Affiche un calendrier, calcule une date, liste ou crée des événements, et consulte les rappels. Ajoutez un rappel depuis un événement. |
| `g` · `ddg` · `yt` · `gh` · `wiki` · `maps` · `define` | Faites suivre un raccourci Web d’une espace et des termes de recherche, comme `wiki greenhouse`. Vous pouvez configurer d’autres raccourcis. |
| `sh: echo hello` · `ag: Explain this example` · `agent: Explain this example` | Exécute une commande shell dans un terminal ou transmet une demande à l’agent par défaut d’Omarchy si l’intégration est disponible. Ces requêtes sont conservées dans l’historique local. |
| `backup export /tmp/demo.zip` · `backup restore /tmp/demo.zip` | Exporte les données du lanceur ou ouvre la vérification d’une sauvegarde avant de la restaurer. Indiquez un chemin absolu. |

Snapx demande confirmation avant de restaurer une sauvegarde, de supprimer un événement, un lien rapide ou un élément du presse-papiers, de vider cet historique, de fermer la session, de redémarrer ou d’arrêter le système, ou de fermer une fenêtre. Terminer un processus, arrêter ou redémarrer un conteneur s’exécute à l’activation du résultat ou du bouton.

<a id="compare"></a>

## Comparaison

Ce tableau compare des outils de recherche sur ordinateur et des lanceurs au clavier qui offrent des fonctions communes. Les liens renvoient aux documentations des projets, consultées le 30 novembre 2026.

| Outil | Plateformes | Modes de recherche documentés | Résultat ou aperçu | Accès et intégrations |
| --- | --- | --- | --- | --- |
| **Snapx** | Linux, macOS | Nom de fichier, mots-clés, recherche sémantique, reconnaissance de texte, contenu visuel et audio | Page, ligne de code ou position temporelle correspondante si disponible | Lanceur clavier, historique du presse-papiers, ligne de commande et MCP local |
| [DigUp](https://github.com/ARahim3/DigUp) | macOS, Linux et Windows (Linux et Windows en bêta) | Mots-clés et recherche sémantique multimodale dans les documents, images, fichiers audio et vidéos. Reconnaissance du texte des captures sur macOS | Page du PDF, ligne de code ou position temporelle | Raccourci global et ligne de commande |
| [Kensaku](https://github.com/yjid/kensaku) | Linux, macOS, Windows | Nom de fichier, plein texte, recherche sémantique dans le texte et reconnaissance du texte des captures d’écran | Aperçu des PDF, images et textes. Accès au passage correspondant non documenté | Lanceur, fenêtre de bureau, ligne de commande et MCP local |
| [Sift](https://github.com/itstheraj/sift-search) | Linux (KDE Plasma 6 pour l’intégration au bureau) | Plein texte, recherche sémantique dans le texte, descriptions d’images, reconnaissance de texte et transcriptions audio et vidéo horodatées | Résultats multimédias horodatés | KRunner, Dolphin et ligne de commande |
| [FSearch](https://github.com/cboxdoerfer/fsearch) | Linux et autres systèmes de type Unix | Noms et chemins de fichiers, caractères génériques, expressions régulières et attributs | Fichiers et dossiers. Aperçu au point de correspondance non documenté | Fenêtre de recherche sur le bureau |
| [Recoll](https://recoll.org/usermanual/usermanual.html) | Linux, macOS, Windows | Plein texte, dont courriels et pièces jointes. Reconnaissance de texte facultative pour les PDF et images | Extraits et liens vers les pages pour les visionneuses compatibles | Interface de bureau, ligne de commande et API Python |
| [DocFetcher](https://docfetcher.sourceforge.io/) | Linux, macOS, Windows | Texte des documents indexés et certaines métadonnées multimédias | Aperçu textuel avec surlignage des correspondances | Fenêtre de recherche sur le bureau |
| [Ulauncher](https://ulauncher.io/) | Linux | Recherche approximative des noms d’applications et navigation par chemin | Ouvre les applications, fichiers et dossiers. Aperçu au point de correspondance non documenté | Lanceur clavier, raccourcis et extensions |
| [Albert](https://albertlauncher.github.io/) | Linux, macOS | Recherche d’applications et de fichiers via des modules | Les actions des modules ouvrent les éléments. Aperçu au point de correspondance non documenté | Lanceur clavier, modules C++ et Python |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | Linux (KDE Plasma) | Noms d’applications, fichiers et texte indexé via Baloo | Ouvre les fichiers et dossiers. Aperçu au point de correspondance non documenté | Barre de commandes KDE et modules |
| [Vicinae](https://docs.vicinae.com/file-search) | Linux, macOS (bêta), Windows | Recherche de fichiers via son propre index Linux, Spotlight, Everything ou Windows Search | Aperçu du contenu du fichier | Lanceur clavier, historique du presse-papiers, extensions et ligne de commande |
| [Flow Launcher](https://www.flowlauncher.com/) | Windows | Applications et fichiers, avec recherche dans le texte selon le moteur | Ouvre les fichiers trouvés. Aperçu au point de correspondance non documenté | Lanceur clavier, modules, Everything ou Windows Search |
| [Catfish](https://docs.xfce.org/apps/catfish/start) | Linux | Noms, contenu, dates et types de fichiers | Liste de fichiers | Intégration au bureau Xfce |
| [JustSearch](https://github.com/justsearch-app/justsearch) | Windows, Linux | Recherche par mots et recherche sémantique facultative dans les documents et numérisations | Passages indexés et fichiers sources | Dossiers sélectionnés, interface de bureau et MCP |
| [LocalSearch](https://github.com/neural-koala/LocalSearch) | Linux, macOS, Windows | Recherche lexicale et sémantique dans les documents | Passages surlignés dans le volet d’aperçu | Filtres de date et de type |
| [Magpie](https://github.com/newdee/magpie) | Linux, macOS, Windows | Fichiers locaux, images et favoris | Ouverture des fichiers ou éléments enregistrés | Lanceur d’applications et dépôts GitHub favoris |

[Licence MIT](LICENSE) · [Mentions de licences tierces](THIRD_PARTY_NOTICES.md)
