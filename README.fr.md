# Snapx — trouvez vos fichiers en un clin d’œil

<p align="center">
  <img src="app/data/snapx-logo.png" width="96" alt="Snapx">
</p>

<p align="center">
  <a href="README.md">English</a> ·
  <a href="README.ar.md">العربية</a> ·
  <a href="README.zh-CN.md">简体中文</a> ·
  <a href="README.de.md">Deutsch</a> ·
  <a href="README.fr.md">Français</a>
</p>

**Transformez votre intention en un parcours de recherche ciblé.**

Snapx associe **le filtrage guidé par des modèles de décision** à **la recherche vectorielle d’EmbeddingGemma 2** pour retrouver des fichiers, des pages et des passages multimédias sur Linux et macOS. Lorsque l’assistance est activée, **D3 Lite Q8_0** aide à interpréter la demande et à affiner les résultats. Les **Smart Filters** peuvent appliquer les critères pris en charge, comme le type de fichier et la date de modification, tandis que les correspondances lexicales et vectorielles classent le contenu pertinent.

Exemple : `budget report PDF modified last week` → fichiers PDF + filtre de date de modification + recherche sémantique du rapport budgétaire. Activez **Apply semantic filters** pour appliquer les critères déduits ; le mode Balanced les conserve comme suggestions.

**Recherchez aussi avec une image.** Collez une image dans le champ de recherche et choisissez **Similar images** pour la recherche inversée avec EmbeddingGemma 2. Si l’indexation des visages est activée, choisissez **People** pour retrouver des visages ou **Both** pour afficher les deux types de résultats. La reconnaissance faciale utilise **YuNet + SFace** dans un index local séparé.

