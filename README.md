# BT Wind

> 纯下载，零打扰。用 Rust 写的原生 Windows BT + HTTP 下载器。

BT Wind 只做一件事：**把要下的东西稳稳下下来**。没有广告、没有账号、没有会员、没有捆绑推广，也没有塞进来的浏览器内核；界面、下载引擎和系统集成全部用 Rust 实现。

![BT Wind 空态首页](docs/screenshots/empty.png)

## 功能

- **添加任务**
  - 快捷栏粘贴 HTTP/HTTPS 下载直链、磁力链接或 40 位 BTv1 特征码，回车 / 点击「解析下载」即可开始。
  - 快捷栏下方可随时「更改位置」选择保存目录，默认跟随设置页中的下载目录；点击「恢复默认」即可切回。
  - 「新建下载」弹窗支持「链接 / 磁力」与「种子文件」两个标签页，可直接选择本地 `.torrent`，并可指定本次保存位置或恢复默认。
  - 支持把 `.torrent` 文件拖进窗口；当「新建下载」弹窗打开时，拖入会替换当前选中的种子文件。
- **HTTP / HTTPS 直链下载**
  - 自动探测文件名与大小（优先 `Content-Disposition`，其次最终 URL），并处理 Windows 非法文件名与同名文件。
  - 支持断点续传（`Range` 请求）、连接中断后重试、暂停 / 继续、全局下载限速与任务记录持久化。
  - 服务器未提供文件大小时仍可下载，进度区显示已下载量与「大小未知」。
- **任务管理**
  - 全部 / 正在下载 / 已完成 / 已暂停四个视图，按名称、特征码或下载链接实时搜索。
  - 任务卡片展示状态（获取信息、校验中、下载中、已完成、已暂停、出错、迁移中）、进度、下载 / 上传速度与剩余时间；HTTP 任务显示直链进度与文件信息。
  - 任务详情面板：实时进度、保存位置与「打开文件夹 / 迁移位置」、文件列表（每个文件的大小与完成度）、下载速度、已下载、剩余时间、文件大小、任务类型、文件数量；BT 任务额外显示上传速度、已上传、分享率、在线 / 累计节点与 Tracker 列表。
  - 暂停 / 继续、删除任务（可选同时删除已下载的文件，默认只删除任务记录）。
  - 打开已完成任务的所在文件夹（HTTP 单文件会在资源管理器中选中文件），或一键复制任务特征码 / 下载链接。
- **已下载资源迁移位置**
  - 已完成任务可在详情面板点击「迁移位置」，选择或输入新目录后，把已下载的文件（HTTP 单文件）或整个任务文件夹（BT 多文件）移动到新位置，并同步更新任务保存位置与持久化记录。
  - 迁移只针对已完成任务；目标位置已有同名文件或文件夹时会中止并提示，不会覆盖；新旧目录相同时不会重复移动。
  - 迁移在后台执行，期间任务保持可见并显示「迁移中」，相关操作按钮暂时禁用；完成后弹出结果提示。
- **设置**
  - 自定义下载目录（默认：系统「下载」目录下的 `BT Wind` 文件夹）。
  - 全局下载限速 / 上传限速（KB/s，0 表示不限速，保存后即时生效）。
  - 下载完成后自动停止做种（可关闭；默认开启）。
  - 自定义 BT 监听端口（0 表示自动分配）与 DHT 开关（修改后需重启应用生效）。
- **断点恢复**
  - BT 任务、HTTP 直链任务与断点信息持久化在数据目录，关闭后重新打开会自动恢复任务列表、下载进度与迁移后的保存位置。
- **原生界面**
  - `eframe / egui` 自绘界面，中文微软雅黑字体，DPI 自适应；最小窗口 1060 × 680。
  - 空态引导、拖放遮罩、搜索空态、提示 Toast、错误内联提示。
  - 快捷键：`Ctrl+N` 新建下载，`Esc` 关闭弹窗 / 详情面板。
- **完全本地**
  - 不登录、不上传遥测、不弹资讯；只在你主动下载时访问 BT 网络。

## 界面截图

