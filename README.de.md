# Snapx — im Handumdrehen finden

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

**Aus deiner Suchabsicht wird ein gezielter Suchablauf.**

Snapx verbindet **durch Entscheidungsmodelle gesteuerte Filterung** mit der **Vektorsuche von EmbeddingGemma 2**, um unter Linux und macOS Dateien, Seiten und Stellen in Medien zu finden. Bei aktivierter Entscheidungsunterstützung hilft **D3 Lite Q8_0**, die Anfrage zu verstehen und Treffer einzuordnen. **Smart Filters** können unterstützte Vorgaben wie Dateityp und Änderungsdatum anwenden; Stichwort- und Vektortreffer bestimmen die Reihenfolge der passenden Inhalte.

Beispiel: `budget report PDF modified last week` → PDF-Dateien + Filter für das Änderungsdatum + semantische Suche nach dem Budgetbericht. Aktiviere **Apply semantic filters**, um abgeleitete Vorgaben anzuwenden; im Modus Balanced bleiben sie Vorschläge.

**Suche auch mit einem Bild.** Füge ein Bild in das Suchfeld ein und wähle **Similar images** für die umgekehrte Bildsuche mit EmbeddingGemma 2. Bei aktivierter Gesichtsindexierung sucht **People** nach passenden Gesichtern; **Both** zeigt beide Ergebnisarten. Die Gesichtserkennung verwendet **YuNet + SFace** in einem separaten lokalen Index.

