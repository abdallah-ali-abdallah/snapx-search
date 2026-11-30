# Snapx — find it in a snap

<img src="app/data/snapx-logo.png" width="96" alt="Snapx">

[English](README.md) · [العربية](README.ar.md) · [简体中文](README.zh-CN.md) · [Deutsch](README.de.md) · [Français](README.fr.md)

**Jump from a remembered phrase to the page, photo, or moment it came from.**

[Install](#install) · [Inside the search engine](#architecture) · [Launcher commands](#commands) · [Compare tools](#compare)

Snapx is an open-source desktop search tool and keyboard launcher for Linux and macOS. Describe what you remember, search for exact wording, or type a filename. Snapx searches the folders you choose, including the contents of documents, scans, screenshots, photos, audio and video.

<p align="center"><img src="assets/brand/document-search.png" width="850" alt="Snapx opening page two of a fictional greenhouse manual with the matching words highlighted."></p>

## Try a search

| Type this | What Snapx can find |
| --- | --- |
| `how to reset the greenhouse timer` | A relevant passage in a manual, with the matching PDF page in the preview |
| `DEMO-014` | An exact identifier in a document or in text extracted from a scan |
| `a yellow bicycle beside a brick wall` | A matching photo based on its visual content |
| `piano followed by applause` | A matching section in a recording, with playback near the match |

Search by meaning or keywords, then narrow by file type. Use `code:` for selected source folders or `note:` for configured Obsidian and Joplin sources. The launcher also opens installed apps and provides searchable clipboard history. Agents can search the same configured folders over local stdio with `snapx mcp`. Manage access in **Settings → MCP & coding agents**.

<a id="install"></a>

## Install from source

Get the source with **Code → Download ZIP**, extract it, and open a terminal in the folder containing the Makefile. You can also clone the HTTPS URL from the **Code** menu.

Use the commands from the root of your checkout. Install Rust through rustup so it can select the version pinned in [rust-toolchain.toml](rust-toolchain.toml).

### Linux

For Debian and Ubuntu, install the build tools and desktop dependencies below. Other distributions use their equivalent packages.

```sh
sudo apt install build-essential git cmake ninja-build pkg-config libgtk-4-dev libshumate-dev \
  ffmpeg poppler-utils unzip catdoc libvips-tools libarchive-tools
scripts/build-llama.sh
make install
```

### macOS 13+ on Apple Silicon

Install the Xcode Command Line Tools, CMake, Ninja, pkg-config and conda (Miniconda or Anaconda). Then run:

```sh
make macos-gtk
scripts/build-llama.sh
make install
```

On first launch, choose the folders and features you want in the setup wizard, then let Snapx index your files. Setup may download models and helpers. On Linux, open **Snapx** from the applications menu. On macOS the source installer places **Snapx.app** in `~/Applications`. Use `make uninstall` to remove the application while keeping your settings and index.

For OCR and face indexing, install [uv](https://docs.astral.sh/uv/getting-started/installation/) before enabling those features in the setup wizard. On Debian and Ubuntu, add `libgtk-4-media-gstreamer` and `gstreamer1.0-libav` for in-app media playback.

<a id="architecture"></a>

## Inside the search engine

```mermaid
flowchart TB
  subgraph indexing["Indexing selected folders"]
    F["Read changed files"] --> E["Text, OCR, pages and media segments"]
    E --> V["EmbeddingGemma 2 via llama.cpp"]
    E --> I[("SQLite full text and vectors")]
    V --> I
    E -.-> D["YuNet + SFace"]
    D --> G[("Local face groups")]
  end
  subgraph search["As you type"]
    Q["Launcher or CLI"] --> P["Command provider"]
    Q --> H["File query and filters"]
    API["MCP"] --> H
    H -.-> VQ["Query embedding or cache"]
    VQ --> R
    Q -.-> FQ["Face search"]
    FQ --> FH["Face matches"]
    H -.-> M["Optional decision model"]
    H --> R["Rank and locate matches"]
    M -.-> R
    R --> O["Result, preview or action"]
    P --> O
    FH --> O
  end
  I --> R
  G --> FH
```

**Index once, search many times.** Snapx queues new and changed files. Moving an unchanged file updates its path. SQLite FTS5 indexes names and text, including OCR output. EmbeddingGemma 2 gives passages, images, video frames and audio segments vectors that a text or image query can match. Snapx retains the page, code line or media time alongside the result.

**Follow the shortest applicable path.** A calculation goes straight to its provider. For a file query, the engine applies eligible file filters, combines keyword and vector matches, and reuses compatible query embeddings and search snapshots. When enabled, a decision model such as D3 Lite helps interpret intent or refine candidates. Balanced mode treats inferred filters as suggestions so they cannot silently discard matches.

**Find people locally.** With face indexing enabled, YuNet detects faces and SFace encodes aligned crops. Snapx groups similar faces in a separate local index. Name a group yourself or search with a face image to revisit matching photos, document pages or video frames.

## Privacy

With local models, indexing and search run on your device. Snapx requires no account and collects no telemetry. An embedding server on your private network receives the queries and file content it processes. If configured, a remote decision model can receive queries and excerpts from the index. Connected MCP clients can also send results to their own providers.

Stock quotes, exchange rates and web shortcuts use their respective online services when requested.

<a id="commands"></a>

## Quick Search reference

Start in **All** for launcher commands. For files, search by filename or content, paste an image, or browse a path such as `~/Documents/`. Category chips and the file-filter controls narrow results by type, extension, folder, size or dates. A phrase like `PDFs modified last week` describes file filters. Select a result to see its preview and actions. Enter opens, copies or runs the selected action.

<p align="center"><img src="assets/brand/quick-search.png" width="780" alt="The real Snapx launcher evaluating a keyboard expression on Linux."></p>

| Type this | What it does |
| --- | --- |
| `code: retry` · `note: meeting` · `notes:` · `nt:` | Search indexed code or configured Obsidian and Joplin sources. The Notes and Code categories offer the same scopes. |
| `location: Cairo` · `photos-in:` · `photos in:` · `موقع:` · `الموقع:` · `صور-في:` · `صور في:` | Find a place or search photos with GPS metadata. Add a place after the prefix, or use the photo phrases with a space before the place. |
| `tm: Cairo` · `time: Europe/London` · `tm` · `time` | Look up a city, region or IANA time zone. Enter copies the displayed time. |
| `2 + 2` · `= 10 / 2` · `calc 10 / 2` · `5 km to miles` · `10 USD to EUR` · `base 255 to hex` · `graph x^2 - 4 = 0` · `z = x^2 + y^2` | Calculate, convert units or currencies, change integer base, and plot 2D graphs or 3D surfaces. The calculator takes a bare expression, a leading equals sign or `calc` followed by a space. Currency conversion needs available rates. |
| `cpu:` · `ram:` · `disk:` · `net:` | Show CPU, memory, disk activity or network usage. macOS exposes visible TCP/UDP connections and live rates. Linux per-process network rates need NetHogs and capture permissions. |
| `kill` · `kill:ram` · `kill:cpu` · `kill example-app` · `kill 1234` | Find a process by name or PID, or rank by RAM or CPU. `ram`, `--ram`, `-r` and `cpu`, `--cpu`, `-c` work after `kill` with a space or colon. Activating a termination row sends SIGTERM. |
| `docker: web` · `dk:` · `podman: web` · `pd:` | List running containers, optionally matching name, image or ID. Enable Docker or Podman separately in Settings → Containers, and make its CLI and running engine available to Snapx. The preview shows status, ports and available CPU/RAM samples. Row actions view logs, open a shell, stop or restart the container. |
| `stocks: AAPL` · `stock: US:AAPL` · `st: NASDAQ:AAPL 1W` · `st: gold` | Look up equities, indices and spot metals. Use a ticker, `VENUE:TICKER` for a specific exchange, or `COUNTRY:TICKER` to scope exchange lookup. The chart shows prices and percentage changes when market data is available. Select `1D` / `day` / `today`, `1W` / `week` / `weekly`, or `1M` / `month` / `monthly`. |
| `:smile` · `emoji heart` · `emoji recent` · `symbol` · `symbols` · `emoticon` · `emoticons` | Find or copy an emoji, symbol or emoticon. The leading `:` is followed by a keyword. |
| `cb` · `clipboard` · `cb recent` · `cb pause` · `cb resume` · `cb status` | Search, browse or control local clipboard history when enabled. The long and short forms take the same words. |
| `notes` · `notes meeting` · `note new Check the greenhouse` · `snip` · `snippet` · `snippets edit` · `links` · `links edit` · `buffer` | Search or create local Snapx notes, search snippets or quicklinks by adding words, edit them, or open the current file buffer. `Ctrl+B` adds or removes a selected file. |
| `timer 5m tea` · `timer status` · `timer cancel tea` · `calendar 2026-11` · `date in 2 days` · `events` · `event add 2026-11-30 Demo` · `reminders` | Start, inspect or cancel a session timer. Browse a calendar, calculate a date, list or add events, or review reminders. Add a reminder from an event. |
| `g` · `ddg` · `yt` · `gh` · `wiki` · `maps` · `define` | Follow a web shortcut with a space and search terms, such as `wiki greenhouse`. You can configure additional shortcuts. |
| `sh: echo hello` · `ag: Explain this example` · `agent: Explain this example` | Open a shell command in a terminal, or send a prompt to the default Omarchy agent when that integration is available. These queries are saved in local history. |
| `backup export /tmp/demo.zip` · `backup restore /tmp/demo.zip` | Export launcher data or review a backup before restoring. Supply an absolute path. |

Confirmation is required for backup restore, event or quicklink deletion, deleting or clearing clipboard history, and the system actions for logging out, restarting, shutting down or closing a window. Process termination and container Stop/Restart run when you activate their rows or buttons.

<a id="compare"></a>

## How it compares

This comparison covers desktop search tools and keyboard launchers with overlapping features. The project links lead to their own documentation, reviewed on 30 November 2026.

| Tool | Platforms | Documented search inputs | Result or preview | Access and integrations |
| --- | --- | --- | --- | --- |
| **Snapx** | Linux, macOS | Filename, keywords, semantic content, OCR, visual and audio content | Matching page, code line or media timestamp when available | Keyboard launcher, clipboard history, CLI, local MCP |
| [DigUp](https://github.com/ARahim3/DigUp) | macOS, Linux and Windows (beta on Linux and Windows) | Keywords and multimodal semantics for documents, images, audio and video. Screenshot OCR on macOS | PDF page, code line or media timestamp | Global shortcut and CLI |
| [Kensaku](https://github.com/yjid/kensaku) | Linux, macOS, Windows | Filename, full text, semantic text and screenshot OCR | PDF, image and text previews. Match-level navigation undocumented | Launcher, desktop window, CLI, local MCP |
| [Sift](https://github.com/itstheraj/sift-search) | Linux (KDE Plasma 6 for desktop integration) | Full text, semantic text, image descriptions, OCR, timestamped audio and video transcripts | Timestamped media hits | KRunner, Dolphin and CLI |
| [FSearch](https://github.com/cboxdoerfer/fsearch) | Linux and other Unix-like systems | Filenames and paths, wildcards, regular expressions and file attributes | File and folder results. Match-level preview undocumented | Desktop search window |
| [Recoll](https://recoll.org/usermanual/usermanual.html) | Linux, macOS, Windows | Full text including email and attachments. Optional OCR for PDFs and images | Text snippets and page links for compatible viewers | Desktop interface, CLI, Python API |
| [DocFetcher](https://docfetcher.sourceforge.io/) | Linux, macOS, Windows | Indexed document text and selected media metadata | Highlighted text preview | Desktop search window |
| [Ulauncher](https://ulauncher.io/) | Linux | Fuzzy app names and directory paths | Opens apps, files and directories. Match-level preview undocumented | Keyboard launcher, shortcuts and extensions |
| [Albert](https://albertlauncher.github.io/) | Linux, macOS | App and file search through plugins | Plugin actions open items. Match-level preview undocumented | Keyboard launcher, C++ and Python plugins |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | Linux (KDE Plasma) | App names, files and indexed text via Baloo | Opens files and folders. Match-level preview undocumented | KDE command bar and plugins |
| [Vicinae](https://docs.vicinae.com/file-search) | Linux, macOS (beta), Windows | Files via its own Linux index, Spotlight, Everything or Windows Search | File content preview | Keyboard launcher, clipboard history, extensions, CLI |
| [Flow Launcher](https://www.flowlauncher.com/) | Windows | Apps and files, including text depending on the search backend | Opens file results. Match-level preview undocumented | Keyboard launcher, plugins, Everything or Windows Search |
| [Catfish](https://docs.xfce.org/apps/catfish/start) | Linux | Filenames, file content, dates and file types | File list | Xfce desktop integration |
| [JustSearch](https://github.com/justsearch-app/justsearch) | Windows, Linux | Keyword and optional semantic search over documents and scans | Indexed passages and source files | Choice of folders, desktop app and MCP |
| [LocalSearch](https://github.com/neural-koala/LocalSearch) | Linux, macOS, Windows | Lexical and semantic document content | Highlighted passages in a preview pane | File type and date filters |
| [Magpie](https://github.com/newdee/magpie) | Linux, macOS, Windows | Search local files, images and bookmarks | Open matching files or saved items | App launcher and GitHub stars |

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