| 任务列表与详情 | HTTP 直链下载与保存位置 |
| --- | --- |
| [![任务列表与详情](docs/screenshots/tasks.png)](docs/screenshots/tasks.png) | [![HTTP 直链下载](docs/screenshots/http.png)](docs/screenshots/http.png) |
| **迁移已下载资源位置** | **新建下载 · 链接 / 磁力** |
| [![迁移保存位置](docs/screenshots/migrate.png)](docs/screenshots/migrate.png) | [![新建下载](docs/screenshots/add-magnet.png)](docs/screenshots/add-magnet.png) |
| **快捷栏 · 自定义保存位置** | **新建下载 · 自定义保存位置** |
| [![快捷栏保存位置](docs/screenshots/quick-custom.png)](docs/screenshots/quick-custom.png) | [![新建下载保存位置](docs/screenshots/add-magnet-custom.png)](docs/screenshots/add-magnet-custom.png) |
| **新建下载 · 种子文件** | **删除确认** |
| [![种子文件](docs/screenshots/add-torrent.png)](docs/screenshots/add-torrent.png) | [![删除确认](docs/screenshots/delete-confirm.png)](docs/screenshots/delete-confirm.png) |
| **设置** | **设置已修改 · 重启提示** |
| [![设置](docs/screenshots/settings.png)](docs/screenshots/settings.png) | [![设置已修改](docs/screenshots/settings-restart.png)](docs/screenshots/settings-restart.png) |
| **拖放种子遮罩** | **最小窗口尺寸（1060 × 680）** |
| [![拖放遮罩](docs/screenshots/drop-overlay.png)](docs/screenshots/drop-overlay.png) | [![最小窗口](docs/screenshots/min-size.png)](docs/screenshots/min-size.png) |

更多截图（空态首页、任务添加中横幅、搜索空态）见 [`docs/screenshots`](docs/screenshots)。

### 应用图标

![BT Wind 应用图标](docs/icon-sizes.png)

图标以 `assets/icon_master.png`（1024 × 1024，透明底）为母版：蓝色圆角徽章上，白色风纹收束为向下箭头，寓意「风」与「下载」。`scripts/gen_icon.py` 会从母版生成 `icon.png`（512）、`icon.ico`（16–256 多尺寸）和窗口图标 `icon_128.rgba`；Windows 构建会通过 `build.rs` 把 `icon.ico` 与版本信息嵌入可执行文件，资源管理器、桌面快捷方式和任务栏都会显示该图标。

```powershell
python scripts/gen_icon.py   # 需要 Pillow
```

## 运行

直接运行构建好的可执行文件：

```powershell
.\target\release\bt-wind.exe
```

首次运行时 Windows 防火墙会询问是否允许 BT Wind 访问网络，请选择允许（至少勾选「专用网络」），否则无法连接 Tracker / DHT 节点。如果误点了取消，可以在「Windows 安全中心 → 防火墙和网络保护 → 允许应用通过防火墙」里重新放行。

### 数据目录与便携使用

| 内容 | 默认位置 |
| --- | --- |
| 设置、会话与断点数据 | `%APPDATA%\BT Wind` |
| 默认下载目录 | `%USERPROFILE%\Downloads\BT Wind` |

可以用环境变量覆盖默认值，实现便携运行：

```powershell
$env:BT_WIND_DATA_DIR = "$PSScriptRoot\data"        # 设置与断点数据放到程序旁边
$env:BT_WIND_DOWNLOAD_DIR = "$PSScriptRoot\downloads" # 默认下载目录（已保存的设置优先）
.\bt-wind.exe
```

## 从源码构建

环境要求：Windows 10 / 11、Rust 1.88 及以上（stable MSVC 工具链，edition 2024）。

```powershell
cargo build --release   # 产物：target\release\bt-wind.exe
cargo test              # 运行全部测试
```

仓库内的 `.cargo/config.toml` 配置了 rsproxy 镜像；如需使用 crates.io 官方源，删除该文件即可。

## 使用说明

### 添加下载

- **快捷栏**：在主页面顶部输入直链、磁力链接或 40 位特征码，按回车或点击「解析下载」。
  - `http://` / `https://` 开头的普通下载直链（如安装包、压缩包、镜像文件）；
  - `magnet:?xt=urn:btih:...` 等磁力链接；
  - 40 位十六进制 BTv1 特征码（会自动补全成磁力链接）。
  - 快捷栏第二行显示当前保存位置：默认跟随「设置」中的下载目录；点击「更改位置」或保存位置条可选择其他文件夹，「恢复默认」切回设置地址。
- **新建下载**（`Ctrl+N`）：在弹窗内切换「链接 / 磁力」与「种子文件」，可临时指定保存目录（点击「恢复默认」可回到设置中的下载目录），并选择是否立即开始下载。
- **拖放 / 打开种子**：同样保存到当前保存位置——未手动更改时即设置中的下载目录。把 `.torrent` 文件直接拖进主窗口时，悬停会显示遮罩；拖入非种子文件只会提示，不会创建任务。

### 迁移已下载资源位置