[Anwendungsbeispiele](#example-use-cases) · [Benchmarks](#benchmarks) · [Installieren](#install) · [So funktioniert die Suche](#architecture) · [Launcher-Befehle](#commands) · [Werkzeuge vergleichen](#compare)

<a id="example-use-cases"></a>

## Anwendungsbeispiele

<a id="search"></a>

### Finde die Seite, die Stelle oder die Person

Suche nach Dateinamen, genauen Wörtern oder einer Beschreibung. Wähle eine Kategorie oder filtere nach Dateityp, Datum und Ordner.

| Suche | Probier es aus | Ergebnis |
| --- | --- | --- |
| **Dokumente und Scans** | `Zeitschaltuhr im Gewächshaus zurücksetzen` · `DEMO-014` | Eine Textstelle im Dokument oder im erkannten Text eines Scans. Öffne direkt die passende PDF-Seite. |
| **Fotos und Screenshots** | `gelbes Fahrrad neben einer Ziegelmauer` oder ein Bild einfügen | Visuell ähnliche Fotos, PDF-Seiten oder Videobilder. Die Texterkennung macht auch Wörter in Screenshots durchsuchbar. |
| **Audio** | `Klaviermusik gefolgt von Applaus` | Ein passender Abschnitt zum Anhören nahe der Fundstelle. |
| **Video** | `ein Zug fährt in einen Bahnhof ein` | Eine passende Szene oder Tonstelle. Starte die Wiedergabe oder springe zur Fundstelle in der Vorschau. |
| **Personen** | Ein Gesichtsfoto anhängen und **Personen** wählen oder nach einem selbst vergebenen Namen suchen | Finde dasselbe Gesicht in indexierten Fotos, PDF-Seiten und Videobildern. Aktiviere die **Gesichtsindexierung** in den Einstellungen. Unter **Personen** lassen sich Gruppen benennen und zusammenführen. |
| **Orte und Karten** | `location: Cairo` · `photos in Cairo` | Finde anhand von GPS-Daten indexierte Fotos aus der Umgebung eines Orts. Gib Koordinaten wie `30.0444, 31.2357` ein, um eine Karte zu öffnen, zu verschieben, zu vergrößern oder als Bild zu exportieren. |

**Karten offline nutzen.** Lade Länderkarten und Ortsdaten in den Einstellungen unter **Offline-Karten** herunter. Kleinere Gebiete kannst du direkt aus der Kartenvorschau laden.

Mit `code:` durchsuchst du gewählte Quellcodeordner, mit `note:` eingerichtete Obsidian- und Joplin-Quellen. Der Launcher startet installierte Anwendungen und durchsucht den Zwischenablageverlauf. Agenten durchsuchen eingerichtete Ordner mit `snapx mcp`. Den Zugriff verwaltest du in den Einstellungen für **MCP und Programmieragenten**.

<p align="center">
<a href="assets/brand/document-search.png"><img src="assets/brand/document-search.png" width="48%" alt="Snapx öffnet Seite zwei eines fiktiven Gewächshaushandbuchs und markiert die gefundenen Wörter."></a>
<a href="assets/brand/offline-map.png"><img src="assets/brand/offline-map.png" width="48%" alt="Snapx zeigt einen öffentlichen Ort auf der integrierten Offline-Karte."></a>
</p>

### Von der Suche zur Aktion

Gib einen Befehl unter **Alle** ein und wähle das Ergebnis mit der Tastatur.

| Aufgabe | Probier es aus |
| --- | --- |
| Weltzeit, Countdown, Kalender | `time: Europe/London` · `timer 5m tea` · `calendar 2026-11` |
| CPU, RAM, Datenträger, Netzwerk | `cpu:` · `ram:` · `disk:` · `net:` |
| Prozesse finden oder beenden | `kill:` · `kill:cpu` · `kill: example-app` |
| Container prüfen, Logs anzeigen, Shell öffnen | `docker: web` · `podman: web` · `pd:` |
| Aktien, Indizes und Metalle ansehen | `st: NASDAQ:AAPL 1W` · `stocks: gold` |
| Rechnen, umrechnen und Funktionen zeichnen | `2^8 + 64` · `5 km to miles` · `100 USD to EGP` · `graph x^2 - 4 = 0` |

<p align="center">
<a href="assets/brand/world-clock.png"><img src="assets/brand/world-clock.png" width="48%" alt="Snapx zeigt die aktuelle Uhrzeit in London."></a>
<a href="assets/brand/quick-search.png"><img src="assets/brand/quick-search.png" width="48%" alt="Der Snapx-Launcher berechnet unter Linux einen per Tastatur eingegebenen Ausdruck."></a>
</p>

[Alle Schnellsuchbefehle ansehen](#commands) · [Beispiele für Desktop-Aktionen](#desktop-actions)

<a id="graphing"></a>

### Kurven und 3D-Flächen zeichnen

Gib `graph x^2 - 4 = 0` ein, um die Kurve zu zeichnen und die numerisch bestimmten Nullstellen bei etwa −2 und 2 zu sehen. Ziehe zum Verschieben und scrolle zum Zoomen.

Gib `z = x^2 + y^2` ein, um eine 3D-Fläche zu zeichnen. Ziehe, um sie zu drehen. Über **Graph kopieren** oder **Graph speichern** exportierst du beide Darstellungen als PNG.

<p align="center">
<a href="assets/brand/graph-2d.png"><img src="assets/brand/graph-2d.png" width="48%" alt="Snapx zeichnet die Kurve x² − 4 und markiert die Nullstellen bei −2 und 2."></a>
<a href="assets/brand/graph-3d.png"><img src="assets/brand/graph-3d.png" width="48%" alt="Snapx zeigt die drehbare 3D-Fläche z = x² + y²."></a>
</p>

### Währungen umrechnen und Märkte verfolgen

Gib `100 USD to EGP` ein, um US-Dollar zum verfügbaren Kurs in ägyptische Pfund umzurechnen. Mit `stocks: gold` siehst du den Gold-Spotpreis im Diagramm. `st: NASDAQ:AAPL 1W` öffnet den Wochenchart für die Apple-Aktie. Wechsle zwischen **1D**, **1W** und **1M**, um Kursbewegungen zu vergleichen.

<p align="center">
<a href="assets/brand/currency-conversion.png"><img src="assets/brand/currency-conversion.png" width="48%" alt="Snapx rechnet 100 US-Dollar mit einem Beispielkurs in ägyptische Pfund um."></a>
<a href="assets/brand/market-tracking.png"><img src="assets/brand/market-tracking.png" width="48%" alt="Snapx zeigt ein Diagramm für den Gold-Spotpreis mit Beispieldaten."></a>
</p>

*Wechselkurs und Marktpreise in diesen Screenshots sind Beispieldaten.*

<a id="desktop-actions"></a>

### Einstellungen finden, Apps öffnen und Aktionen ausführen

Gib unter **Alle** `DNS` ein, um den Bereich Netzwerk in den macOS-Systemeinstellungen zu finden. Über **Apps** findest und öffnest du installierte Programme. Mit `restart` findest du die Aktion zum Neustarten, die eine Bestätigung erfordert.

<p align="center">
<a href="assets/brand/system-settings.png"><img src="assets/brand/system-settings.png" width="48%" alt="DNS-Suche zeigt den Netzwerkbereich der Systemeinstellungen"></a>
<a href="assets/brand/app-search.png"><img src="assets/brand/app-search.png" width="48%" alt="Der Reiter Apps zeigt fiktive Alder-Apps"></a>
</p>

<p align="center">
<a href="assets/brand/system-actions.png"><img src="assets/brand/system-actions.png" width="48%" alt="Neustart-Aktion mit Abfrage zur Bestätigung"></a>
</p>

Mit `kill:` findest du laufende Apps und wechselst zwischen der Sortierung nach RAM- und CPU-Auslastung. Mit `ram:` siehst du den Speicherverbrauch pro App.

<p align="center">
<a href="assets/brand/process-search.png"><img src="assets/brand/process-search.png" width="48%" alt="kill: zeigt fiktive Apps und die Sortierung nach CPU-Auslastung"></a>
<a href="assets/brand/memory-monitor.png"><img src="assets/brand/memory-monitor.png" width="48%" alt="ram: zeigt beispielhaften Speicherverbrauch fiktiver Apps"></a>
</p>

*Die Screenshots zeigen fiktive Apps und Beispielwerte für Prozesse.*

<a id="benchmarks"></a>

## Suchbenchmarks

Alle Zeilen verwenden **EmbeddingGemma-2-Q8-Vektoren und Stichwortsuche** mit demselben Build und Suchindex. In der Ausgangskonfiguration sind D3 Lite und Smart Filters deaktiviert. Hit@1 und Hit@5 geben an, wie häufig eine relevante Datei auf Platz eins oder unter den ersten fünf Treffern erscheint. Gemessen wurden die **480 beantwortbaren Anfragen** der englisch-arabischen Entwicklungssuite mit 848 Anfragen.

| Entscheidungsmodell D3 Lite | Smart Filters | Hit@1 | Hit@5 |
| --- | --- | ---: | ---: |
| Aus (Basis) | Aus | 39.79% | 87.71% |
| An | Aus | 43.96% | **88.12%** |
| Aus | An | 58.75% | 83.75% |
| An | An | **61.25%** | 83.96% |

**D3 Lite ohne Smart Filters** erhöhte Hit@1 von 39,79 % auf 43,96 %. **Smart Filters ohne D3 Lite** erhöhten Hit@1 auf 58,75 %, während Hit@5 sank. Mit beiden Funktionen erreichte Hit@1 in diesem Vergleich den höchsten Wert von 61,25 %.

**Spätere Optimierung des Suchablaufs.** Mit D3 Lite und Smart Filters in beiden Builds stieg Hit@1 von **61,25 % auf 62,29 %** und Hit@5 von **83,96 % auf 88,33 %**. Beide Builds lieferten bei 162 von 168 Anfragen ohne passende Antwort Ergebnisse.

**Separater macOS-Benchmark:** Die synthetische Suite `en-ar-v1` mit 480 Anfragen erreichte **90,18 % Hit@1 / 93,38 % Hit@5** mit lokalen Embeddings auf Metal, Balanced-Modus und **deaktivierter Entscheidungsunterstützung**. Jede Anfrage ohne passende Antwort lieferte dennoch ein Ergebnis. Diese andere Suite belegt keinen Anstieg von 40 % auf 90 % durch Entscheidungsmodelle. Die Suchmetriken messen keine Genauigkeit der Gesichtserkennung.

**Dateisuche in fünf Sprachen:** Eine separate Entwicklungssuite mit 1.000 Anfragen (890 beantwortbar) verbesserte sich nach Änderungen an Anfrageplanung und Suche von **51,12 % auf 68,54 % Hit@1** und von **67,87 % auf 80,67 % Hit@5**. Das Archiv enthält Engine- und GTK-Messungen sowie die ursprünglichen JSON-Zusammenfassungen.

[Benchmark-Archiv](benchmarks/README.md) · [Einstellungen und Quellberichte](benchmarks/search-quality.md) · [Benchmark ausführen](benchmarks/running.md)

<a id="install"></a>

## Aus dem Quellcode installieren

Lade den Quellcode über **Code → Download ZIP** herunter. Entpacke das Archiv und öffne ein Terminal im Ordner mit dem Makefile. Alternativ kannst du die HTTPS-Adresse im Menü **Code** kopieren und das Repository klonen.

Führe die Befehle im Hauptverzeichnis deiner Arbeitskopie aus. Installiere Rust über rustup, damit die in [rust-toolchain.toml](rust-toolchain.toml) festgelegte Version ausgewählt wird.

### Linux

Installiere unter Debian und Ubuntu die folgenden Build-Werkzeuge und Desktop-Abhängigkeiten. Verwende unter anderen Distributionen die entsprechenden Pakete.

```sh
sudo apt install build-essential git cmake ninja-build pkg-config libgtk-4-dev libshumate-dev \
  ffmpeg poppler-utils unzip catdoc libvips-tools libarchive-tools
scripts/build-llama.sh
make install
```

### macOS 13+ mit Apple Silicon

Installiere die Xcode Command Line Tools, CMake, Ninja, pkg-config und conda (Miniconda oder Anaconda). Führe dann folgende Befehle aus.

```sh
make macos-gtk
scripts/build-llama.sh
make install
```

Wähle beim ersten Start im Einrichtungsassistenten die gewünschten Ordner und Funktionen aus und lass Snapx deine Dateien indizieren. Bei der Einrichtung können Modelle und Hilfsprogramme heruntergeladen werden. Öffne **Snapx** unter Linux über das Anwendungsmenü. Unter macOS wird **Snapx.app** in `~/Applications` installiert. Mit `make uninstall` entfernst du die Anwendung und behältst Einstellungen und Index.

Installiere für OCR und Gesichtsindexierung zuerst [uv](https://docs.astral.sh/uv/getting-started/installation/) und aktiviere die Funktionen im Einrichtungsassistenten. Unter Debian und Ubuntu ermöglichen `libgtk-4-media-gstreamer` und `gstreamer1.0-libav` die Medienwiedergabe in der App.

<a id="architecture"></a>

## So funktioniert die Suche

```mermaid
flowchart TB
  subgraph indexing["Ausgewählte Ordner indexieren"]
    F["Geänderte Dateien lesen"] --> E["Text, OCR, Seiten und Mediensegmente"]
    E --> V["EmbeddingGemma 2 über llama.cpp"]
    E --> I[("SQLite-Volltext und Vektoren")]
    V --> I
    E -.-> D["YuNet und SFace"]
    D --> G[("Lokale Gesichtsgruppen")]
  end
  subgraph search["Während der Eingabe"]
    Q["Launcher oder CLI"] --> P["Befehlsanbieter"]
    Q --> H["Dateianfrage und Filter"]
    API["MCP"] --> H
    H -.-> VQ["Anfragevektor berechnen oder wiederverwenden"]
    VQ --> R
    Q -.-> FQ["Gesichtssuche"]
    FQ --> FH["Passende Gesichter"]
    H -.-> M["Entscheidungsmodell<br/>D3 Lite Q8_0"]
    H --> R["Treffer ordnen und Fundstellen ermitteln"]
    M --> SF["Intelligente Filter<br/>Dateityp · Änderungsdatum"]
    SF -.->|"Anwenden oder vorschlagen"| R
    M -.->|"Treffer verfeinern"| R
    R --> O["Ergebnis, Vorschau oder Aktion"]
    P --> O
    FH --> O
  end
  I --> R
  G --> FH
```

**Einmal indexieren, mehrfach suchen.** Snapx verarbeitet neue und geänderte Dateien. Beim Verschieben einer unveränderten Datei aktualisiert es den Pfad. SQLite FTS5 indexiert Namen und Text einschließlich OCR. EmbeddingGemma 2 erzeugt Vektoren für Textstellen, Bilder, Videoframes und Audiosegmente, die sich mit Text oder einem Bild finden lassen. Seitenzahl, Codezeile oder Zeitposition bleiben beim Treffer erhalten.

**Der passende Weg für jede Eingabe.** Eine Rechnung geht direkt an den Rechner. Bei der Dateisuche wendet Snapx Filter an, kombiniert Wort- und Vektortreffer und verwendet passende Anfragevektoren und Index-Snapshots erneut.

**D3 Lite Q8_0** interpretiert die Suchabsicht und kann potenzielle Treffer verfeinern. Aus deiner Formulierung schlägt es **intelligente Filter** vor. In „PDF-Budgetbericht, letzte Woche geändert“ erkennt es zum Beispiel Dateityp und Zeitraum. Mit **Semantische Filter anwenden** kann Snapx die Suche anhand dieser Vorgaben eingrenzen. Im ausgewogenen Modus bleiben die abgeleiteten Filter Vorschläge, und andere mögliche Treffer bleiben berücksichtigt.

**Personen lokal finden.** Bei aktivierter Gesichtsindexierung erkennt YuNet Gesichter, SFace erzeugt Merkmalsvektoren aus ausgerichteten Bildausschnitten. Snapx gruppiert ähnliche Gesichter in einem eigenen lokalen Index. Gib einer Gruppe einen Namen oder suche mit einem Gesichtsbild nach Fotos, Dokumentseiten und Videoframes.

## Datenschutz

Mit lokalen Modellen laufen Indizierung und Suche auf deinem Gerät. Snapx erfordert kein Konto und erfasst keine Telemetriedaten. Ein Embedding-Server in deinem privaten Netzwerk empfängt die Suchanfragen und Dateiinhalte, die er verarbeitet. Ein entsprechend konfiguriertes externes Entscheidungsmodell kann Suchanfragen und Auszüge aus dem Index erhalten. Verbundene MCP-Clients können Ergebnisse an ihre eigenen Anbieter senden.

Börsenkurse, Wechselkurse und Webkürzel greifen bei einer entsprechenden Anfrage auf ihre Onlinedienste zu.

<a id="commands"></a>

## Schnellsuche und Befehle

Für Launcher-Befehle beginne unter **Alle**. Suche nach Dateinamen oder Inhalt, füge ein Bild ein oder öffne einen Pfad wie `~/Documents/`. Kategorien und Dateifilter grenzen nach Typ, Endung, Ordner, Größe oder Datum ein. Ein Ausdruck wie `PDFs modified last week` beschreibt Dateifilter. Wähle ein Ergebnis für Vorschau und Aktionen. Die Eingabetaste öffnet oder kopiert das Ergebnis beziehungsweise führt die Aktion aus.

| Eingabe | Funktion |
| --- | --- |
| `code: retry` · `note: meeting` · `notes:` · `nt:` | Durchsucht indizierten Quellcode oder eingerichtete Obsidian- und Joplin-Quellen. Die Kategorien Notizen und Code bieten dieselben Suchbereiche. |
| `location: Cairo` · `photos-in:` · `photos in:` · `موقع:` · `الموقع:` · `صور-في:` · `صور في:` | Findet Orte oder Fotos mit GPS-Daten. Gib nach dem Präfix einen Ort an. Foto-Suchphrasen akzeptieren auch ein Leerzeichen vor dem Ort. |
| `tm: Cairo` · `time: Europe/London` · `tm` · `time` | Zeigt die aktuelle Uhrzeit für eine Stadt, Region oder IANA-Zeitzone. Die Eingabetaste kopiert sie. |
| `2 + 2` · `= 10 / 2` · `calc 10 / 2` · `5 km to miles` · `100 USD to EGP` · `base 255 to hex` · `graph x^2 - 4 = 0` · `z = x^2 + y^2` | Rechnet, konvertiert Einheiten, Währungen und Ganzzahlbasen und zeichnet 2D-Kurven oder 3D-Flächen. Gib den Ausdruck direkt, mit einem Gleichheitszeichen oder mit `calc` und Leerzeichen ein. Währungsumrechnung benötigt verfügbare Kurse. |
| `cpu:` · `ram:` · `disk:` · `net:` | Zeigt CPU-, Speicher-, Datenträger- und Netzwerknutzung. macOS zeigt sichtbare TCP-/UDP-Verbindungen und aktuelle Datenraten. Unter Linux erfordern Datenraten pro Prozess NetHogs und Mitschnittberechtigungen. |
| `kill:` · `kill` · `kill:ram` · `kill:cpu` · `kill example-app` · `kill 1234` | Sucht Prozesse nach Name oder PID oder sortiert nach RAM oder CPU. Nach `kill` und einem Leerzeichen oder Doppelpunkt funktionieren `ram`, `--ram`, `-r` beziehungsweise `cpu`, `--cpu`, `-c`. Das Aktivieren einer Beenden-Zeile sendet SIGTERM. |
| `docker: web` · `dk:` · `podman: web` · `pd:` | Listet laufende Container und filtert bei Bedarf nach Name, Image oder ID. Aktiviere Docker oder Podman getrennt unter Einstellungen → Container. Snapx benötigt das jeweilige CLI und die laufende Engine. Die Vorschau zeigt Status, Ports und verfügbare CPU-/RAM-Werte. Die Aktionen zeigen Logs, öffnen eine Shell, stoppen den Container oder starten ihn neu. |
| `stocks: AAPL` · `stock: US:AAPL` · `st: NASDAQ:AAPL 1W` · `stocks: gold` | Sucht Aktien, Indizes und Spotmetalle. Verwende ein Kürzel, `VENUE:TICKER` für einen Handelsplatz oder `COUNTRY:TICKER` zur Eingrenzung nach Land. Der Chart zeigt Kurse und prozentuale Änderungen, soweit Marktdaten verfügbar sind. Zeiträume sind `1D` / `day` / `today`, `1W` / `week` / `weekly` und `1M` / `month` / `monthly`. |
| `:smile` · `emoji heart` · `emoji recent` · `symbol` · `symbols` · `emoticon` · `emoticons` | Sucht und kopiert Emoji, Symbole und Emoticons. Auf das einleitende `:` folgt ein Suchwort. |
| `cb` · `clipboard` · `cb recent` · `cb pause` · `cb resume` · `cb status` | Durchsucht den lokalen Zwischenablageverlauf oder steuert die Aufzeichnung, wenn sie aktiviert ist. Lang- und Kurzform akzeptieren dieselben Wörter. |
| `notes` · `notes meeting` · `note new Check the greenhouse` · `snip` · `snippet` · `snippets edit` · `links` · `links edit` · `buffer` | Durchsucht oder erstellt lokale Snapx-Notizen, sucht Textbausteine und Schnelllinks mit zusätzlichen Suchwörtern, bearbeitet sie oder öffnet den Dateipuffer. `Ctrl+B` fügt die markierte Datei hinzu oder entfernt sie. |
| `timer 5m tea` · `timer status` · `timer cancel tea` · `calendar 2026-11` · `date in 2 days` · `events` · `event add 2026-11-30 Demo` · `reminders` | Startet, prüft oder beendet einen Sitzungstimer. Zeigt einen Kalender, berechnet ein Datum, listet oder erstellt Termine und zeigt Erinnerungen. Erinnerungen lassen sich in einem Termin anlegen. |
| `g` · `ddg` · `yt` · `gh` · `wiki` · `maps` · `define` | Setze ein Leerzeichen und Suchbegriffe hinter das Webkürzel, etwa `wiki greenhouse`. Weitere Kürzel lassen sich konfigurieren. |
| `sh: echo hello` · `ag: Explain this example` · `agent: Explain this example` | Führt einen Shell-Befehl im Terminal aus oder übergibt eine Anfrage an den Standardagenten von Omarchy, wenn die Integration verfügbar ist. Diese Anfragen stehen im lokalen Verlauf. |
| `backup export /tmp/demo.zip` · `backup restore /tmp/demo.zip` | Exportiert Launcher-Daten oder öffnet die Prüfung einer Sicherung vor der Wiederherstellung. Gib einen absoluten Pfad an. |

Snapx fragt nach Bestätigung beim Wiederherstellen einer Sicherung, Löschen von Terminen, Schnelllinks oder Zwischenablageeinträgen, Leeren des Zwischenablageverlaufs sowie beim Abmelden, Neustart, Herunterfahren und Schließen eines Fensters. Beim Beenden von Prozessen oder beim Stoppen und Neustarten von Containern genügt das Aktivieren des Ergebnisses oder der Schaltfläche.

<a id="compare"></a>

## Vergleich

**✅** dokumentiert, einschließlich optionaler Funktionen · **—** in den verlinkten Quellen nicht bestätigt. **Fotos** steht für die Suche nach Bildinhalten. **Audio / Video** umfasst durchsuchbare Szenen, Ton oder Transkripte. **Gesichter** steht für Gruppierung und Suche.

### Suchfunktionen

| Werkzeug | Plattformen | Namen / Pfade | Dateitext | Bedeutung | OCR | Fotos | Audio / Video | Gesichter | Offline-Karten | MCP |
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

### Launcher-Aktionen

| Werkzeug | Apps starten | Zwischenablage | Rechner | Prozesse beenden | Container |
| --- | :---: | :---: | :---: | :---: | :---: |
| **Snapx** | ✅ | ✅ | ✅ | ✅ | ✅ |
| [Magpie](https://github.com/newdee/magpie) | ✅ | ✅ | ✅ | ✅ | — |
| [Albert](https://albertlauncher.github.io/) | ✅ | ✅ | ✅ | — | — |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | ✅ | — | ✅ | ✅ | — |
| [Vicinae](https://docs.vicinae.com/) | ✅ | ✅ | ✅ | — | — |
| [Flow Launcher](https://www.flowlauncher.com/) | ✅ | — | ✅ | — | — |
| [Ulauncher](https://ulauncher.io/) | ✅ | — | — | — | — |

DigUp dokumentiert OCR unter macOS. Recoll kann Audio über eine optionale Transkription durchsuchen. KRunner nutzt Baloo für die Suche in Dateitexten. Flow Launcher hängt vom eingerichteten Suchdienst ab. Die Tabellen zeigen dokumentierte Funktionen und offizielle Integrationen.

[MIT-Lizenz](LICENSE) · [Lizenzhinweise zu Drittanbietern](THIRD_PARTY_NOTICES.md)

## Besonderer Dank

Ein besonderer Dank gilt den Maintainerinnen, Maintainern und Mitwirkenden von **Recall**. Ihr quelloffenes Projekt legte den Grundstein für Snapx und machte diese Arbeit möglich. [Recall auf GitHub](https://github.com/pdstn12/Recall)
