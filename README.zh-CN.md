# Snapx — 一搜即得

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

**把搜索意图变成有针对性的检索流程。**

Snapx 将**决策模型引导的筛选**与 **EmbeddingGemma 2 向量搜索**结合，在 Linux 和 macOS 上查找文件、页面和媒体片段。启用决策辅助后，**D3 Lite Q8_0** 帮助理解请求并细化候选结果。**智能筛选器**可应用文件类型、修改日期等支持的条件，再结合关键词和向量匹配对相关内容排序。

例如：`budget report PDF modified last week` → PDF 文件 + 修改日期筛选 + 对预算报告的语义搜索。启用 **Apply semantic filters** 可应用推断条件；Balanced 模式将这些条件保留为建议。

**也可以用图片搜索。** 将图片粘贴到搜索框，选择 **Similar images**，即可通过 EmbeddingGemma 2 进行以图搜图。启用人脸索引后，选择 **People** 匹配人脸，或选择 **Both** 查看两类结果。人脸识别使用 **YuNet + SFace**，并保存在独立的本地索引中。

[使用示例](#example-use-cases) · [基准测试](#benchmarks) · [安装](#install) · [搜索原理](#architecture) · [启动器命令](#commands) · [工具对比](#compare)

<a id="example-use-cases"></a>

## 使用示例

<a id="search"></a>

### 找到那一页、那一刻、那个人

按文件名、原文或自然语言描述搜索。可选择类别，也可按文件类型、日期和文件夹缩小范围。

| 搜索对象 | 试试这样搜 | 你会看到 |
| --- | --- | --- |
| **文档和扫描件** | `重置温室的定时器` · `DEMO-014` | 匹配的文档段落或 OCR 识别文字，可打开对应的 PDF 页面。 |
| **照片和截图** | `砖墙旁的一辆黄色自行车`，或直接粘贴图片 | 画面相似的照片、PDF 页面和视频帧。也可通过 OCR 搜索截图里的文字。 |
| **音频** | `钢琴声之后响起掌声` | 匹配的音频片段，可在时间点附近预听。 |
| **视频** | `一列火车驶进车站` | 匹配的画面或声音片段，可在预览中播放和跳转。 |
| **人物** | 附上一张人脸照片并选择 **人物**，或搜索自己添加的人名 | 在已索引的照片、PDF 页面和视频帧中查找同一张脸。先在设置中开启 **人脸索引**，即可在 **人物** 中命名或合并人脸分组。 |
| **地点和地图** | `location: Cairo` · `photos in Cairo` | 根据 GPS 元数据查找某个地点附近拍摄的已索引照片。输入 `30.0444, 31.2357` 这样的坐标，即可打开地图进行平移、缩放或导出。 |

**离线看地图。** 在设置的 **离线地图** 中下载所需国家的地图和地名数据，也可在地图预览中下载较小的区域。

用 `code:` 搜索指定的源码文件夹，用 `note:` 搜索 Obsidian 和 Joplin。启动器还能打开已安装的应用，并搜索剪贴板历史。代理可通过 `snapx mcp` 搜索已配置的文件夹。可在设置的 **MCP 与编程代理** 页面管理访问权限。

<p align="center">
<a href="assets/brand/document-search.png"><img src="assets/brand/document-search.png" width="48%" alt="Snapx 打开虚构温室手册的第二页，并高亮显示匹配的词语。"></a>
<a href="assets/brand/offline-map.png"><img src="assets/brand/offline-map.png" width="48%" alt="Snapx 在内置离线地图上预览公共地点。"></a>
</p>

### 从搜索到操作

在 **全部** 类别中输入命令，再用键盘选择结果。

| 想做什么 | 试试这样输入 |
| --- | --- |
| 世界时间、倒计时、日历 | `time: Europe/London` · `timer 5m tea` · `calendar 2026-11` |
| CPU、内存、磁盘、网络 | `cpu:` · `ram:` · `disk:` · `net:` |
| 查找或终止进程 | `kill:` · `kill:cpu` · `kill: example-app` |
| 查看容器状态、日志或打开 Shell | `docker: web` · `podman: web` · `pd:` |
| 查看股票、指数和金属行情 | `st: NASDAQ:AAPL 1W` · `stocks: gold` |
| 计算、换算、绘图 | `2^8 + 64` · `5 km to miles` · `100 USD to EGP` · `graph x^2 - 4 = 0` |

<p align="center">
<a href="assets/brand/world-clock.png"><img src="assets/brand/world-clock.png" width="48%" alt="Snapx 显示伦敦的当地时间。"></a>
<a href="assets/brand/quick-search.png"><img src="assets/brand/quick-search.png" width="48%" alt="Linux 上的 Snapx 启动器正在计算通过键盘输入的表达式。"></a>
</p>

[查看全部快速搜索命令](#commands) · [桌面操作示例](#desktop-actions)

<a id="graphing"></a>

### 绘制方程曲线和三维曲面

输入 `graph x^2 - 4 = 0` 绘制曲线，可在 −2 和 2 附近看到数值求得的根。拖动可平移，滚动可缩放。

输入 `z = x^2 + y^2` 绘制三维曲面，拖动即可旋转。使用 **复制图形** 或 **保存图形**，可将任一图形导出为 PNG。

<p align="center">
<a href="assets/brand/graph-2d.png"><img src="assets/brand/graph-2d.png" width="48%" alt="Snapx 绘制 x² − 4 的曲线，并标出 −2 和 2 两个根。"></a>
<a href="assets/brand/graph-3d.png"><img src="assets/brand/graph-3d.png" width="48%" alt="Snapx 显示可旋转的 z = x² + y² 三维曲面。"></a>
</p>

### 货币换算和行情跟踪

输入 `100 USD to EGP`，按可用汇率将美元换算成埃及镑。输入 `stocks: gold` 查看现货黄金图表，或输入 `st: NASDAQ:AAPL 1W` 查看苹果股票的一周走势。可切换 **1D**、**1W** 和 **1M** 比较价格变化。

<p align="center">
<a href="assets/brand/currency-conversion.png"><img src="assets/brand/currency-conversion.png" width="48%" alt="Snapx 使用示例汇率将 100 美元换算为埃及镑。"></a>
<a href="assets/brand/market-tracking.png"><img src="assets/brand/market-tracking.png" width="48%" alt="Snapx 使用示例价格绘制现货黄金图表。"></a>
</p>

*截图中的汇率和市场价格均为示例数据。*

<a id="desktop-actions"></a>

### 查找系统设置、打开应用或执行操作

在 **全部** 中输入 `DNS`，即可找到 macOS 系统设置中的网络面板。用 **应用** 查找并打开已安装的应用。输入 `restart` 可找到重启操作，执行前需要确认。

<p align="center">
<a href="assets/brand/system-settings.png"><img src="assets/brand/system-settings.png" width="48%" alt="搜索 DNS 显示系统设置中的网络和 DNS"></a>
<a href="assets/brand/app-search.png"><img src="assets/brand/app-search.png" width="48%" alt="应用分类显示虚构的 Alder 应用"></a>
</p>

<p align="center">
<a href="assets/brand/system-actions.png"><img src="assets/brand/system-actions.png" width="48%" alt="启动器中的重启操作，需要确认"></a>
</p>

输入 `kill:` 查找正在运行的应用，并在内存和 CPU 排行间切换。输入 `ram:` 查看各应用的内存用量。

<p align="center">
<a href="assets/brand/process-search.png"><img src="assets/brand/process-search.png" width="48%" alt="kill: 显示虚构应用和 CPU 排序选项"></a>
<a href="assets/brand/memory-monitor.png"><img src="assets/brand/memory-monitor.png" width="48%" alt="ram: 显示虚构应用的示例内存用量"></a>
</p>

*截图中的应用名称和进程数据均为示例。*

<a id="benchmarks"></a>

## 搜索基准测试

所有配置均在同一版本和索引上使用 **EmbeddingGemma 2 Q8 向量与关键词搜索**。基线关闭了 D3 Lite 和智能筛选器。英语/阿拉伯语开发测试集共 848 个查询，Hit@1 和 Hit@5 分别统计其中 **480 个有答案的查询**在首位或前五位找到相关文件的比例。

| D3 Lite 决策模型 | 智能筛选器 | Hit@1 | Hit@5 |
| --- | --- | ---: | ---: |
| 关闭（基线） | 关闭 | 39.79% | 87.71% |
| 开启 | 关闭 | 43.96% | **88.12%** |
| 关闭 | 开启 | 58.75% | 83.75% |
| 开启 | 开启 | **61.25%** | 83.96% |

**仅开启 D3 Lite** 将 Hit@1 从 39.79% 提升到 43.96%。**仅开启智能筛选器** 将 Hit@1 提升到 58.75%，同时 Hit@5 有所下降。两者都开启时，Hit@1 达到本次对比的最高值 61.25%。

**后续检索流程优化。** 两个版本均开启 D3 Lite 和智能筛选器。优化后 **Hit@1 从 61.25% 提升到 62.29%**，**Hit@5 从 83.96% 提升到 88.33%**。两个版本均对 168 个无答案查询中的 162 个返回了结果。

**独立的 macOS 基准测试：** 包含 480 个查询的合成测试集 `en-ar-v1` 达到 **90.18% Hit@1 / 93.38% Hit@5**，使用 Metal 本地向量计算、Balanced 模式，且**关闭了决策辅助**。所有无答案查询仍返回结果。这是另一套测试集，不能证明决策模型带来了从 40% 到 90% 的提升。这些检索分数也不代表人脸识别准确率。

**五语言文件搜索：** 在另一套包含 1,000 个查询的开发测试集（890 个有答案）上，改进自然语言查询规划和检索后，**Hit@1 从 51.12% 提升到 68.54%**，**Hit@5 从 67.87% 提升到 80.67%**。存档包含引擎和 GTK 测量结果及原始 JSON 摘要。

[浏览基准测试存档](benchmarks/README.md) · [配置与来源报告](benchmarks/search-quality.md) · [运行基准测试](benchmarks/running.md)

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
    H -.-> M["决策模型<br/>D3 Lite Q8_0"]
    H --> R["排序并定位匹配项"]
    M --> SF["智能筛选<br/>文件类型 · 修改日期"]
    SF -.->|"应用或建议"| R
    M -.->|"细化候选结果"| R
    R --> O["结果、预览或操作"]
    P --> O
    FH --> O
  end
  I --> R
  G --> FH
```

**建好索引，反复查找。** Snapx 将新增和修改的文件加入队列。移动未改动的文件时，只需更新路径。SQLite FTS5 为文件名和文本建立索引，包括 OCR 识别出的文字。EmbeddingGemma 2 将段落、图像、视频帧和音频片段编码为向量，可用文字或图片查找。每个结果都保留对应页码、代码行或播放时间。

**按查询选择处理路径。** 算式直接交给计算器。搜索文件时，引擎先应用筛选条件，再结合关键词和向量匹配，并复用兼容的查询向量和索引快照。

**D3 Lite Q8_0** 理解搜索意图，并可细化候选结果。它会根据你的描述提出**智能筛选**条件。例如，“上周修改的 PDF 预算报告”包含文件类型和日期范围。开启**应用语义筛选**后，Snapx 可用这些条件缩小搜索范围。在均衡模式下，推断出的条件只作建议，其他潜在匹配仍可进入搜索结果。

**在本机查找人物。** 启用人脸索引后，YuNet 检测人脸，SFace 对裁剪并对齐的人脸提取特征。Snapx 在独立的本地索引中对相似面孔进行分组。你可以给分组命名，也可以用一张脸的图片查找匹配的照片、文档页面和视频帧。

## 隐私

使用本地模型时，索引和搜索均在你的设备上执行。Snapx 无需账户，也不收集遥测数据。部署在专用网络中的嵌入模型服务器会收到需要处理的查询和文件内容。若配置了远程决策模型，它可能收到查询和索引中的文本摘录。已连接的 MCP 客户端也可能把结果发送给其服务提供商。

查询股票行情或汇率，以及使用网页快捷搜索时，Snapx 会访问相应的在线服务。

<a id="commands"></a>

## 快速搜索命令参考

使用启动器命令时，先选择 **全部**。搜索文件时，可以输入文件名或内容、粘贴图片，或浏览 `~/Documents/` 等路径。分类和文件筛选器可以按类型、扩展名、文件夹、大小或日期缩小范围。像 `PDFs modified last week` 这样的语句描述的是文件筛选条件。选择结果可查看预览和可用操作，按 Enter 打开、复制或执行所选操作。

| 输入 | 用途 |
| --- | --- |
| `code: retry` · `note: meeting` · `notes:` · `nt:` | 搜索已索引的代码，或已配置的 Obsidian 和 Joplin 来源。“笔记”和“代码”分类也提供相同的搜索范围。 |
| `location: Cairo` · `photos-in:` · `photos in:` · `موقع:` · `الموقع:` · `صور-في:` · `صور في:` | 查找地点或搜索带 GPS 坐标的照片。在前缀后输入地点。照片搜索短语也可以用空格连接地点。 |
| `tm: Cairo` · `time: Europe/London` · `tm` · `time` | 查询城市、地区或 IANA 时区的当前时间。按 Enter 复制显示的时间。 |
| `2 + 2` · `= 10 / 2` · `calc 10 / 2` · `5 km to miles` · `100 USD to EGP` · `base 255 to hex` · `graph x^2 - 4 = 0` · `z = x^2 + y^2` | 执行计算，换算单位、货币和整数进制，绘制二维曲线或三维曲面。可以直接输入表达式，也可以在前面加等号或 `calc` 加空格。货币换算需要可用汇率。 |
| `cpu:` · `ram:` · `disk:` · `net:` | 查看处理器、内存、磁盘或网络用量。macOS 显示可见的 TCP/UDP 连接及实时速率。Linux 的进程网络速率需要 NetHogs 和抓包权限。 |
| `kill:` · `kill` · `kill:ram` · `kill:cpu` · `kill example-app` · `kill 1234` | 按名称或 PID 查找进程，或按内存或 CPU 用量排序。`kill` 后可用空格或冒号接 `ram`、`--ram`、`-r` 或 `cpu`、`--cpu`、`-c`。激活终止进程的结果会发送 SIGTERM。 |
| `docker: web` · `dk:` · `podman: web` · `pd:` | 列出运行中的容器，可按名称、镜像或 ID 筛选。在“设置 → 容器”分别启用 Docker 或 Podman，并确保 Snapx 可以调用相应的 CLI 和运行中的引擎。预览显示状态、端口和可用的 CPU／内存数据，并提供查看日志、打开 shell、停止和重启操作。 |
| `stocks: AAPL` · `stock: US:AAPL` · `st: NASDAQ:AAPL 1W` · `stocks: gold` | 查询股票、指数和现货金属。直接输入代码，或用 `VENUE:TICKER` 指定交易所、用 `COUNTRY:TICKER` 限定国家。图表在行情数据可用时显示价格和涨跌幅。周期可写为 `1D` / `day` / `today`、`1W` / `week` / `weekly` 或 `1M` / `month` / `monthly`。 |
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

**✅** 文档确认，包含可选功能 · **—** 链接中的文档未确认。**照片**指按画面内容搜索。**音视频**包含场景、声音或转录文本搜索。**人脸**指人脸分组和搜索。

### 搜索功能

| 工具 | 平台 | 名称和路径 | 文件全文 | 语义 | OCR | 照片 | 音视频 | 人脸 | 离线地图 | MCP |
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

### 启动器操作

| 工具 | 启动应用 | 剪贴板 | 计算 | 终止进程 | 容器 |
| --- | :---: | :---: | :---: | :---: | :---: |
| **Snapx** | ✅ | ✅ | ✅ | ✅ | ✅ |
| [Magpie](https://github.com/newdee/magpie) | ✅ | ✅ | ✅ | ✅ | — |
| [Albert](https://albertlauncher.github.io/) | ✅ | ✅ | ✅ | — | — |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | ✅ | — | ✅ | ✅ | — |
| [Vicinae](https://docs.vicinae.com/) | ✅ | ✅ | ✅ | — | — |
| [Flow Launcher](https://www.flowlauncher.com/) | ✅ | — | ✅ | — | — |
| [Ulauncher](https://ulauncher.io/) | ✅ | — | — | — | — |

DigUp 的文档列出了 macOS 上的 OCR。Recoll 的音频搜索使用可选的语音转文字。KRunner 使用 Baloo 搜索文件内容。Flow Launcher 依赖所配置的搜索后端。表格涵盖文档确认的功能和官方集成。

[MIT 许可证](LICENSE) · [第三方许可声明](THIRD_PARTY_NOTICES.md)

## 特别鸣谢

特别感谢 **Recall** 的维护者和贡献者。他们的开源项目为 Snapx 打下了基础，让这项工作得以开展。[GitHub 上的 Recall](https://github.com/pdstn12/Recall)