1. 在任务列表中点击一个**已完成**的任务，打开右侧详情面板。
2. 在「保存位置」卡片点击「迁移位置」，在弹出的对话框中填写新目录（留空则使用设置中的下载目录），也可以点「浏览…」选择文件夹。
3. 点击「开始迁移」。任务会显示「迁移中」，后台完成文件移动后更新保存位置并提示「已迁移…」。

说明：BT 多文件任务移动的是任务专属文件夹；BT 单文件任务只移动该文件；HTTP 直链任务移动其下载的单个文件。目标目录已存在同名文件或文件夹时会中止，不会覆盖已有数据；迁移前请确保目标位置有足够空间，且没有其他程序占用源文件。

### 任务详情

点击任意任务卡片打开右侧详情面板：

- 文件列表可滚动查看每个文件的下载进度；HTTP 任务显示下载链接、已下载量、文件大小与任务类型；
- 「保存位置」卡片提供「打开文件夹」与「迁移位置」；底部操作条可暂停 / 继续（HTTP 出错时为「重试下载」）、删除任务；
- 删除时默认只移除任务记录，打开「同时删除已下载的文件」后按钮会变为「永久删除」，并显示二次警示。

### 设置

- 修改下载目录后点击「保存设置」；目录不存在会自动创建。
- 下载 / 上传限速与「下载完成后自动停止做种」保存后立即生效。
- 监听端口与 DHT 开关保存后会提示「重启 BT Wind 后生效」，设置已写入磁盘，下次启动生效。
- 「数据与关于」卡片可以一键打开数据目录（排查问题或备份任务列表）或打开默认下载目录。

## 数据与配置

数据目录（默认 `%APPDATA%\BT Wind`）结构：

```text
%APPDATA%\BT Wind\
├── settings.json     # 下载目录、限速、端口、DHT、完成后停止做种
├── http_tasks.json   # HTTP/HTTPS 直链任务记录（链接、保存位置、进度、状态）
├── bt_completed.json # 已完成 BT 任务信息哈希缓存（重启后直接按已完成展示）
└── session\          # librqbit 会话持久化：BT 任务列表、断点与文件校验信息
```

想要完全重置，关闭 BT Wind 后删除该数据目录即可（不会删除已下载的文件）。

## 项目结构

```text
build.rs               构建脚本：把 assets/icon.ico 与版本信息嵌入 Windows 可执行文件
src/
├── main.rs            入口：加载设置、启动引擎、创建 eframe/egui 原生窗口
├── lib.rs             库入口，导出引擎、任务类型与设置类型
├── http.rs            HTTP/HTTPS 直链下载引擎：探测、Range 续传、暂停/继续、限速、持久化、迁移
├── engine.rs          librqbit 9.1 与 HTTP 引擎统一封装：任务快照、暂停/继续/删除、迁移、全局限速、事件通道
├── settings.rs        设置模型、校验、持久化、默认目录解析
├── util.rs            字节 / 速度 / 剩余时间 / 特征码格式化、跨目录文件移动与重名处理
└── ui/
    ├── app.rs         应用状态、事件轮询、快捷键、Toast、文件拖放、迁移弹窗状态
    ├── sidebar.rs     深色侧栏：导航、任务计数、引擎状态卡
    ├── tasks.rs       任务页：页头、快捷添加栏、统计卡、任务列表与任务卡片
    ├── details.rs     任务详情面板：进度、保存位置、文件列表、信息格、操作条
    ├── dialogs.rs     新建下载弹窗（链接 / 磁力 / 种子）、迁移保存位置与删除确认弹窗
    ├── settings.rs    设置页与表单校验
    ├── widgets.rs     自绘按钮、开关、弹窗框架等控件
    ├── theme.rs       配色、字号、圆角与字体加载
    ├── icons.rs       矢量图标绘制
    ├── preview.rs     仅调试构建：预览场景注入（截图走查用，release 不编译）
    └── tests.rs       无头 egui 交互测试
assets/                应用图标（icon_master.png 母版、icon.png、icon.ico、窗口图标 RGBA）
scripts/gen_icon.py    从图标母版生成 icon.png / icon.ico / icon_128.rgba
docs/screenshots/      README 与交付截图
```

### 实现要点