[Exemples d’utilisation](#example-use-cases) · [Mesures](#benchmarks) · [Installer](#install) · [Fonctionnement](#architecture) · [Commandes du lanceur](#commands) · [Comparer les outils](#compare)

<a id="example-use-cases"></a>

## Exemples d’utilisation

<a id="search"></a>

### Retrouvez la page, le passage ou la personne

Recherchez par nom de fichier, par mots exacts ou à partir d’une description. Choisissez une catégorie ou filtrez par type de fichier, date et dossier.

| Recherche | À essayer | Résultat |
| --- | --- | --- |
| **Documents et numérisations** | `réinitialiser le minuteur de la serre` · `DEMO-014` | Un passage du document ou du texte reconnu dans une numérisation. Ouvrez la page PDF correspondante. |
| **Photos et captures d’écran** | `un vélo jaune à côté d’un mur de briques`, ou collez une image | Des photos, des pages PDF et des images vidéo visuellement proches. L’OCR permet aussi de rechercher les mots visibles dans une capture. |
| **Audio** | `du piano suivi d’applaudissements` | Un passage audio correspondant, à écouter près du point trouvé. |
| **Vidéo** | `un train entre en gare` | Une scène ou un passage sonore correspondant. Lancez la lecture ou déplacez-vous dans l’aperçu. |
| **Personnes** | Joignez une photo de visage et choisissez **Personnes**, ou recherchez un nom que vous avez attribué | Retrouvez le même visage dans les photos, pages PDF et images vidéo indexées. Activez l’**indexation des visages** dans les paramètres, puis nommez ou fusionnez les groupes dans **Personnes**. |
| **Lieux et cartes** | `location: Cairo` · `photos in Cairo` | Retrouvez les photos indexées prises près d’un lieu grâce aux métadonnées GPS. Saisissez des coordonnées comme `30.0444, 31.2357` pour ouvrir une carte, la déplacer, zoomer ou l’exporter en image. |

**Consultez les cartes hors ligne.** Téléchargez les cartes nationales et les données de lieux dans les paramètres, sous **Cartes hors ligne**. Vous pouvez aussi télécharger une zone plus petite depuis l’aperçu.

Utilisez `code:` pour les dossiers de code sélectionnés et `note:` pour vos sources Obsidian et Joplin. Le lanceur ouvre les applications installées et recherche dans l’historique du presse-papiers. Les agents peuvent explorer les dossiers configurés avec `snapx mcp`. Gérez l’accès dans les paramètres **MCP et agents de codage**.

<p align="center">
<a href="assets/brand/document-search.png"><img src="assets/brand/document-search.png" width="48%" alt="Snapx ouvre la deuxième page d’un manuel fictif de serre et surligne les termes trouvés."></a>
<a href="assets/brand/offline-map.png"><img src="assets/brand/offline-map.png" width="48%" alt="Snapx affiche un lieu public sur sa carte hors ligne intégrée."></a>
</p>

### De la recherche à l’action

Saisissez une commande dans **Tout**, puis sélectionnez un résultat au clavier.

| Action | À essayer |
| --- | --- |
| Heure mondiale, minuteur, calendrier | `time: Europe/London` · `timer 5m tea` · `calendar 2026-11` |
| CPU, mémoire, disque, réseau | `cpu:` · `ram:` · `disk:` · `net:` |
| Trouver ou arrêter un processus | `kill:` · `kill:cpu` · `kill: example-app` |
| Inspecter les conteneurs, consulter les journaux ou ouvrir un shell | `docker: web` · `podman: web` · `pd:` |
| Consulter les actions, indices et métaux | `st: NASDAQ:AAPL 1W` · `stocks: gold` |
| Calculer, convertir ou tracer une courbe | `2^8 + 64` · `5 km to miles` · `100 USD to EGP` · `graph x^2 - 4 = 0` |

<p align="center">
<a href="assets/brand/world-clock.png"><img src="assets/brand/world-clock.png" width="48%" alt="Snapx affiche l’heure locale à Londres."></a>
<a href="assets/brand/quick-search.png"><img src="assets/brand/quick-search.png" width="48%" alt="Le lanceur Snapx sous Linux calcule une expression saisie au clavier."></a>
</p>

[Voir toutes les commandes de recherche rapide](#commands) · [Exemples d’actions sur le bureau](#desktop-actions)

<a id="graphing"></a>

### Tracer des courbes et des surfaces 3D

Saisissez `graph x^2 - 4 = 0` pour tracer la courbe et trouver ses racines numériques près de −2 et 2. Faites glisser pour déplacer le graphique et utilisez la molette pour zoomer.

Saisissez `z = x^2 + y^2` pour tracer une surface 3D. Faites glisser pour la faire pivoter. **Copier le graphique** et **Enregistrer le graphique** permettent d’exporter chaque tracé en PNG.

<p align="center">
<a href="assets/brand/graph-2d.png"><img src="assets/brand/graph-2d.png" width="48%" alt="Snapx trace la courbe x² − 4 et indique les racines −2 et 2."></a>
<a href="assets/brand/graph-3d.png"><img src="assets/brand/graph-3d.png" width="48%" alt="Snapx affiche une surface 3D orientable pour z = x² + y²."></a>
</p>

### Conversion de devises et suivi des marchés

Saisissez `100 USD to EGP` pour convertir des dollars américains en livres égyptiennes au taux disponible. Lancez `stocks: gold` pour afficher le graphique de l’or au comptant ou `st: NASDAQ:AAPL 1W` pour consulter le graphique hebdomadaire d’Apple. Passez de **1D** à **1W** ou **1M** pour comparer les variations de cours.

<p align="center">
<a href="assets/brand/currency-conversion.png"><img src="assets/brand/currency-conversion.png" width="48%" alt="Snapx convertit 100 dollars américains en livres égyptiennes avec un taux d’exemple."></a>
<a href="assets/brand/market-tracking.png"><img src="assets/brand/market-tracking.png" width="48%" alt="Snapx affiche un graphique de l’or au comptant avec des cours d’exemple."></a>
</p>

*Le taux de change et les cours affichés dans ces captures sont des données d’exemple.*

<a id="desktop-actions"></a>

### Trouver un réglage, ouvrir une application ou lancer une action

Saisissez `DNS` dans **Tout** pour trouver le panneau Réseau des réglages système de macOS. Ouvrez **Applications** pour retrouver et lancer une application installée. Saisissez `restart` pour trouver l’action de redémarrage, qui demande une confirmation.

<p align="center">
<a href="assets/brand/system-settings.png"><img src="assets/brand/system-settings.png" width="48%" alt="La recherche DNS affiche les réglages système, puis Réseau et DNS"></a>
<a href="assets/brand/app-search.png"><img src="assets/brand/app-search.png" width="48%" alt="L’onglet Applications affiche les applications fictives Alder"></a>
</p>

<p align="center">
<a href="assets/brand/system-actions.png"><img src="assets/brand/system-actions.png" width="48%" alt="Action de redémarrage avec confirmation"></a>
</p>

Utilisez `kill:` pour retrouver les applications actives et basculer entre le classement par mémoire et par CPU. Utilisez `ram:` pour consulter la mémoire utilisée par chaque application.

<p align="center">
<a href="assets/brand/process-search.png"><img src="assets/brand/process-search.png" width="48%" alt="kill: affiche des applications fictives et le tri par utilisation du CPU"></a>
<a href="assets/brand/memory-monitor.png"><img src="assets/brand/memory-monitor.png" width="48%" alt="ram: affiche un exemple de mémoire utilisée par chaque application"></a>
</p>

*Les captures montrent des applications fictives et des données de processus d’exemple.*

<a id="benchmarks"></a>

## Mesures de qualité de recherche

Toutes les lignes utilisent **les vecteurs EmbeddingGemma 2 Q8 et la recherche par mots-clés**, avec le même moteur et le même index. D3 Lite et Smart Filters sont désactivés dans la configuration de référence. Hit@1 et Hit@5 mesurent la proportion de requêtes qui trouvent un fichier pertinent en tête ou dans les cinq premiers résultats, sur les **480 requêtes avec une réponse** de la suite de développement anglais/arabe de 848 requêtes.

| Modèle de décision D3 Lite | Smart Filters | Hit@1 | Hit@5 |
| --- | --- | ---: | ---: |
| Désactivé (référence) | Désactivé | 39.79% | 87.71% |
| Activé | Désactivé | 43.96% | **88.12%** |
| Désactivé | Activé | 58.75% | 83.75% |
| Activé | Activé | **61.25%** | 83.96% |

**D3 Lite seul** a fait passer Hit@1 de 39,79 % à 43,96 %. **Les Smart Filters seuls** ont porté Hit@1 à 58,75 %, avec une baisse de Hit@5. Le meilleur Hit@1 de cette comparaison, 61,25 %, a été obtenu avec les deux fonctions activées.

**Optimisation ultérieure du parcours de recherche.** Avec D3 Lite et Smart Filters activés dans les deux versions, Hit@1 est passé de **61,25 % à 62,29 %** et Hit@5 de **83,96 % à 88,33 %**. Les deux versions ont renvoyé des résultats pour 162 des 168 requêtes sans réponse pertinente.

**Mesure macOS distincte :** la suite synthétique `en-ar-v1` de 480 requêtes a atteint **90,18 % Hit@1 / 93,38 % Hit@5** avec des vecteurs locaux sur Metal, le mode Balanced et **l’assistance de décision désactivée**. Chaque requête sans réponse renvoyait encore un résultat. Cette autre suite ne démontre donc pas un passage de 40 % à 90 % grâce aux modèles de décision. Ces scores de recherche ne mesurent pas la précision de la reconnaissance faciale.

**Recherche de fichiers en cinq langues :** une suite de développement distincte de 1 000 requêtes (890 avec une réponse) est passée de **51,12 % à 68,54 % Hit@1** et de **67,87 % à 80,67 % Hit@5** après des améliorations de la planification des requêtes et de la recherche. L’archive contient les mesures du moteur et de GTK ainsi que les résumés JSON d’origine.

[Parcourir les benchmarks](benchmarks/README.md) · [Configuration et rapports sources](benchmarks/search-quality.md) · [Exécuter un benchmark](benchmarks/running.md)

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
    H -.-> M["Modèle de décision<br/>D3 Lite Q8_0"]
    H --> R["Classer et situer les résultats"]
    M --> SF["Filtres intelligents<br/>Type de fichier · Date de modification"]
    SF -.->|"Appliquer ou suggérer"| R
    M -.->|"Affiner les résultats"| R
    R --> O["Résultat, aperçu ou action"]
    P --> O
    FH --> O
  end
  I --> R
  G --> FH
```

**Indexer une fois, chercher à volonté.** Snapx traite les fichiers nouveaux ou modifiés. Déplacer un fichier dont le contenu est intact met à jour son chemin. SQLite FTS5 indexe les noms et les textes, y compris ceux issus de l’OCR. EmbeddingGemma 2 représente les passages, images, trames vidéo et segments audio par des vecteurs comparables à une requête textuelle ou visuelle. Chaque résultat conserve sa page, sa ligne de code ou sa position dans l’enregistrement.

**Un parcours adapté à la requête.** Un calcul va directement à la calculatrice. Pour les fichiers, le moteur applique les filtres, combine correspondances lexicales et vectorielles, et réutilise les vecteurs de requête et les instantanés d’index compatibles.

**D3 Lite Q8_0** interprète l’intention et peut affiner les résultats. Il propose des **filtres intelligents** à partir de votre formulation. Par exemple, « rapport budgétaire PDF modifié la semaine dernière » précise le type de fichier et une plage de dates. L’option **Appliquer les filtres sémantiques** permet à Snapx d’utiliser ces critères pour cibler la recherche. En mode équilibré, ces critères restent des suggestions et les autres résultats potentiels restent éligibles.

**Retrouver des personnes en local.** Lorsque l’indexation des visages est activée, YuNet les détecte et SFace encode les visages recadrés et alignés. Snapx regroupe les visages similaires dans un index local distinct. Nommez un groupe ou recherchez un visage à partir d’une image pour retrouver des photos, des pages ou des trames vidéo.

## Confidentialité

Avec des modèles locaux, l’indexation et la recherche s’exécutent sur votre appareil. Snapx ne requiert aucun compte et ne collecte aucune donnée de télémétrie. Un serveur de vectorisation sur votre réseau privé reçoit les requêtes et le contenu des fichiers qu’il traite. Si vous configurez un modèle de décision distant, il peut recevoir des requêtes et des extraits de l’index. Les clients MCP connectés peuvent également envoyer les résultats à leurs propres fournisseurs.

Les cours de bourse, les taux de change et les raccourcis web font appel à leurs services en ligne à la demande.

<a id="commands"></a>

## Référence de recherche rapide

Pour les commandes du lanceur, commencez dans **Tout**. Recherchez un nom de fichier ou son contenu, collez une image ou parcourez un chemin comme `~/Documents/`. Les catégories et filtres restreignent les résultats par type, extension, dossier, taille ou date. Une expression comme `PDFs modified last week` décrit des filtres de fichiers. Sélectionnez un résultat pour voir son aperçu et ses actions. Entrée ouvre, copie ou exécute l’action sélectionnée.

| À saisir | Fonction |
| --- | --- |
| `code: retry` · `note: meeting` · `notes:` · `nt:` | Recherche dans le code indexé ou dans les sources Obsidian et Joplin configurées. Les catégories Notes et Code proposent les mêmes périmètres. |
| `location: Cairo` · `photos-in:` · `photos in:` · `موقع:` · `الموقع:` · `صور-في:` · `صور في:` | Recherche un lieu ou des photos avec des coordonnées GPS. Indiquez un lieu après le préfixe. Pour les expressions de recherche de photos, un espace peut aussi précéder le lieu. |
| `tm: Cairo` · `time: Europe/London` · `tm` · `time` | Affiche l’heure d’une ville, d’une région ou d’un fuseau IANA. Entrée copie l’heure affichée. |
| `2 + 2` · `= 10 / 2` · `calc 10 / 2` · `5 km to miles` · `100 USD to EGP` · `base 255 to hex` · `graph x^2 - 4 = 0` · `z = x^2 + y^2` | Calcule, convertit les unités, les devises et les bases entières, et trace des courbes 2D ou des surfaces 3D. Saisissez l’expression seule, précédée du signe égal ou de `calc` suivi d’une espace. La conversion de devises nécessite des taux disponibles. |
| `cpu:` · `ram:` · `disk:` · `net:` | Affiche l’activité du processeur, de la mémoire, du disque ou du réseau. macOS affiche les connexions TCP/UDP visibles et les débits. Sous Linux, les débits par processus nécessitent NetHogs et des droits de capture. |
| `kill:` · `kill` · `kill:ram` · `kill:cpu` · `kill example-app` · `kill 1234` | Recherche un processus par nom ou PID, ou classe les processus par occupation mémoire ou CPU. Après `kill` et une espace ou un deux-points, utilisez `ram`, `--ram`, `-r` ou `cpu`, `--cpu`, `-c`. Activer une ligne de terminaison envoie SIGTERM. |
| `docker: web` · `dk:` · `podman: web` · `pd:` | Liste les conteneurs en cours d’exécution, avec un filtre par nom, image ou identifiant. Activez Docker ou Podman séparément dans Réglages → Conteneurs. Rendez leur CLI et leur moteur en cours d’exécution accessibles à Snapx. L’aperçu affiche état, ports et mesures CPU/RAM disponibles. Les actions ouvrent les journaux ou un shell, arrêtent ou redémarrent un conteneur. |
| `stocks: AAPL` · `stock: US:AAPL` · `st: NASDAQ:AAPL 1W` · `stocks: gold` | Recherche des actions, indices et métaux au comptant. Utilisez un symbole, `VENUE:TICKER` pour une bourse ou `COUNTRY:TICKER` pour un pays. Le graphique affiche les cours et les variations en pourcentage selon les données disponibles. Les périodes sont `1D` / `day` / `today`, `1W` / `week` / `weekly` et `1M` / `month` / `monthly`. |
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

**✅** documenté, y compris les fonctions facultatives · **—** à confirmer dans les sources liées. **Photos** désigne la recherche par le contenu visuel. **Audio / vidéo** couvre les scènes, le son ou les transcriptions. **Visages** désigne le regroupement et la recherche de visages.

### Fonctions de recherche

| Outil | Plateformes | Noms et chemins | Texte des fichiers | Sens | OCR | Photos | Audio / vidéo | Visages | Cartes hors ligne | MCP |
| --- | --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Snapx** | Linux, macOS | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| [DigUp](https://github.com/ARahim3/DigUp) | macOS, Linux, Windows | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | — | — | — |
| [Kensaku](https://github.com/yjid/kensaku) | Linux, macOS, Windows | ✅ | ✅ | ✅ | ✅ | — | — | — | — | ✅ |
| [Sift](https://github.com/itstheraj/sift-search) | Linux | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | — | — | — |
| [Magpie](https://github.com/newdee/magpie) | Linux, macOS, Windows | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | — | — | ✅ |
| [JustSearch](https://github.com/justsearch-app/justsearch) | Windows, Linux | — | ✅ | ✅ | ✅ | — | — | — | — | ✅ |
| [LocalSearch](https://github.com/neural-koala/LocalSearch) | Linux, macOS, Windows | ✅ | ✅ | ✅ | — | — | — | — | — | — |
| [Recoll](https://recoll.org/usermanual/usermanual.html) | Linux, macOS, Windows | ✅ | ✅ | — | ✅ | — | ✅ | — | — | — |
| [DocFetcher](https://docfetcher.sourceforge.io/) | Linux, macOS, Windows | ✅ | ✅ | — | — | — | — | — | — | — |
| [Catfish](https://docs.xfce.org/apps/catfish/start) | Linux | ✅ | ✅ | — | — | — | — | — | — | — |
| [FSearch](https://github.com/cboxdoerfer/fsearch) | Linux | ✅ | — | — | — | — | — | — | — | — |
| [Albert](https://albertlauncher.github.io/) | Linux, macOS | ✅ | — | — | — | — | — | — | — | — |
| [Ulauncher](https://ulauncher.io/) | Linux | ✅ | — | — | — | — | — | — | — | — |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | Linux | ✅ | ✅ | — | — | — | — | — | — | — |
| [Vicinae](https://docs.vicinae.com/) | Linux, macOS, Windows | ✅ | — | — | — | — | — | — | — | — |
| [Flow Launcher](https://www.flowlauncher.com/) | Windows | ✅ | ✅ | — | — | — | — | — | — | — |

### Actions du lanceur

| Outil | Ouvrir une appli | Presse-papiers | Calculatrice | Arrêt des processus | Conteneurs |
| --- | :---: | :---: | :---: | :---: | :---: |
| **Snapx** | ✅ | ✅ | ✅ | ✅ | ✅ |
| [Magpie](https://github.com/newdee/magpie) | ✅ | ✅ | ✅ | ✅ | — |
| [Albert](https://albertlauncher.github.io/) | ✅ | ✅ | ✅ | — | — |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | ✅ | — | ✅ | ✅ | — |
| [Vicinae](https://docs.vicinae.com/) | ✅ | ✅ | ✅ | — | — |
| [Flow Launcher](https://www.flowlauncher.com/) | ✅ | — | ✅ | — | — |
| [Ulauncher](https://ulauncher.io/) | ✅ | — | — | — | — |

DigUp documente l’OCR sur macOS. Recoll peut rechercher dans l’audio via une transcription facultative. KRunner utilise Baloo pour rechercher dans les fichiers. Flow Launcher dépend du moteur de recherche configuré. Les tableaux couvrent les fonctions documentées et les intégrations officielles.

[Licence MIT](LICENSE) · [Mentions de licences tierces](THIRD_PARTY_NOTICES.md)

## Remerciements

Un merci tout particulier à l’équipe de maintenance et aux contributeurs de **Recall**. Leur projet open source a posé les bases de Snapx et rendu ce travail possible. [Recall sur GitHub](https://github.com/pdstn12/Recall)
