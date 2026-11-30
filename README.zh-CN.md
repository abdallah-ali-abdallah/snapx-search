# Snapx — 一搜即得

<img src="app/data/snapx-logo.png" width="96" alt="Snapx">

[English](README.md) · [العربية](README.ar.md) · [简体中文](README.zh-CN.md) · [Deutsch](README.de.md) · [Français](README.fr.md)

**记得一句话，就能找到它所在的页面、照片或录音片段。**

[安装](#install) · [搜索原理](#architecture) · [启动器命令](#commands) · [工具对比](#compare)

Snapx 是适用于 Linux 和 macOS 的开源桌面搜索工具，也能通过键盘启动应用。描述你记得的内容，输入原文片段，或直接搜索文件名。Snapx 会在你选定的文件夹内搜索文档、扫描件、屏幕截图、照片、音频和视频的内容。

<p align="center"><img src="assets/brand/document-search.png" width="850" alt="Snapx 打开虚构温室手册的第二页，并高亮显示匹配的词语。"></p>

## 试试这样搜

| 输入 | Snapx 可以找到 |
| --- | --- |
| `如何重置温室的定时器` | 手册中的相关段落，并在预览中显示对应的 PDF 页面 |
| `DEMO-014` | 文档或扫描件识别文本中的确切编号 |
| `砖墙旁的一辆黄色自行车` | 画面符合描述的照片 |
| `钢琴声之后响起掌声` | 录音中的相关片段，并从匹配位置附近开始播放 |

可以按含义或关键词搜索，再按文件类型筛选。用 `code:` 搜索选定的源代码文件夹，用 `note:` 搜索已配置的 Obsidian 和 Joplin 笔记。启动器还能打开已安装的应用，并搜索剪贴板历史记录。代理可以通过 `snapx mcp`，使用本地标准输入和输出来搜索同一批已配置的文件夹。可在设置的 **MCP & 编码器** 页面管理访问权限。

<a id="install"></a>

## 从源码安装

在 **Code → Download ZIP** 下载并解压源码，然后在包含 Makefile 的目录中打开终端。也可以从 **Code** 菜单复制 HTTPS 地址，通过 Git 克隆仓库。

在源码副本的根目录运行命令。通过 rustup 安装 Rust，即可自动选用 [rust-toolchain.toml](rust-toolchain.toml) 指定的版本。

### Linux

在 Debian 和 Ubuntu 上安装以下构建工具和桌面依赖。其他发行版请安装对应的软件包。

```sh
sudo apt install build-essential git cmake ninja-build pkg-config libgtk-4-dev libshumate-dev \
  ffmpeg poppler-utils unzip catdoc libvips-tools libarchive-tools
scripts/build-llama.sh
make install
```

### Apple 芯片 Mac（macOS 13 或更高版本）

安装 Xcode 命令行工具、CMake、Ninja、pkg-config 和 conda（Miniconda 或 Anaconda），然后运行以下命令。

```sh
make macos-gtk
scripts/build-llama.sh
make install
```

首次启动时，在设置向导中选择文件夹和所需功能，然后等待 Snapx 建立索引。设置过程可能会下载模型和辅助工具。在 Linux 上可从应用菜单打开 **Snapx**。macOS 安装程序将 **Snapx.app** 放在 `~/Applications` 中。运行 `make uninstall` 可卸载应用并保留设置和索引。

如需 OCR 和人脸索引，请先安装 [uv](https://docs.astral.sh/uv/getting-started/installation/)，再在设置向导中启用这些功能。在 Debian 和 Ubuntu 上，安装 `libgtk-4-media-gstreamer` 和 `gstreamer1.0-libav` 可支持应用内媒体播放。

<a id="architecture"></a>

## 搜索原理

```mermaid
flowchart TB
  subgraph indexing["索引选定文件夹"]
    F["读取新增或改动的文件"] --> E["文本、OCR、页面及音视频片段"]
    E --> V["通过 llama.cpp 运行 EmbeddingGemma 2"]
    E --> I[("SQLite 全文索引与向量")]
    V --> I
    E -.-> D["YuNet 与 SFace"]
    D --> G[("本地人脸分组")]
  end
  subgraph search["输入查询"]
    Q["启动器或 CLI"] --> P["执行命令"]
    Q --> H["文件查询和筛选"]
    API["MCP"] --> H
    H -.-> VQ["生成或复用查询向量"]
    VQ --> R
    Q -.-> FQ["人脸搜索"]
    FQ --> FH["匹配的人脸"]
    H -.-> M["可选决策模型"]
    H --> R["排序并定位匹配项"]
    M -.-> R
    R --> O["结果、预览或操作"]
    P --> O
    FH --> O
  end
  I --> R
  G --> FH
```

**建好索引，反复查找。** Snapx 将新增和修改的文件加入队列。移动未改动的文件时，只需更新路径。SQLite FTS5 为文件名和文本建立索引，包括 OCR 识别出的文字。EmbeddingGemma 2 将段落、图像、视频帧和音频片段编码为向量，可用文字或图片查找。每个结果都保留对应页码、代码行或播放时间。

**按查询选择处理路径。** 算式直接交给计算器。搜索文件时，引擎先应用筛选条件，再结合关键词和向量匹配，并复用兼容的查询向量和索引快照。启用 D3 Lite 等可选决策模型后，模型可帮助理解意图或细化候选结果。在均衡模式下，推断出的筛选条件只作建议，潜在匹配项仍会保留。

**在本机查找人物。** 启用人脸索引后，YuNet 检测人脸，SFace 对裁剪并对齐的人脸提取特征。Snapx 在独立的本地索引中对相似面孔进行分组。你可以给分组命名，也可以用一张脸的图片查找匹配的照片、文档页面和视频帧。

## 隐私

使用本地模型时，索引和搜索均在你的设备上执行。Snapx 无需账户，也不收集遥测数据。部署在专用网络中的嵌入模型服务器会收到需要处理的查询和文件内容。若配置了远程决策模型，它可能收到查询和索引中的文本摘录。已连接的 MCP 客户端也可能把结果发送给其服务提供商。

查询股票行情或汇率，以及使用网页快捷搜索时，Snapx 会访问相应的在线服务。

<a id="commands"></a>

## 快速搜索命令参考

使用启动器命令时，先选择 **全部**。搜索文件时，可以输入文件名或内容、粘贴图片，或浏览 `~/Documents/` 等路径。分类和文件筛选器可以按类型、扩展名、文件夹、大小或日期缩小范围。像 `PDFs modified last week` 这样的语句描述的是文件筛选条件。选择结果可查看预览和可用操作，按 Enter 打开、复制或执行所选操作。

<p align="center"><img src="assets/brand/quick-search.png" width="780" alt="Linux 上的 Snapx 启动器正在计算通过键盘输入的表达式。"></p>

| 输入 | 用途 |
| --- | --- |
| `code: retry` · `note: meeting` · `notes:` · `nt:` | 搜索已索引的代码，或已配置的 Obsidian 和 Joplin 来源。“笔记”和“代码”分类也提供相同的搜索范围。 |
| `location: Cairo` · `photos-in:` · `photos in:` · `موقع:` · `الموقع:` · `صور-في:` · `صور في:` | 查找地点或搜索带 GPS 坐标的照片。在前缀后输入地点。照片搜索短语也可以用空格连接地点。 |
| `tm: Cairo` · `time: Europe/London` · `tm` · `time` | 查询城市、地区或 IANA 时区的当前时间。按 Enter 复制显示的时间。 |
| `2 + 2` · `= 10 / 2` · `calc 10 / 2` · `5 km to miles` · `10 USD to EUR` · `base 255 to hex` · `graph x^2 - 4 = 0` · `z = x^2 + y^2` | 执行计算，换算单位、货币和整数进制，绘制二维曲线或三维曲面。可以直接输入表达式，也可以在前面加等号或 `calc` 加空格。货币换算需要可用汇率。 |
| `cpu:` · `ram:` · `disk:` · `net:` | 查看处理器、内存、磁盘或网络用量。macOS 显示可见的 TCP/UDP 连接及实时速率。Linux 的进程网络速率需要 NetHogs 和抓包权限。 |
| `kill` · `kill:ram` · `kill:cpu` · `kill example-app` · `kill 1234` | 按名称或 PID 查找进程，或按内存或 CPU 用量排序。`kill` 后可用空格或冒号接 `ram`、`--ram`、`-r` 或 `cpu`、`--cpu`、`-c`。激活终止进程的结果会发送 SIGTERM。 |
| `docker: web` · `dk:` · `podman: web` · `pd:` | 列出运行中的容器，可按名称、镜像或 ID 筛选。在“设置 → 容器”分别启用 Docker 或 Podman，并确保 Snapx 可以调用相应的 CLI 和运行中的引擎。预览显示状态、端口和可用的 CPU／内存数据，并提供查看日志、打开 shell、停止和重启操作。 |
| `stocks: AAPL` · `stock: US:AAPL` · `st: NASDAQ:AAPL 1W` · `st: gold` | 查询股票、指数和现货金属。直接输入代码，或用 `VENUE:TICKER` 指定交易所、用 `COUNTRY:TICKER` 限定国家。图表在行情数据可用时显示价格和涨跌幅。周期可写为 `1D` / `day` / `today`、`1W` / `week` / `weekly` 或 `1M` / `month` / `monthly`。 |
| `:smile` · `emoji heart` · `emoji recent` · `symbol` · `symbols` · `emoticon` · `emoticons` | 查找并复制表情、符号或颜文字。在开头的 `:` 后输入关键词。 |
| `cb` · `clipboard` · `cb recent` · `cb pause` · `cb resume` · `cb status` | 启用剪贴板历史后，可以浏览、搜索和控制本地记录。长短两种写法接受相同的参数。 |
| `notes` · `notes meeting` · `note new Check the greenhouse` · `snip` · `snippet` · `snippets edit` · `links` · `links edit` · `buffer` | 搜索或创建 Snapx 本地笔记，在代码片段或快捷链接命令后加关键词进行搜索，或打开编辑器、查看暂存的文件。按 `Ctrl+B` 添加或移除选中的文件。 |
| `timer 5m tea` · `timer status` · `timer cancel tea` · `calendar 2026-11` · `date in 2 days` · `events` · `event add 2026-11-30 Demo` · `reminders` | 启动、查看或取消本次会话的计时器。也可查看月历、计算日期、查看或创建事件、查看提醒。可在事件中添加提醒。 |
| `g` · `ddg` · `yt` · `gh` · `wiki` · `maps` · `define` | 在网页快捷词后加空格和搜索词，例如 `wiki greenhouse`。也可以配置其他快捷词。 |
| `sh: echo hello` · `ag: Explain this example` · `agent: Explain this example` | 在终端中运行 shell 命令，或在 Omarchy 集成可用时向默认代理发送提示。这些查询会保存在本地历史中。 |
| `backup export /tmp/demo.zip` · `backup restore /tmp/demo.zip` | 导出启动器数据，或先检查备份再恢复。请输入绝对路径。 |

恢复备份、删除事件、快捷链接或剪贴板条目、清空剪贴板历史，以及注销、重启系统、关机或关闭窗口时，Snapx 会要求确认。终止进程及停止或重启容器会在激活结果或按钮时执行。

<a id="compare"></a>

## 同类工具对比

本表对比功能有所重叠的桌面搜索工具与键盘启动器。项目链接指向各自的官方文档，核对日期为 2026 年 11 月 30 日。

| 工具 | 平台 | 文档列出的搜索方式 | 结果或预览 | 使用方式与集成 |
| --- | --- | --- | --- | --- |
| **Snapx** | Linux、macOS | 文件名、关键词、语义、文字识别、视觉和音频内容 | 在支持的情况下定位到匹配页、代码行或媒体时间点 | 键盘启动器、剪贴板历史、命令行、本地 MCP |
| [DigUp](https://github.com/ARahim3/DigUp) | macOS、Linux 和 Windows（后两者为测试版） | 文档、图像、音频和视频的关键词及多模态语义搜索。macOS 支持截图文字识别 | PDF 页码、代码行或媒体时间点 | 全局快捷键和命令行 |
| [Kensaku](https://github.com/yjid/kensaku) | Linux、macOS、Windows | 文件名、全文、文本语义及截图文字识别 | 预览 PDF、图像和文本，文档未说明能否定位到具体匹配处 | 启动器、桌面窗口、命令行、本地 MCP |
| [Sift](https://github.com/itstheraj/sift-search) | Linux（桌面集成需要 KDE Plasma 6） | 全文、文本语义、图片描述、文字识别及带时间戳的音视频转录 | 带时间戳的媒体结果 | KRunner、Dolphin 和命令行 |
| [FSearch](https://github.com/cboxdoerfer/fsearch) | Linux 和其他类 Unix 系统 | 文件名、路径、通配符、正则表达式及文件属性 | 返回文件和文件夹，文档未说明是否可以预览匹配处 | 桌面搜索窗口 |
| [Recoll](https://recoll.org/usermanual/usermanual.html) | Linux、macOS、Windows | 全文搜索包括电子邮件和附件。PDF 和图像可选用文字识别 | 文本摘录，兼容的查看器可按链接跳转到对应页面 | 桌面界面、命令行、Python API |
| [DocFetcher](https://docfetcher.sourceforge.io/) | Linux、macOS、Windows | 已索引的文档文本和部分媒体元数据 | 高亮显示匹配内容的文本预览 | 桌面搜索窗口 |
| [Ulauncher](https://ulauncher.io/) | Linux | 模糊匹配应用名称，并按路径浏览目录 | 打开应用、文件及目录，文档未说明是否可以预览匹配处 | 键盘启动器、快捷操作和扩展 |
| [Albert](https://albertlauncher.github.io/) | Linux、macOS | 通过插件搜索应用与文件 | 通过插件操作打开相应项目，文档未说明是否可以预览匹配处 | 键盘启动器、C++ 和 Python 插件 |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | Linux（KDE Plasma） | 应用名称、文件及 Baloo 索引的文本内容 | 打开文件和文件夹，文档未说明是否可以预览匹配处 | KDE 命令面板和插件 |
| [Vicinae](https://docs.vicinae.com/file-search) | Linux、macOS（测试版）、Windows | 通过 Linux 自带索引器、Spotlight、Everything 或 Windows Search 搜索文件 | 文件内容预览 | 键盘启动器、剪贴板历史、扩展、命令行 |
| [Flow Launcher](https://www.flowlauncher.com/) | Windows | 搜索应用和文件，能否搜索文本取决于后端 | 打开匹配文件，文档未说明是否可以预览匹配处 | 键盘启动器、插件、Everything 或 Windows Search |
| [Catfish](https://docs.xfce.org/apps/catfish/start) | Linux | 文件名、内容、日期和文件类型 | 文件列表 | 集成 Xfce 桌面 |
| [JustSearch](https://github.com/justsearch-app/justsearch) | Windows, Linux | 在文档和扫描件中按词搜索，可选语义检索 | 索引段落和源文件 | 选择文件夹、桌面应用和 MCP |
| [LocalSearch](https://github.com/neural-koala/LocalSearch) | Linux, macOS, Windows | 对文档内容进行词汇和语义检索 | 在预览中高亮匹配段落 | 文件类型和日期筛选 |
| [Magpie](https://github.com/newdee/magpie) | Linux, macOS, Windows | 本地文件、图像和书签 | 打开匹配的文件或已保存的条目 | 应用启动器和 GitHub 星标 |

[MIT 许可证](LICENSE) · [第三方许可声明](THIRD_PARTY_NOTICES.md)