- **引擎**：`librqbit` 9.1 + `tokio` 多线程运行时，HTTP 直链由 `reqwest` 流式下载。UI 线程不直接阻塞在网络上，而是通过事件通道（`EngineEvent`）获取操作结果；任务列表由独立的后台快照线程按缓存合并 BT 与 HTTP 任务刷新，避免添加大文件数种子时被 `librqbit` 会话写锁卡住界面。
- **HTTP 直链**：先用 `HEAD` 探测文件信息（不支持时退回 `GET Range: bytes=0-0`），下载时按磁盘已有长度发 `Range` 请求续传；周期性把进度写入 `http_tasks.json`，重启后从断点继续或恢复已完成记录。
- **位置迁移**：在后台任务中移动文件（优先同盘 `rename`，跨盘退回复制后删除源文件），并更新 HTTP 记录或重新挂载 BT 任务到新目录；迁移期间用占位任务视图保持列表稳定，失败时回滚已移动内容并提示错误。
- **限速与设置**：设置保存在 `settings.json`，引擎内存与磁盘双写；下载 / 上传限速通过 session 限速即时应用，HTTP 下载按全局下载限速分块节流。
- **暂停竞态处理**：磁力任务先以未暂停状态加入、再立即暂停，避免 librqbit 暂停/继续时的竞态；`TaskStatus` 统一映射为界面状态。
- **重启完成状态**：librqbit 恢复已完成 BT 任务时会先进入短暂的初始化 / 快速校验阶段；应用启动时等待初始化（最多 300ms）并维护 `bt_completed.json` 完成缓存，初始化期间也直接按「已完成」展示，避免进度条从 0 重新出现。任务列表、详情进度卡与文件列表中的已完成任务只保留「已完成」和文件大小信息，不再绘制进度条。
- **界面布局**：页面使用固定栅格与 `allocate_exact_size` 自绘卡片；卡片内部用独立子 `Ui`，避免 `put()` / `TextEdit` 的布局游标影响外层卡片排布；窄宽度下自动隐藏副标题、折叠统计卡并收起「打开种子」按钮。
- **发布配置**：`opt-level = 3`、`lto = "thin"`、`codegen-units = 1`、`strip = true`、`panic = "abort"`。

## 测试

```powershell
cargo test
```

共 32 个测试：

- **库测试（22）**：格式化、设置校验、文件名清理与跨目录移动；`.torrent` 磁力与 HTTP 直链端到端下载、暂停 / 继续、删除任务与文件、连接中断后重启续传、HTTP 直链与 BT 任务位置迁移（含同名冲突失败、重启后位置保持）、断点恢复、重启后已完成任务立即展示且完成缓存随删除清理、非法输入错误事件。
- **界面测试（10，无头 egui）**：
  - 侧栏导航切换；
  - `Ctrl+N` / `Esc` 快捷键；
  - 快捷添加栏输入校验、回车提交、空内容 / 非法 / 合法磁力链接；
  - 新建任务保存位置：默认跟随设置、弹窗内恢复默认、自定义位置覆盖拖入任务、快捷栏恢复默认、设置修改后自动跟随；
  - HTTP 直链端到端：快捷栏添加并下载、打开详情、通过「迁移位置」弹窗确认迁移、校验文件移动与状态更新；
  - 设置保存、非法限速拦截、修改端口后的重启提示；
  - 拖入非种子拒绝、拖入 `.torrent` 端到端添加并出现在任务列表；
  - 新建下载弹窗的链接校验、弹窗内拖入种子并确认添加；
  - 详情面板暂停 / 继续、删除取消、勾选删除文件并永久删除；
  - 全部预览场景在 1280 × 820 与 1060 × 680 尺寸下的渲染冒烟测试。

界面测试通过 `egui::Context::run_ui` 注入鼠标、键盘与拖放事件，直接驱动真实的 `BtWindApp` 与本地引擎；临时数据统一写在项目内的 `target/test-tmp`，不污染用户目录。

### 调试预览（仅 debug 构建）

调试构建支持通过环境变量直接进入指定界面状态，便于截图走查：

```powershell
$env:BT_WIND_PREVIEW = "http"   # settings / add_magnet / add_torrent / delete / http / migrate ...
cargo run
```

支持的场景：`settings`、`settings_changed`、`add_magnet`、`add_magnet_error`、`add_magnet_custom`、`add_torrent`、`tasks`、`tasks_pending`、`delete`、`search_empty`、`quick_custom`、`drop_overlay`、`magnet_empty`、`http`、`migrate`。

## 设计边界

BT Wind 刻意保持克制，以下内容**不在**目标范围内：

- 账号体系、会员、广告、资讯流、积分、插件市场；
- 内嵌浏览器内核或资源搜索站点；
- 内置音视频播放器、云盘、远程离线下载；
- 单任务独立限速（当前为全局下载 / 上传限速）；
- 除 Windows 以外的平台打包（代码使用跨平台库，但当前仅在 Windows 11 上构建与验证）。

## 许可证

MIT