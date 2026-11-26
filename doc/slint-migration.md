# Slint 迁移验收

## 基线与职责

FsTTY 基线为 `815d2d8`，终端 SDK 基线为 `slint_term@2a8bd6a1ebe1599a8a7a7e8c0c6dd0fd2b02e8f2`。两库版本分别保持 2.1.0 和 0.1.0-alpha.1。

FsTTY 持有会话资料、安全与进程边界、设置、文件任务、命令历史和桌面生命周期。slint_term 持有解析器、屏幕与历史缓冲、键鼠编码、终端绘制及视图代次。生产终端通过外部字节通道接入现有 SSH 和本地 Host。

## 阶段状态

| 阶段 | 当前状态 | 验收门槛 |
| --- | --- | --- |
| M0 | 已记录源码与功能清单，截图和性能基线待采集 | 同机、相同工作负载与窗口下建立对比 |
| M1 | 通道、关闭及最小原生入口实施中 | 四类终端、重绑、任务收尾和失败场景 |
| M2 | 已接通基础设置、九项快捷键、终端列表／会话编辑／分组管理、工作区菜单、历史浏览／搜索／填入及轻量入口；远端 Shell 与其他工作区能力继续迁移 | 应用核心脱离 Tauri、完整终端工作区 |
| M3 | 基础设置子集已先行接入，文件管理及其余页面待实施 | 文件管理、全部设置、历史、设备与 MCP 页面 |
| M4 | 待实施 | 原生桌面能力、升级事务及发布入口切换 |

## 功能清单

- 工作区包含 SSH、本地终端、分组、收藏、筛选、排序、独立标签和右栏布局。
- 终端包含安全确认、管理员启动、键盘与滚轮快捷键、中文 IME、剪贴板、目录联动、历史、显示高亮、字体与八主题。
- 文件管理包含文件目录混选上传、目录传输、覆盖冲突、权限、多选递归、取消与后台任务接回。
- 设置包含主题、语言、字体、字号、快捷键、代理、日志、开机启动、凭据、更新、MCP 授权及 Agent 配置。
- 生命周期包含单实例、托盘、窗口状态、轻量模式与完整退出。
- 交付包含安装、升级、卸载、签名、更新清单及旧数据读取。

## 接口与数据

- `fstty-core` 提供 UI 无关的有界原始字节输出和单次关闭协调器。
- 新原生宿主入口复用 SSH、Broker、本地 Host 与任务服务。字节不经 Base64 或 UTF-8 字符串转换。
- SDK 关闭完成独立于通知队列，终态由可等待结果保留。暂停消费事件时，宿主仍可等待资源收尾。
- 旧 WebView 工作区偏好采用默认值。现有 JSON、数据库与安全记录保留原格式，新工作区偏好使用独立原子保存文件 native-workspace.v1.json；收藏与分组折叠由该文件保存；窗口偏好在 native-window.v1.json，侧栏及打开标签引用在 native-layout.v1.json，避免不同保存队列覆盖彼此字段。旧 WebView 偏好不导入。
- 原生验收入口要求显式 `--data-dir` 指定隔离目录。M4 前不切换产品主入口。

## 待原生验收

管理员 UAC、已安装 Broker 身份验证、真实输入法候选窗、跨显示器 DPI、玻璃配色、长时间输出、安装升级及失败恢复均需分别记录。

## 2026-11-19 M1 联调记录

### 已实现与实测

- 新增 UI 无关的原始字节通道和关闭协调器；SSH、本地 Host 共用原有安全与进程服务，旧 Tauri 通道保持兼容。
- SDK 提供异步关闭完成结果、队列独立完成信号和宿主优先输入入口。关闭会中止并等待写任务，再等待外部 writer 收尾；关闭错误保留。
- SSH 输出队列满、二进制输入输出、并发关闭的本机回环测试通过。SFTP 关闭观察者取消后，后台仍完成临时文件清理，目标原内容保持，专项两项通过。
- 最新独立 Debug 入口完成 CMD、PowerShell、Git Bash 的真实原始输出、输入、resize 和异步关闭等待，三项均通过。使用项目外临时副本及隔离 APPDATA/data-dir，不替换宿主安装。
- SDK 全工作区测试通过；隔离 OpenSSH 全屏恢复测试按既有规则跳过。SDK 全特性严格 Clippy 通过。
- 原全量验证前端 110 个文件、900 项测试通过。新增 SSH 测试后重跑全量，Rust 严格 Clippy 发现一处测试代码多余借用；已修复，最终 Rust 验证结果以项目外 slint-m1-rust-final.log 为准，不将失败的那次全量运行标记通过。

### 构建与配套版本

使用 node scripts/native-desktop.mjs check/build/clippy --offline --sdk-dir ../slint_term。run/smoke 还须显式传入 --data-dir 项目外隔离目录。

本地覆盖会在系统临时目录生成独立 Cargo manifest 和锁文件，并开启 sdk-next 联调特性；不把本机绝对路径写入版本库。常规构建仍锁定 SDK 基线 revision。该 revision 当前不在远端可获取引用中，正式可复现构建仍需先提供已发布的配套 SDK revision，再替换锁定值。本轮没有创建提交或推送。sdk-next 仅验证工作区配套改动，不代表 SDK 已发布。

FsTTY 业务仍通过现有 AppState 复用服务，Tauri/WebView2 尚为传递依赖；完整业务核心提取属于 M2，当前不是无 WebView2 的最终产品。最小窗口也尚未覆盖八主题、全局字体、设置、文件管理、历史界面或桌面集成。

### 运行环境与待验收

首轮受限执行环境创建本地 Host 管道报 Windows 1314；同一构建复制到项目外正常桌面进程环境后，三种 Shell 均通过。保留两种执行环境的差别，不将受限环境失败解释为 Host 功能通过。

独立窗口 --smoke-window 启动并自动结束，但 Computer Use 枚举窗口连续超时，重置会话后仍超时，未能完成截图和键盘焦点验收。用户反馈没有出现控制确认窗口；控制通道未连接，不能算已授权控制成功。原生 UAC、Broker 完整信任链、中文 IME、DPI、轻量恢复和真实性能对照仍待验收。

最新本地验收输出目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m1-6d4e5182d521458e90035700e53b5f2c。截图仅放项目外。M2—M4 继续按前述门槛实施，主入口不切换。

## 控制连接恢复后的原生检查

2026-11-19 重新连接后，Computer Use 成功列出窗口、读取独立 Slint 窗口并取得画面：CMD 标签及真实提示符显示正常。截图由控制工具在对话中展示；尚未导出独立截图文件，不将其计作完整视觉基线。先前 20 秒自动结束的验收窗口在截图前退出，现仅将 --smoke-window 的测试存活时间延长至 120 秒，正常运行入口不受影响。

原生截图确认仍是 M1 最小窗口。侧栏、标签等当前只是连通入口，不代表最终布局已迁移；键盘操作、输入法、DPI 和完整主题仍未验收。已安装 FsTTY 保持最小化，未进行 UI 操作。

新增源码清单：src-tauri/core/Cargo.toml、src-tauri/core/src/lib.rs、src-tauri/src/terminal_events.rs、src-tauri/src/native.rs、src-tauri/src/services/connection_manager/native_tests.rs；native/Cargo.toml、native/Cargo.lock、native/build.rs、native/src/main.rs、native/ui/main.slint；scripts/native-desktop.mjs；本文件。SDK 修改限于 Session 完成与输入桥及对应测试、文档。

重启打断的验证不计为通过。恢复后再次执行 verify:all，前端阶段完成，Rust 格式检查指出 SSH 新测试尚未格式化；已执行 cargo fmt。最终 Rust 检查另记于项目外 slint-m1-rust-after-control.log。版本及原公共 IPC 保持不变，本轮未打包、提交、创建标签、推送或发布。

## 本轮最终验证结果

- npm run verify:all：完整单次运行退出码 0。110 个前端测试文件、900 项测试通过；应用 Rust 410 项通过、10 项按环境要求忽略；Broker、Network、core 及集成测试合计另 76 项通过。格式、严格 Clippy、类型检查、Lint 和前端构建均通过。日志：项目外 AppData/LocalLow/ft-regression/slint-m1-verify-confirmed.log。
- 原生入口：本地配套 SDK 的 check、build、严格 Clippy 通过；不使用覆盖的 git 基线 --locked --offline check 也通过。后者依赖本机已缓存的 SDK Git 对象，不能据此宣称远端全新检出可构建。
- 原生验收窗口：Computer Use 连接、窗口读取、截图成功；120 秒后自动退出，无原生验收进程残留。三种本地 Shell 的真实往返与关闭测试通过；SSH 字节和关闭为本机回环服务实测，不等同于真实服务器加 Broker 原生验收。
- 项目外 source-provenance.json 记录应用验收二进制 SHA-256、SDK revision、未提交状态和所列源码 SHA-256。两库仍是基线加工作区修改，没有提交、标签或推送。

M1 保留 UAC、真实 Broker/SSH、输入法、DPI 和视图重绑原生验收项。M2—M4 未完成，产品主入口仍为原版，不能将本轮结果描述为完整 Slint 迁移完成。

## 2026-11-20 M2：应用运行时与共享模型

### 当前归属

| 对象／职责 | 所有者 |
| --- | --- |
| 标签 ID、打开顺序、连接中状态、SDK Session、输入队列与完成结果 | FsTTY Workspace / TerminalHandle |
| 协议事件消费、远端命令事件持久化、当前目录、错误及结束状态 | FsTTY 后台运行时；无窗口时继续处理 |
| 解析、屏幕、选区、滚动缓冲、终端输入编码和视图代次 | slint_term |
| TerminalBinding、行图像、焦点和窗口几何 | Slint 窗口；销毁时只分离视图 |
| SSH、安全确认、Broker、本地 Host、文件任务及真实 I/O 收尾 | 注入的 Host / 现有 FsTTY 服务 |
| 会话、设置、传输、错误等共享数据类型 | fstty-core::models；旧 models 模块继续重导出 |

窗口重建从应用运行时取得已有会话，使用稳定 ID 保持标签顺序。关闭中的标签立即从可见顺序移除，但后台条目仍保留到清理结束，完整退出会等待这些条目。连接尚未完成时关闭标签，迟到连接会直接回收，不发布屏幕。

SDK 和应用关闭路径加入同一 Host 关闭协调器；运行时完成结果独立于视图事件队列。退出立即拒绝新工作，并取消尚在建立的 SSH 连接。异常 UI 返回也会经过统一 shutdown。关闭观察者被取消不会中断收尾，多个失败的收尾结果会一并返回。

原始输入使用有界有序通道。关闭会唤醒阻塞输入并拒绝迟到视图；队列满会保留可观察错误。协议输出与输入公平调度，持续 OSC 事件不能饿死用户输入。剪贴板事件仍核对配置、会话代次、视图代次及窗口焦点。本地命令由 Host 的结构化记录持久化，不重复消费 OSC 命令；远端 SDK 命令事件接入现有历史服务。SSH Shell 就绪判断与钩子部署仍待迁移。

共享模型文件原样移入 core/src/models，原公开 Rust 使用位置通过重导出兼容；Serde 字段、校验、IPC 和数据库格式保持。核心依赖图实测不含 Tauri、Slint、wry 或 WebView2。业务服务仍由现有 AppState 提供，原生宿主整体仍传递依赖 Tauri，不能据此宣称业务核心全部拆出。

### 验证

- 运行时 10 项测试通过：无 UI 消费者持续输出和历史、迟到连接、重复关闭、取消等待、收尾错误、原始输入顺序、阻塞输入、剪贴板授权、退出、标签顺序、持续协议输出公平性及自然退出。
- 最终十项运行时测试在 git 基线 SDK 和配套本地 SDK 下均通过，两种构建的严格 Clippy 也通过。基线兼容检查不等同于已发布新版 SDK 验收。
- fstty-core 独立 17 项测试通过，覆盖旧配置、字段序列化、权限位、敏感字段边界和关闭协调器。主锁文件仅增加项目核心依赖关系，没有刷新第三方版本。
- npm run verify:all 完整运行退出码 0：前端 900 项、Rust 合计 487 项通过，10 项按原环境要求忽略。日志在项目外 AppData/LocalLow/ft-regression/slint-m2-core-verify-all.log。
- 真实本地 Host：CMD、PowerShell、Git Bash 输入、输出、resize、关闭通过。真实 Slint 窗口销毁及再次创建通过；没有窗口时仍解析输出；会话代次、屏幕对象、已输出内容和滚动历史锚点保持。此项不代表托盘轻量模式完整交付。

新增 native/src/host.rs、native/src/runtime.rs、native/src/runtime/tests.rs；共享模型从 src-tauri/src/models 迁至 src-tauri/core/src/models。native-desktop.mjs 增加 test 子命令并覆盖三项 SDK 本地依赖。M2 没有增加 SDK 业务 API；SDK 工作区仍保留 M1 改动。

### 尚未交付

完整终端列表与工作区、八主题和全局字体、字号与快捷键保存、SSH 钩子部署、完整轻量／托盘交互、业务服务的平台接口拆分仍需继续。M3 文件管理和设置页面、M4 安装及主入口替换未完成。真实 UAC、Broker SSH、IME、DPI 和完整视觉／性能对照仍待验收。SDK 历史池当前主要约束分离视图的历史；活动视图的内存计量仍需按原计划核对。

版本保持 2.1.0，原产品入口保留；没有打包安装器、提交、创建标签、推送或发布。测试数据、日志和独立 Debug 副本均在项目外，旧验收副本保留。

### M2 本轮最终快照

- 最终 npm run verify:all 退出码 0，日志：项目外 AppData/LocalLow/ft-regression/slint-m2-final-verify-all.log。与前述核心迁移检查相同，前端 900 项、Rust 487 项通过，10 项忽略。
- 十项运行时测试及两种 SDK 的严格 Clippy 通过。关闭错误在没有窗口或结果观察者时也通过 Host 写入原 FsTTY 日志，完成结果仍可重复读取。十三个迁移模型源文件与基线逐一对比，内容未改。
- 最终 Debug 副本再次完成三类本地 Host 及真实窗口重建、输出和滚动锚点验收，退出码均为 0；没有残留原生验收进程。
- 项目外验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-final-b1f42c77ad6b409aa22a965a31bf14e2。
- 实测二进制 SHA-256：d8a3dd57d120aa7673b58f5a1e879e3344fa99a36efe9355cde6c400be762765。
- source-provenance.json 记录 42 项 FsTTY 文件及配套 SDK 工作区文件 SHA-256，标明使用未提交的 SDK 配套改动。旧验收副本均保留。

本轮只完成 M2 中的运行时所有权和共享模型拆分；完整 M2、M3、M4 不计为完成。

## 2026-11-20 M2：设置核心与原生外观状态

### 实现与边界

- 将 SettingsService 和命令策略解析、校验实现移入 fstty-core。旧后端模块保留包装与重导出，GUI、STDIO 和 HTTP 继续复用原方法；公共 IPC、JSON、数据库及策略格式不变。业务核心的 cargo tree 检查未发现 Tauri、Slint、wry 或 WebView2；原生宿主整体仍复用 AppState，尚未彻底脱离 Tauri。
- 平台副作用通过 ThemeObserver 注入：桌面适配器在主题成功落盘后通知现有 Broker 安全窗口。STDIO 使用只读构造器，不注入桌面通知；主文件损坏时拒绝读取，不写主文件、备份或临时文件。
- 外观保存由应用运行时持有，与窗口无关。主题、字体、字号和文字配色按字段合并，串行调用现有原子保存；字号调整支持 300ms 合并，退出前提升待保存请求并等待收尾。旧成功响应不覆盖新值，旧失败不回退新请求；当前失败仅恢复对应字段最近成功值，其他字段成功不能隐藏该错误。取消等待者不会取消保存 worker。
- 原生侧在终端接收首个数据包前应用当前配色；无窗口和后台标签仍更新默认调色板。Windows 跟随系统只读 AppsUseLightTheme，每秒复查，不修改系统设置；固定主题保留配色身份。Slint 组件只在 UI 线程更新，后台只传递普通状态。
- 窗口已接通八个主题选项的基础表面颜色、终端主题及字号更新；两套玻璃终端保持非零 RGB 和零 alpha，指定 ANSI 预设优先。通过现有 TerminalBinding 更新，不替换 SDK Session 或连接。

这是外观状态与持久化链路的迁移，不是完整设置页面交付。全局 Slint 界面字体注册、内置字体的独立资源名称、完整控件配色、快捷键录制与分发仍待实现。终端字体预设目前映射至 SDK 既有接口；通用字体资源支持应由 slint_term 提供，应用字体选项、设置和 UI 注册留在 FsTTY，不通过 SDK 私有源码路径耦合资源。

### 验证分层

| 层次 | 本轮结果 | 实际覆盖与限制 |
| --- | --- | --- |
| 核心行为 | 65 项通过 | 包含迁移的设置及策略测试；新增保存合并、过期响应、失败恢复、退出等待、范围校验及平台通知／STDIO 零写入测试 |
| 原生运行时 | 13 项通过 | 基线 SDK 与本地配套 SDK 均通过；新增首包配色、无视图更新、八主题解析及玻璃／ANSI 行为验证 |
| 静态检查 | 两套原生严格 Clippy、基线离线 check 通过 | SDK 基线依赖本机缓存，远端可获取性限制仍存在；本轮未更新 SDK 源码或发布 revision |
| 全量回归 | npm run verify:all 退出码 0 | 前端 110 个文件、900 项；Rust 合计 495 项通过、10 项按现有规则忽略；包含格式、严格 Clippy、类型检查、Lint 与前端构建 |
| 真实本地 Host | CMD、PowerShell、Git Bash 均通过 | 输入、输出、resize、异步关闭；使用项目外 Debug 副本和隔离数据，不替换宿主安装 |
| 真实窗口重建 | 通过 | 连续三轮、每轮两次创建 Slint 窗口；无窗口输出仍被解析；Session、屏幕对象、已输出内容和滚动锚点保持 |
| 真实窗口外观链路 | --smoke-appearance 退出码 0 | 各主题等待实际 UI 消息循环更新回调，核对属性、字号及终端刷新，再核对落盘及同一 Session；不是人工视觉、WebView2 对照、IME、DPI 或真实 UAC 验收 |

全量日志：项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-settings-confirmed-verify-all.log。实际窗口和 Host 输出位于 C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-settings-confirmed-ce04e7e2c87f4d6ead5cfff415e947d0，保留 local、三轮 rebind、appearance 的 stdout／stderr。验收没有操作用户 Windows 配置、已安装 FsTTY 或真实服务器。

### 补验发现与修正

复核发现原生 Windows 应用主题注册表路径漏写分隔符；已修正。最终原生验收日志中的 dark=false 与独立 PowerShell 只读查询结果一致（本机当前浅色）；没有为了覆盖暗色分支修改用户系统设置。解析层覆盖系统浅／暗两种分支，真实 Windows 暗色切换仍待人工验收。

一次真实窗口重建验收因迟到 Shell 提示符增加历史行数，距底部偏移从 8 变为 9。原断言只比较数字，未区分历史增长；现同时校验历史增长后的相对偏移和首行内容，确认同一逻辑历史锚点。随后连续三轮通过，未修改 SDK 滚动实现。

一次全量重跑在 NSIS 焦点夹具 update 场景 spawnSync 超时，不能计为通过；该轮与原生窗口验收时间重叠。保留 slint-m2-settings-final-verify-all.log 和失败副本 fstty-native-m2-settings-final-81aafb7482de435d858dc4d32ca7dfa5。随后将原生窗口与安装器夹具分开运行，最终结果以 confirmed 日志为准；不把并行运行解释为已经确认的超时根因。

### 文件与交付

新增 core/src/settings_service.rs、core/src/mcp_command_policy.rs 及其 shell.rs（从后端迁入），core/src/appearance.rs、core/src/appearance/tests.rs、native/src/appearance.rs。后端 settings_service.rs 改为桌面适配器，旧策略模块重导出核心；原生入口、运行时、Slint 窗口、核心依赖声明及锁文件同步接入。本轮没有刷新第三方依赖版本。

项目外 source-provenance.json 记录验收二进制、两库 HEAD、未提交源文件及 SHA-256；同目录 SHA256SUMS.txt 提供二进制校验值：fec8e1087f7cf59a9d191ddf7749fed60b728f98996896f0bf35ce9f7cc90ae7。旧验收目录保留，截图继续放在项目外。本轮没有新增截图，实际窗口验证的范围以上表为准。

M2 仍未完成；完整工作区、设置／快捷键界面、SSH 钩子部署及其余平台接口继续迁移。M3、M4 和原生 UAC／Broker SSH／IME／DPI／视觉性能验收保持待完成。版本仍为 2.1.0，没有构建安装包、替换宿主安装、提交、创建标签、推送或发布。


## 2026-11-20 M2：共享字体与字号输入

### 两库职责

- slint_term 新增公开共享字体资源接口 fonts::bundled_font_data、BUNDLED_FONT_FAMILY、BUNDLED_FONT_LICENSE。构建从既有 JetBrains Mono 2.304 四份 TTF 确定性生成独立内部名称 Slint Terminal Mono，只改名称元数据和校验和，不改字形、字符映射或布局表；不联网、不安装到系统。资源留在 SDK，FsTTY 不引用 SDK 私有文件路径。
- SDK 的宿主优先键盘事件补充物理键码和 Meta 状态。宿主消费后才决定是否进入终端编码；重复键与组合输入信息保留。此处没有加入 FsTTY 快捷键或设置规则。
- FsTTY 在 UI 线程通过 Slint 的字体注册 API 注册同一批资源，Window 默认字体与 TerminalBinding 使用同一字体名称，字号仍只影响终端。内置字体失败时显示回退提示、保留已保存选择；下次启动可重新注册。Slint 版本不变，仅启用其现有 unstable-fontique-012 接口。
- 字号键盘和滚轮匹配位于 fstty-core::font_input。键盘仅在终端拥有焦点且不在组合输入时触发，按原版规则允许长按重复调节；已匹配输入不发往 Shell。滚轮仅由终端内容区域回调触发，保持高分辨率累计、300ms 手势间隔、方向／修饰键切换重置、分方向绑定和清除规则。未匹配的普通滚动交还 SDK；已清除／改绑的 Ctrl 滚轮仍被消费。
- 原生适配按 Slint 1.19 后端每个 LineDelta 换算 60 个逻辑像素的规则校准一档。核心累计器接受单位参数，不依赖 Slint；切换到其他稳定终端 ID 时重置累计。字号继续复用应用层 8～32px、每档 1px、全局同步、300ms 合并保存及失败恢复，不改界面字号。

当前窗口从已保存设置取得两个字号动作，关闭窗口再创建时重新取得快照。原生快捷键录制、清除／恢复按钮及窗口内配置热替换尚未接入设置页面；此项不能表述为完整快捷键 UI 迁移完成。其余复制、历史和全局工作区动作仍需逐项迁移。

### 资源来源与测试

源 TTF 的实际大小分别为 Regular 273900、Bold 277828、Italic 276840、BoldItalic 279832 字节，合计 1108400 字节。四份 name/version 实测均为 Version 2.304，保留原 OFL 和版权；生成资源的字节与源资源哈希由项目外 source-provenance.json 记录。原生安装包的版权材料随包交付及关于页仍属于 M4，没有在本轮构建安装包。

- SDK 全工作区 43 项通过，1 项隔离 OpenSSH 环境测试按原规则忽略；全特性严格 Clippy 通过。新增行为验证包括四种独立名称字形的真实字体选择、完整字体校验和、字形表不变、中文实际排版回退、物理键／重复／Meta 信息，以及宿主消费后 Shell 零输入。
- 核心新增五项字号输入测试，覆盖旧绑定、改绑、清除、焦点和 IME、方向／修饰键／超时重置、普通滚动、原生一档与半档累计。已有设置迁移及保存失败测试继续保留。
- 原生 14 项测试在基线 SDK 和本地配套 SDK 下均通过，严格 Clippy 通过。完整共享字体与物理键功能依赖 sdk-next 配套实现；基线检查只表示兼容编译与既有运行时回归，不表示旧 SDK 已具备这些新增能力。配套 SDK 尚未发布，远端 revision 可获取性限制仍需解决。
- 项目外实际 CMD、PowerShell、Git Bash 输入输出、resize、关闭通过；真实 Slint 窗口重建保持同一 Session、屏幕与历史锚点。外观验收循环八套主题，并切换默认／内置字体、字号、手动 ANSI；先确认字体确实注册，再核对窗口属性、终端请求字体及落盘，Session 不变。
- Computer Use 只读列出了验收窗口，但截图内容不属于所选窗口；未作桌面输入，未导出该图，也不将此计作视觉验收。真实鼠标、物理键盘、微软拼音、跨屏 DPI、长名称／窄窗口及完整视觉仍待人工验收。

本轮第一次 verify:all 的前端通过，但 Rust 严格 Clippy 指出新增测试使用 Default 后再赋初值；已改为结构体初始化，未放宽检查。失败日志保留为项目外 slint-m2-font-input-verify-all.log，最终完整运行结果另记。最终 npm run verify:all 完整运行退出码 0：前端 110 个文件、900 项通过；Rust 合计 500 项通过、10 项按原环境要求忽略，其中核心 70 项通过。日志位于项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-font-input-final-verify-all.log；两套原生专项与基线严格 Clippy 日志为同目录 slint-m2-font-input-final-native.log。

新增文件：FsTTY src-tauri/core/src/font_input.rs；SDK crates/view/font_build.rs、crates/view/src/fonts.rs。其他改动限于原生 UI／输入／外观、SDK 构建／渲染／输入桥及迁移说明；公共 IPC、配置格式、数据库和版本不变。M2 尚未完成，M3／M4 继续按原边界推进；本轮未提交、创建标签、推送、发布或替换宿主安装。

SDK 还保留既有 JetBrains Mono 请求名到独立内置资源的兼容映射，并以真实字形选择测试验证。最终配套构建再次完成三类本地 Host、窗口重建和八主题／全局字体循环，退出码均为 0；没有残留验收窗口。

最终项目外验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-font-input-confirmed-7b3e561da8154750be81da31c5a6ce79。二进制 SHA-256：15e1c748699dd63b386b56daea0ab59cbb5007ebd215179e94a16cee1f541984。source-provenance.json 记录 51 项 FsTTY 源文件、14 项 SDK 源码与原字体文件，以及生成字体四种字形的哈希。生成 TTF 大小为 Regular 275516、Bold 279420、Italic 278448、BoldItalic 281476 字节，合计 1114860 字节；原字体及早前验收副本保留。


## M2：原生基础设置与字号快捷键编辑

### 已接入

- 原生窗口增加设置入口和返回应用：支持八套主题、九种字体选项、十一种终端文字配色、8～32px 整数字号。字体位于主题下方，字体与终端文字配色共用 200px 宽度声明；中文 JetBrains Mono 不带后缀，字号说明不含快捷键文案。页面按已有语言偏好显示中英文，本轮没有增加语言切换控件。
- 外观设置继续使用应用级四字段保存协调器：即时显示、串行落盘、字号滚轮 300ms 合并、失败恢复和退出等待。下拉框和字号在提交时先更新 UI 状态，快速失败也能回到原值；字号失败仅在回退时恢复文本，随后逐字输入的新草稿不会被周期刷新覆盖。关闭窗口前提交字号文本，等待保存完成。
- 新增两个字号动作的键盘／修饰滚轮录制、Esc 取消、清除、单项恢复和字号动作整体恢复。与现有其他动作共同校验冲突和系统保留组合，但保留其他快捷键设置。录制忽略长按重复和组合输入；保存期间禁用编辑，成功后才发布新绑定，失败保留旧绑定。键盘与滚轮均读取当前已保存的绑定，不再只取窗口创建时的快照。
- 进入设置后停止终端输入路由并分离视图资源，SDK Session、解析、输出和连接继续运行。返回时立即接回当前视图并恢复逻辑焦点，再走现有 fit／resize。录制取消返回原按钮，退出或窗口失焦时取消录制；关闭设置不取消正在保存的后台请求。
- 首屏显示前应用当前字体与主题；标准控件亮暗模式随应用同步，两套玻璃主题保持固定浅色模式。没有改动终端普通文字、ANSI 优先级或透明背景规则。

设置、录制、保存和焦点规则都在 FsTTY；本轮 SDK 工作区源码与上一阶段相同，没有加入应用业务。fstty-core 新增快捷键编辑及确认后发布的状态服务，不依赖 Tauri、Slint、wry 或 WebView2。快捷键与外观沿用各自保存时机，通过同一个现有设置服务只写对应字段，不把整份 AppSettings 响应回填到界面；公开 IPC、配置及数据库格式不变。

### 验收分层

| 层次 | 结果与范围 |
| --- | --- |
| 核心 | 77 项通过；新增冲突／保留键、清除恢复、保存失败、等待取消、执行器未开始即关闭、IME／重复及半档滚轮录制测试 |
| 原生工作区 | 基线和配套 SDK 各 15 项通过，严格 Clippy 通过；新页面的实际输入功能依赖配套 sdk-next，基线仅作兼容编译和既有运行时回归 |
| 中英文窗口 | 独立 Debug 进程的编译后 Slint 回调和消息循环通过，覆盖配置、非法输入、录制、冲突、清除、恢复、取消、逻辑焦点和返回前立即接回 |
| 实际失败恢复 | 用隔离目录中的空临时路径阻断真实原子写入；验证原 JSON 字节不变、旧绑定和字号保留、错误可读、草稿可继续逐字输入，以及移除阻断后的重试成功；阻断目录全部清理 |
| 生命周期 | 设置期间的真实 CMD 输出继续解析并保留；关闭窗口前将未提交字号落盘。两种语言的最终 JSON 均为字号 20、Mint、JetBrains Mono，其他复制绑定保留，字号动作恢复默认 |
| 终端回归 | CMD、PowerShell、Git Bash 的真实输入输出、resize 和关闭通过；真实窗口重建、八主题控件模式及原有外观循环通过，Session、屏幕、输出和历史锚点保留 |
| 全量入口 | npm run verify:all 退出码 0：前端 110 个文件、900 项，Rust 合计 507 项通过、10 项按现有环境要求忽略 |

全量日志：项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-settings-page-verify-all.log。独立 native 工作区不在该入口覆盖范围内；后续字号草稿修复另行重跑原生专项、严格 Clippy 和实际窗口验收，日志为同目录 slint-m2-settings-page-complete-native.log。

八主题补验曾确认使用异步 changed 回调会使控件模式晚一帧，导致暗色断言失败；已改为主题应用时同步更新并重跑通过。失败副本和日志保留在项目外 fstty-native-m2-settings-page-confirmed-b5ade78f9d554b478d7193a364541168，不将这次失败计作通过。

本轮是窗口回调、消息循环、实际文件及逻辑焦点验收，不等同于真实物理键鼠或视觉验收。原生鼠标、键盘、微软拼音、DPI、多屏、窄窗口完整视觉、真实 SSH／Broker／UAC 仍待人工验收；未新增或导出截图。

### 文件与交付边界

新增 src-tauri/core/src/shortcuts.rs、shortcuts/record.rs、shortcuts/tests.rs；native/src/preferences.rs、native/src/settings_probe.rs、native/ui/settings.slint。现有原生入口、外观适配和内部 NativeHost 增加接线，设置校验复用同一实现；没有新增依赖或升级第三方版本。

基础设置只覆盖上述外观与两个字号动作。语言切换、代理、其他开关、其他快捷键编辑及运行时动作、MCP／关于页面、完整工作区、文件管理、托盘／安装更新仍按原里程碑继续，不把 M2 或 M3 标记为全部完成。版本保持 2.1.0；没有构建安装包、替换宿主安装、提交、标签、推送或发布。

最终项目外验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-settings-page-final-check-3ddfb2929d4e46958704aa5c00d0c53a。二进制 SHA-256：d65bf8db08090b227bd029ed66b0ab2963091d8411ef683b8b68c717a83d03b7。source-provenance.json 记录 57 项 FsTTY 文件及配套 SDK 文件哈希，SDK 源码与上一阶段逐项对比一致。旧验收目录保留。

同目录 Start-FsTTY-Native.cmd 是独立 Debug 手工验收入口，使用 manual-data 与 manual-profile；不接入宿主数据，不是安装包或正式发布入口。


## M2：终端列表、分组与独立启动

### 已接入与归属

- FsTTY 核心保留后端分组与会话顺序，按名称、连接说明及标签搜索，搜索和收藏筛选取交集；空分组不显示，折叠标题保留匹配数量。条目以 ssh:ID／local:ID 路由，快速启动使用独立命名空间。过滤或折叠后，不接收隐藏条目的迟到启动请求，避免过滤索引复用打开错误目标。
- 原生列表单击仅选择；使用 Slint 原生 double-clicked 通知启动，不增加双击延时器。Ctrl／Alt／Meta 修饰的鼠标双击不启动。Enter／Space 提供同一路径，忽略长按重复与组合输入；焦点转入新终端后仍消费该次启动键的重复事件，防止长按继续向 Shell 发送。每次启动调用现有 Workspace::start，生成独立标签和 SDK Session，已有终端保持。
- 本地已保存会话在启动时克隆权限、Shell 与起始目录；原有 CMD、PowerShell、Git Bash、管理员 CMD 临时入口收进“快速启动”组。SSH 只交给现有 NativeHost 按 ID 打开，认证、Broker、主机指纹及安全确认流程没有改写。
- 搜索、筛选、列表和收藏控件获得焦点时停止向终端路由输入；连接完成时不会覆盖搜索控件焦点。按稳定标识增量更新行模型，收藏及折叠变化不重建整个列表。终端视图、输出消费与连接仍由原运行时持有，与列表组件生命周期无关。
- 搜索和筛选状态在本次应用的窗口重建中保留。收藏和分组折叠写入独立 native-workspace.v1.json，不读取旧 WebView localStorage，不修改会话、AppSettings、权限或数据库格式。读取上限 64 KiB，两类各最多 100 项；损坏或未知版本显示错误并停止偏好写入，仍可打开终端。写入使用唯一临时文件、同步和既有平台原子替换，失败只清理本次临时文件；保留未来阶段的未知字段。
- 从快捷键服务抽出通用 committed 保存协调器，快捷键和工作区偏好共用“成功后发布、保存期间禁用、失败保留已确认值、退出等待”规则。外观协调器仍独立保留即时显示、字号 300ms 合并和按字段回退，没有把不同保存时机混合。

业务规则、列表和偏好均在 FsTTY；本轮 slint_term 源码未变。配套 revision 仍为两库基线加已有未提交修改，没有新增 SDK 应用业务，也没有更换产品主入口。新 SDK revision 的远端可获取性仍是可复现发布构建前的待处理项。

### 验证结果

| 层次 | 实测范围与结果 |
| --- | --- |
| 核心 | 83 项通过，其中新增六项覆盖分组排序、搜索与收藏交集、折叠计数、重复 ID、隐藏目标拒绝、本地权限快照、按键重复／IME／修饰键、偏好边界、损坏文件、失败清理及未知字段保留 |
| 保存协调 | 原快捷键的忙碌拒绝、失败保留、取消等待和执行器未开始即关闭测试继续通过；工作区使用同一实现 |
| 原生专项 | 基线 SDK 与本地配套 SDK 各 15 项通过，两者严格 Clippy 通过；实际宿主优先键盘输入依赖 sdk-next，基线只证明兼容编译及现有运行时回归 |
| 中英文列表窗口 | 编译后 Slint 回调与消息循环通过：选择不创建标签、Enter／Space 路由、重复与组合输入、连续创建独立标签、收藏／搜索交集、折叠与隐藏目标、实际偏好文件损坏后的失败保留和修复重试，以及落盘重新读取 |
| 输入焦点 | 列表启动真实 CMD 后立即聚焦搜索框，连接完成后终端仍不拥有逻辑输入焦点；列表输入不会触发字号或 Shell 路由。此项不是物理输入法验收 |
| 实际本地 Host | 列表创建的 CMD、PowerShell、Git Bash 均完成真实输出往返；原 CMD 屏幕对象与连接代次保持。原有三类 Shell 的输入、输出、resize、关闭专项另行通过 |
| 已迁移功能回归 | 中英文设置、录制与失败重试、八主题及字体字号、窗口重建、后台输出和历史锚点回归均通过，七个隔离场景退出码全部为 0 |
| 全量 | npm run verify:all 完整单次退出码 0：前端 110 个文件、900 项；Rust 合计 513 项通过、10 项按现有环境要求忽略，其中核心 83 项。类型、Lint、构建、格式和严格 Clippy 通过 |

全量日志在项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-workspace-verify-all.log；最终两套原生专项和严格检查日志为同目录 slint-m2-workspace-native-final.log。全量检查之后补入鼠标修饰键保护，仅改原生 Slint 文件，并对最终构建重跑两套原生专项、严格检查及七个原生场景。

首轮列表夹具假设隔离数据目录没有 Broker 会话，实际会发现已安装 Broker 的会话资料，导致预期列表断言失败；仅启动了本地终端。已改为该夹具使用明确的隔离条目。第二次夹具在展开结果尚未呈现时提交隐藏条目操作，按保护规则被拒绝；修正为先确认展开呈现再做失败测试。两次失败副本保留在项目外，没有计作通过。测试结束无验收进程残留。

本轮未使用 OS 输入注入，也未新增截图。真实鼠标双击／右键、Tab 顺序、物理键盘、中文 IME、Windows WebView 对照、跨屏 DPI、窄窗口与完整视觉仍待人工验收。真实 SSH、Broker 授权和管理员 UAC 没有在本轮原生界面中验收。

### 继续迁移与边界

列表 CRUD、拖动排序、完整右键菜单、其余应用快捷键、历史界面、完整轻量模式入口、文件管理、设备状态、其余设置及 M4 桌面／安装更新仍待迁移。本轮不代表 M2 完成，原 Tauri 产品入口保留。

新增文件：src-tauri/core/src/committed.rs、catalogue.rs、catalogue/preferences.rs、catalogue/tests.rs；native/src/catalogue.rs、catalogue_probe.rs、native/ui/session-list.slint。其余调整限于原生窗口、外观、内部主机适配、快捷键保存包装和本记录。版本保持 2.1.0，不新增依赖，不构建安装包，不替换宿主，不提交、创建标签、推送或发布。Debug 验收程序及手工入口继续放在项目外，旧副本保留。

最终项目外验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-workspace-complete-8e522d0c6a8844209c14d6518100b4b9。二进制 SHA-256：eb5e5007acb5b87031359c01f99e19a92e2699a835b50750767eaf70a3688d5d。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile；是 Debug 手工验收入口，不是安装包。目录附源码配套记录、SHA256SUMS、Slint／slint_term 及内置字体许可原文；新产品关于页和最终安装资源仍属于 M4。


## M2：会话编辑、删除与连接菜单

### 实现与职责

- 原生列表增加新建及刷新入口；SSH、CMD、PowerShell、Git Bash 可新增、编辑非秘密信息，并使用应用内删除确认。名称、分组、本地起始目录／默认管理员权限、SSH 主机／端口／账号／认证类别接入现有服务校验与原子保存。编辑既有终端不允许变更终端类型，已有标签保留创建时的本地权限及目录快照。
- 条目右键菜单接入连接、临时普通／管理员启动、收藏、编辑和删除。临时启动不改写已保存的默认权限；快速启动项提供启动及收藏，不提供编辑、删除。菜单按稳定来源 ID 处理，迟到的隐藏／已删除目标不转交给其他条目。新建保存成功后沿用原版的独立标签启动行为。
- 会话表单只持有非秘密 Draft。SSH 保存、凭据更换和主机指纹核对委托原 SessionService／ConnectionManager 及 Broker 安全窗口，凭据不进入 Slint 属性。新增表单没有密码、私钥内容或口令输入框，没有更改主机信任或凭据格式。
- fstty-core::session_editor 提供串行会话操作及保存／刷新结果分离：一项操作进行期间拒绝重复提交，刷新失败时标记目录过期并停止新启动／编辑；如果写操作已成功而刷新失败，窗口关闭已提交表单，用户只重试刷新，不重新创建会话。UI 还按请求号保留未处理提交，阻止完成响应呈现前的重复点击。
- 草稿和焦点属于窗口，操作及其结果属于应用。模态表单、菜单获得输入优先权，终端输出继续消费；Esc 避开组合输入和重复按键。表单提供前后 Tab 循环及关闭后焦点恢复。正在执行保存或安全确认时，窗口关闭请求保持窗口，应用退出先等待会话操作，再关闭工作区；真实 Windows 关闭按钮行为仍待现场验收。
- 删除后清理失效收藏及空分组的折叠记录；后续偏好修改也会复核完整目录，避免失效记录长期占用 100 项上限。清理不以当前搜索结果为准，保留有效但暂时隐藏的会话。
- 终端运行时新增不可变来源键。删除收尾只处理该来源的所有实例，保留其他会话；重复关闭等待同一批 worker。元数据编辑保留原屏幕和进程；SSH 目标或凭据失效时沿用原断连规则。只有成功删除才从工作区移除相应标签，取消或失败的本地删除不会停止进程。后台创建、删除的标签由窗口按应用运行时状态接回，不依靠窗口回调持有任务。

业务状态机、表单、菜单、持久化及来源收尾均在 FsTTY，本轮没有改动 slint_term。SessionService 仍复用原后端事务和验证实现，完整业务服务脱离 Tauri 尚未完成。公开 IPC、MCP 工具、现有 JSON／数据库结构不变；WorkspaceSessionGroup 仅增加 Rust Clone 实现，不改变序列化。

### 验证分层

| 层次 | 结果及实际覆盖 |
| --- | --- |
| 核心 | 90 项通过，新增七项覆盖草稿／端口、保存已提交后刷新失败仅重试刷新、失败后重试、重复请求、关闭等待、执行器中断、无效目标不进入服务，以及删除偏好清理保留被搜索／折叠隐藏的有效条目 |
| 原生专项 | 基线和配套 SDK 各 17 项通过、严格 Clippy 通过；新增按来源关闭测试覆盖保留无关会话、重复关闭与等待取消，既有原始字节、队列、后台输出和关闭回归继续通过 |
| 中英文表单 | 编译后 Slint 回调与消息循环通过：新增／编辑／删除确认、表单 Tab 循环、组合输入及长按 Esc、非法 SSH 端口、菜单动作、重复保存只创建一个本地会话 |
| 真实本地存储 | 在独立目录创建 sessions.v2.json.tmp 空目录，分别阻断编辑和删除的实际原子保存；验证主文件字节保持、草稿及错误保留、进程不重建或停止，移除阻断后重试成功，并验证删除的收藏实际落盘清理；临时阻断目录均已清理 |
| 真实本地进程 | 新建会话启动 CMD，编辑名称／默认管理员标记后原 Session、屏幕和连接代次不变；临时普通启动新建第二实例，保存的默认管理员标记保持；确认删除等待两实例收尾，无关 CMD 继续运行并完成输出往返 |
| 已迁移能力 | 中英文列表和设置、八主题、字体字号、窗口重建及三类本地 Shell 共九个隔离场景退出码均为 0 |

核心专项曾发现异步守卫被 Rust 字段捕获拆分而过早执行收尾，已改为整体守卫完成方法，并用忙碌、执行器中断和等待取消测试重跑确认。实现期间的编译／专项失败不计作通过。

最终原生专项及严格检查日志：项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-editor-native-final.log。全量验证另记 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-editor-verify-all.log。独立 native 工作区不包含在原 npm 全量入口内，结果分别记录。

以上 UI 验证为编译后回调、消息循环和逻辑焦点，不等同于物理键鼠、右键命中或输入法现场验收。临时普通启动验证的是请求快照及已保存默认值，真实 Windows 普通／管理员令牌与 UAC 未验收。真实 SSH 的保存审批、密码／私钥认证、凭据更换、指纹核对，以及 Broker 审批与本地元数据之间的故障恢复仍需原生环境验证；本轮没有操作已托管 SSH 的凭据或信任记录。

### 文件与后续边界

新增 src-tauri/core/src/session_editor.rs、session_editor/tests.rs；native/src/session_editor.rs、editor_probe.rs、native/ui/session-editor.slint。其余修改限于原生入口、列表、运行时、内部 NativeHost、目录来源数据、共享 DTO 的 Clone 和本记录。

列表拖动排序、分组管理、完整键盘导航／菜单唤出、分组建议下拉和本地目录浏览按钮、其余应用快捷键、历史界面、文件管理与设备状态，以及 M4 桌面／升级仍待迁移；当前分组和起始目录可直接输入。M2 仍未完成，不替换旧产品入口，不将基础表单接通描述为完整视觉和原生交互验收。

版本保持 2.1.0，保留现有未提交改动，不升级依赖，不构建安装包，不提交、创建标签、推送或发布。测试数据和 Debug 手工验收副本继续放项目外，旧副本保留；本轮没有新增截图。

最终完整 npm run verify:all 单次退出码 0：前端 110 个文件、900 项，Rust 合计 520 项通过、10 项按现有环境要求忽略，其中核心 90 项。新增删除偏好清理后，重新完成两套原生专项／严格检查和九个隔离窗口场景；中英文两份 native-workspace.v1.json 的已删除收藏均为空，测试阻断目录不存在，验收进程已退出。

最终项目外验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-editor-complete-c54416d6e2a644de9681234beb386ff0。二进制 SHA-256：2aff581092a6b2af43b280430ee8c7be12e607e6c7feeb8a25d68924a486ee7e。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile，附许可原文、来源清单及 SHA256SUMS；这是 Debug 验收程序，不是安装包或 Windows Sandbox 镜像。独立应用目录仍可读取本机 Broker 的托管会话目录，不自动连接；本轮自动测试只修改隔离的本地会话。旧验收副本保留。


## M2：列表排序、分组事务与键盘导航

### 本轮实现与边界

- 列表支持同分组排序、跨分组移动及分组排序。拖动按稳定来源键和列表代次计算目标，使用 Slint 实际视口、行高、间距及滚动偏移；显示目标边线或分组框。5 个逻辑像素后才识别拖动，取消、失焦或筛选更新使旧手势失效。拖动及取消后的 clicked／double-clicked 不启动终端，下一次新按下或独立键盘启动恢复；搜索、收藏筛选、保存中和模态窗口期间不接受排序。快速启动项不参与持久化排序。
- 新增分组重命名、删除菜单与应用内确认窗口。默认分组和快速启动分组不可重命名或删除。删除提示使用完整分组成员数量，即使列表正处于搜索或折叠状态也不按可见数量删除；提交时在会话服务锁内复核带类型的成员集合，变化则拒绝并要求取消后重新确认。对话框支持前后 Tab 循环，取消／完成后按稳定键恢复到仍可见的行。
- 上下、Home／End 在可见行中移动，左右定位父分组或折叠／展开，并保持选中行在视口内。Menu 键及 Shift＋F10 从当前行唤出菜单，菜单位置使用实际行边界并限制在窗口内。现有 Enter／Space、长按及组合输入保护继续沿用。
- 将旧 Tauri 的分组事务提取为共享 group_actions 服务，NativeHost 和原 IPC 共用。保留配置锁、会话锁及权限库边界；重命名前拒绝目标名称已存在的脱离会话目录的权限行，避免继承不相关授权。SQL 更新失败回滚元数据；分组删除失败恢复权限，回滚失败报告两项错误。保留现有连接、凭据及 Broker 路径，未新增数据库或公开 IPC 格式。
- 折叠偏好随分组重命名映射后再按完整目录清理，保留有效收藏和未知偏好字段。排序、重命名不会重建已有终端；删除成功后对该分组所有来源同时发出关闭，再等待原 worker，保留无关进程、屏幕与连接代次。失败的本地删除继续保留已有进程。

分组、排序、授权事务、输入路由和生命周期仍由 FsTTY 持有，没有向 slint_term 加入应用业务。本轮 SDK 源码未变：与上一交付的 14 项配套文件逐项 SHA-256 一致。配套基线仍是 FsTTY 815d2d8284619220d3b21c971e91482dc5154bc3、slint_term 2a8bd6a1ebe1599a8a7a7e8c0c6dd0fd2b02e8f2 加既有未提交修改；远端配套 revision 可获取性仍待发布前处理。

### 验证结果

| 层次 | 实测结果与范围 |
| --- | --- |
| 共享核心 | 96 项通过；新增导航、折叠与过滤、排序移除后索引、跨组追加、隐藏／快速目标拒绝、实际逻辑坐标及手势代次／误点击保护、折叠重命名与未来字段保留 |
| 共享分组事务 | 6 项通过；真实隔离 SQLite 与会话文件覆盖权限随重命名、脱离目录的权限冲突拒绝、SQL trigger 强制失败后的元数据回滚、实际临时路径阻断删除后的权限恢复、默认组保护，以及成员快照变化时零写入拒绝 |
| 原生专项 | 锁定 SDK 和本地配套 SDK 各 18 项通过，均通过严格 Clippy。新增多来源关闭用门控 worker 验证先通知所有来源、再等待，并保留无关屏幕；原队列、原始字节、后台消费、重复关闭及代次测试继续通过 |
| 中英文分组窗口 | 编译后 Slint 消息循环和真实测量坐标通过导航、折叠、Tab 循环、菜单、分组名冲突、原子保存失败／重试、保留折叠重命名、组内／跨组／分组拖动、Esc／失焦／筛选变化取消及收藏筛选禁用排序；取消后的点击保护保持 |
| 成员与进程 | 打开删除确认后在同一应用新增成员，旧确认拒绝且不删除任何成员；重新确认展示三个成员并成功删除对应本地终端。无关 CMD 继续运行并完成输出往返，屏幕对象和连接代次不变，删除后焦点回到可见行 |
| 已迁移能力 | 最终同一 Debug 程序的 groups／groups-en、editor／editor-en、list／list-en、settings／settings-en、appearance、rebind、local 共 11 场景全部退出 0；覆盖实际本地 Host、视图重建、八主题、字体字号、旧页面及失败恢复 |
| 全量入口 | npm run verify:all 最终完整单次退出码 0：前端 110 文件、900 项；Rust 合计 532 项通过、10 项按既有环境要求忽略；版本、类型、Lint、构建、格式、严格 Clippy 通过。独立 native 不在 npm 全量入口中，结果另记 |

全量日志为项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-groups-verify-all.log，首轮新增测试 Clippy 失败原文保留为 slint-m2-groups-verify-all-first.log；修正后完整重跑。原生配套专项／严格检查为 slint-groups-native-final.log，锁定 SDK 为 slint-groups-native-baseline-final.log；分组事务专项为 slint-groups-backend.log。实现及夹具编译过程中的失败未计作通过。

上述验证是编译后回调、消息循环、实际文件／SQLite 和真实本地进程，不是物理鼠标拖放、键盘／Menu 键、微软拼音、DPI、多屏或完整视觉验收。本轮未生成截图。已读取 computer-use 技能及 guidance；其原文“Do not automate terminal applications”限制终端应用自动操作，因此没有使用该技能对 FsTTY 注入系统输入；原生交互仍待人工验收。真实 SSH／Broker 安全窗口、凭据、指纹、UAC，以及跨元数据与 Broker 故障恢复也未在本轮验收。

### 新增文件与后续工作

新增 src-tauri/core/src/catalogue/interaction.rs、catalogue/interaction/tests.rs；src-tauri/src/services/group_actions.rs、group_actions/tests.rs；native/src/group_probe.rs、native/ui/group-dialog.slint。调整既有会话操作协调器、偏好映射、NativeHost、列表／菜单和工作区多来源关闭，原 Tauri 分组 IPC 仅改为共享服务调用，参数和返回类型不变。

M2 尚未完成：完整菜单其余动作、分组建议及本地目录浏览、其他应用快捷键、历史界面和完整轻量入口仍待迁移；M3 文件管理、设备状态、其余设置和 M4 桌面／升级继续按原计划推进。没有切换产品主入口或移除 WebView。版本保持 2.1.0，保留已有改动，不升级依赖，不构建安装包，不替换宿主，不提交、创建标签、推送或发布。

最终项目外验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-groups-complete-68d2bf9c06bc4b0c988a9cf6b79fcc9e。二进制 Windows x64 Debug，63,591,424 字节，SHA-256：6cf2f25c17dc4bfb9ad8a743baa7ef1af121eb6723828c41d5274f050d5220d1。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile；附原始许可、来源哈希、场景日志和 SHA256SUMS。旧副本保留。这不是安装包或 Windows Sandbox 镜像，隔离应用目录仍可读取本机已安装 Broker 的托管目录，不自动连接；所有自动变更仅针对隔离本地会话。


## M2：分组选择、目录浏览与列表菜单补齐

### 本轮实现与归属

- 原生 SSH／本地表单改用可编辑分组下拉：默认组使用空编辑值和本地化“未分组／Ungrouped”标签，现有组去重并保持目录顺序，仍可输入新名称。支持上下选择、Enter 确认、Esc 仅关闭弹层、Tab 离开；长列表将当前项滚入可见区域。分组值不写入本地化展示标签，选择只修改草稿，仍由现有保存服务提交。
- 本地起始目录增加浏览按钮。FsTTY 平台适配在独立 STA 线程创建带实际父 HWND 的 Windows IFileOpenDialog，保留文件系统／目录存在要求和工作目录；可用的当前路径用于初始位置。窗口句柄必须属于当前进程；取消返回空结果，失败保留原路径和错误，成功仅更新本次表单草稿。引用微软 [Common Item Dialog](https://learn.microsoft.com/en-us/windows/win32/shell/common-file-dialog) 和 [文件夹选择说明](https://learn.microsoft.com/en-us/windows/win32/shell/folder-id)，未增加对话框依赖。
- 列表菜单补齐按已保存默认值启动、复制终端信息和刷新。临时普通／管理员入口继续保留；默认启动复用原启动链路和权限快照。复制格式与旧 WebView 一致，仅包含名称和连接说明，不序列化凭据、私钥路径、标签或其他认证字段。既有快捷启动项不提供已保存会话的复制、编辑、刷新和删除。菜单前后 Tab／上下循环覆盖新动作。
- 新增无 UI／平台依赖的 desktop_actions 协调器，应用持有平台请求、完成状态和单调请求号；目录选择及剪贴板操作通过接口注入。只允许一个桌面操作进行，重复请求拒绝；取消等待者不取消真实操作，执行器中断也会发布完成错误。应用正常关闭先等待该协调器，再继续原会话及连接收尾。
- 表单窗口只保存当前请求号与表单代次，不持有平台任务。目录选择期间禁用表单，禁止重复保存或取消；取消、失败和成功均恢复浏览按钮的逻辑焦点。提交、关闭表单或打开平台窗口前清理分组弹层。窗口重建后不接收旧表单的迟到结果，原终端持续输出，屏幕及连接代次保持。

以上分组、菜单、剪贴板授权入口、平台窗口和结果路由均由 FsTTY 完成。slint_term 源码本轮未改，与上轮 14 项 SDK 来源哈希逐项一致。配套 revision 仍为 FsTTY 815d2d8284619220d3b21c971e91482dc5154bc3、slint_term 2a8bd6a1ebe1599a8a7a7e8c0c6dd0fd2b02e8f2 加已有未提交修改；没有将应用表单或菜单业务移入 SDK。

### 验证分层

| 层次 | 实际结果与覆盖边界 |
| --- | --- |
| 核心 | 101 项通过，其中新增 5 项覆盖桌面请求忙碌／编号、取消／失败／重试、等待者取消与关闭、执行器首次轮询前中断、非法请求不进入平台、分组值去重及信息导出不带认证字段 |
| Win32 平台 | 实际 Windows 实现编译及严格检查通过；新增测试在独立线程调用实际服务，确认无效父窗口被拒绝且不显示目录选择器。没有自动操作真实系统选择窗口或系统剪贴板 |
| 原生专项 | 锁定 SDK 和本地配套 SDK 各 18 项通过，严格 Clippy 均通过；既有生命周期、来源关闭、背压、二进制输入及后台消费测试保持 |
| 中英文表单 | 编译后 Slint 消息循环覆盖默认／现有／新分组、真实 PopupWindow 打开关闭、长分组当前项滚动、上下与 Enter、组合输入及重复 Esc／Enter、选项取消、扩展 Tab 顺序和菜单前后焦点循环 |
| 注入平台结果 | 目录与剪贴板通过显式验收接口替换：捕获非零实际父 HWND、原路径与语言参数，验证成功／取消／失败／重试、忙碌重复请求抑制、草稿及错误保留、恢复浏览按钮焦点；不将替身结果计作真实 COM 选择或剪贴板实测 |
| 存储及终端 | 选择中文目录和输入新分组后由实际 SessionService 保存并重新读取；已有本地终端不重建。默认菜单启动新建独立本地实例，原屏幕及连接代次保留。窗口在一个目录请求未完成时重建，结果随后返回也不会写入新表单，无关 CMD 完成输出往返 |
| 全部已迁移场景 | 同一最终 Debug 程序的 form／form-en、editor／editor-en、groups／groups-en、list／list-en、settings／settings-en、appearance、rebind、local 共 13 场景全部退出 0 |
| 全量 | npm run verify:all 完整单次退出码 0：前端 110 文件／900 项，Rust 合计 538 项通过／10 项按既有环境忽略；版本、类型、Lint、构建、格式及严格 Clippy 通过。独立 native 工作区另行验证 |

全量日志：项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-form-verify-all.log；原生配套与锁定检查分别为同目录 slint-form-native-final.log、slint-form-native-baseline-final.log；核心专项为 slint-form-core.log，Win32 无效父窗口专项为 slint-form-platform-test.log。实现和夹具过程中的编译失败未计作通过，旧验收副本保留。

本轮未向 FsTTY 注入 OS 键鼠输入，未操作真实系统目录选择或改写用户剪贴板，也没有新增截图。真实目录选择的成功／取消／拒绝访问／所属窗口焦点，剪贴板占用与失败，物理键鼠、IME、DPI、完整视觉、SSH／Broker／UAC 仍待人工验收；应用内回调中的组合输入标志测试不等同于微软拼音现场测试。真实 Windows 普通／管理员令牌仍未验收，不将普通本地请求通过扩大为 UAC 通过。

### 新增文件与交付

新增 src-tauri/core/src/desktop_actions.rs、desktop_actions/tests.rs；src-tauri/src/native/desktop.rs；native/src/form_probe.rs、native/ui/group-field.slint。调整 NativeHost 内部平台入口、应用持有的目录／剪贴板协调器、列表菜单、表单及退出接线；旧 Tauri GUI、公共 IPC、MCP、设置／数据库格式没有变化，没有升级或新增第三方依赖。

M2 仍未完成：标签与终端内容菜单、其他应用快捷键、历史界面和完整轻量模式入口继续迁移；M3 文件管理、设备状态及其余设置，M4 桌面和升级仍按原计划推进。原产品主入口保持，版本仍为 2.1.0。不构建安装包，不替换宿主，不提交、创建标签、推送或发布。

最终项目外手工验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-form-complete-d7f947d542a544eaa07f84650a4f5dc3。Windows x64 Debug 二进制 64,398,848 字节，SHA-256：f8d3cd9c8ed14975c3c40623573221691cf9d4b894de3a5376f32fadf9374bbe。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile；目录含原始许可、场景日志、源码来源和 SHA256SUMS，旧副本保留。这不是安装包或 Windows Sandbox 镜像。独立应用数据仍可能读取已安装 Broker 的托管目录，不自动连接；自动变更仅使用隔离本地会话。


## M2：标签与终端内容菜单、同标签重连

### 实现与职责

- 标签支持鼠标右键、Menu／Shift＋F10 菜单：关闭当前、关闭其他和关闭全部。回调使用稳定标签 UUID，关闭非活动标签保留活动标签，关闭活动标签选择相邻存活项，关闭其他保留菜单锚点；全部关闭后焦点回到新建入口。补入标签左右／Home／End 定位和工作区新建按钮，菜单前后 Tab／上下循环跳过禁用项。
- 终端内容菜单接入复制、粘贴、全选、清屏、重新连接／重启和断开／停止。选区、复制成功后的清选区、粘贴编码、鼠标模式与 Shift 右键策略继续交给 SDK。FsTTY 直接消费 SDK 的 ContextMenu 通知，不另建鼠标编码或屏幕解析链路；内容菜单键盘入口由宿主优先输入回调处理。连接未创建屏幕即失败时，提供仅启用重连的应用菜单兜底，避免无法在原标签重试。
- 菜单绑定原 TerminalHandle、SDK generation、实际屏幕 view epoch 和窗口内递增令牌。标签移除、视图重绑或重连使旧操作失效；批量关闭在同一注册表锁内检查锚点实例并移除目标，拒绝旧锚点关闭新连接。复制可用性在菜单打开时取快照，避免每帧复制整段历史选区；执行时仍走 SDK 当前视图检查。
- 菜单、标签及模态控件获得输入优先权，命中后不向 Shell 转发。Enter／Space 确认和 Esc 关闭后继续消费该次长按重复事件；组合输入期间不执行菜单动作。粘贴只在当前连接接受输入时启用，剪贴板错误写入该终端状态，失败保留选区，不再被下一次状态刷新立即覆盖。
- Workspace 增加多标签同时通知关闭、来源实例匹配后回收，以及同标签重连。重连保留标签 UUID、顺序和创建时的本地启动快照，等待旧 worker 完成后才启动新 Session／连接代次；旧输入、视图、输出事件和迟到菜单不转入新连接。重启按原版连接流程重置终端屏幕，其余标签的实例、输出和历史视口保持。关闭标签或退出会阻止排队的重连重新打开传输。

生命周期、菜单内容、焦点、稳定键和状态反馈均在 FsTTY；SDK 继续负责通用终端能力。本轮没有修改 slint_term，14 项配套来源哈希与上一阶段相同。基线仍为 FsTTY 815d2d8284619220d3b21c971e91482dc5154bc3、slint_term 2a8bd6a1ebe1599a8a7a7e8c0c6dd0fd2b02e8f2 加已有未提交修改。配套 SDK 的远端可获取性仍待发布前处理，未将本地联调覆盖当成可复现发布版本。

### 分层验证

| 层次 | 通过结果及真实覆盖 |
| --- | --- |
| 核心 | 104 项通过；新增 3 项覆盖按稳定键关闭、锚点消失拒绝、非活动标签选择保持、邻居及缺失选择回退、关闭其他保留锚点 |
| 原生生命周期 | 锁定 SDK 和配套 SDK 各 21 项通过、严格 Clippy 通过；新增门控 worker 验证批量关闭先通知全部目标、等待旧 worker 后同标签新代次、旧句柄输入拒绝、旧锚点不能关闭重连后的新实例，以及关闭／退出取消尚未开始的重连 |
| 中英文菜单 | 编译后 Slint 消息循环覆盖标签与内容菜单、禁用项、前后导航、Esc／Enter 组合输入及重复事件、原标签锚点、旧菜单令牌、屏幕 view epoch 变化、关闭其他和全部、关闭后焦点、长名称标签使用稳定键而非显示索引 |
| SDK 接口契约 | 在 UI 线程创建独立 SDK 屏幕并注入协议：括号粘贴保留 UTF-8 与规范化换行，X10 右键发送含 0x80 的原始字节且不弹本地菜单，Shift 右键只产生一个菜单通知。此项是接口／协议注入检查，不是远端 SSH 右键拖动验收 |
| 剪贴板与缓冲 | 使用 SDK 可注入的内存剪贴板覆盖复制成功清选区、写失败保留选区、读取失败反馈及实际本地粘贴路径；没有改写系统剪贴板。菜单取消不改变历史浏览位置，清屏保留连接及屏幕对象并清理历史 |
| 实际本地 Host | 多个 CMD 实例验证关闭非活动项不影响活动输出、关闭其他仅保留锚点、停止保留已显示输出、同标签重启产生新 SDK generation 并拒绝旧句柄输入。另将起始目录设为不存在，使连接在创建屏幕前失败；创建隔离目录后从该标签菜单重试成功，并完成输出往返；临时目录及所有验收进程已清理 |
| 回归场景 | 同一最终 Debug 程序的 menus／menus-en、form／form-en、editor／editor-en、groups／groups-en、list／list-en、settings／settings-en、appearance、rebind、local 共 15 场景全部退出 0 |
| 全量 | npm run verify:all 完整单次退出码 0：前端 110 文件／900 项，Rust 合计 541 项通过／10 项按既有环境忽略；版本、类型、Lint、构建、格式及严格 Clippy 通过。独立 native 的专项另行运行 |

全量日志：项目外 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-menus-verify-all.log；配套和锁定原生专项／严格检查分别为 slint-menus-native-final.log、slint-menus-native-baseline-final.log；核心专项为 slint-menus-core.log。首轮原生 Clippy 的新增夹具切片克隆告警已修正，失败原文仍在 slint-menus-native-clippy.log；实现及夹具过程中的编译失败不计作通过。

物理键鼠、实际 Menu／Shift＋F10、微软拼音、跨屏 DPI、最小窗口及完整视觉、真实系统剪贴板占用，以及 SSH／Broker／UAC 仍待人工验收。远端鼠标拖动、按钮释放及运行中模式切换未在真实 SSH 中验收。本轮没有 OS 输入注入或新增截图；读取的 computer-use 26.1117.41037 guidance 仍明确禁止自动操作终端应用，未将回调及逻辑焦点测试描述为物理交互验收。

### 新增文件与交付边界

新增 src-tauri/core/src/workspace_actions.rs；native/src/workspace_menu.rs、menu_probe.rs；native/ui/workspace-menu.slint、workspace-tab.slint。修改既有 Workspace、生命周期测试、原生主窗口及菜单／模态输入保护，没有改动第三方依赖、配置、数据库、公开 IPC 或 MCP。

M2 仍未完成：其他应用快捷键、历史界面和完整轻量入口继续迁移；M3 文件管理、设备状态与其余设置，以及 M4 桌面／更新仍按原计划推进。原产品主入口保持，版本仍为 2.1.0，不构建安装包，不替换宿主，不提交、创建标签、推送或发布。

最终项目外手工验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-menus-complete-6bdfe6942b094deba3c8e78368603b57。Windows x64 Debug 二进制 65,182,208 字节，SHA-256：dd4bccc15aa479a9c163108a35f94edfbbea8bd9a318c4c731f7055e1c292a4c。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile；保留旧验收副本，目录含许可原文、场景日志、来源及 SHA256SUMS。这不是安装包或 Windows Sandbox 镜像；隔离应用目录仍可能显示已安装 Broker 的托管元数据，不自动连接，自动操作仅针对隔离本地会话。


## M2：历史命令浏览、搜索与安全填入

### 实现与职责

- 迁移历史入口、中英文弹层、搜索、100 条分页、加载更早记录、上下键选择、Enter 填入及 Esc 关闭。列表保持原 SQLite 的先旧后新顺序，初始定位最新项；加载更早页时按记录 ID 保留当前选择。搜索合并 200ms，查询及数据库访问在后台，不阻塞 UI。时间暂显示原记录的 ISO 时间；弹层拖动缩放、尺寸偏好和历史管理设置尚未迁移。
- 无 UI 依赖的 fstty-core::history 持有查询代次、分页游标及结果，原 NativeHost 适配已有 CommandHistoryService；没有新增 IPC、MCP 工具或数据库格式。过期搜索、关闭后的响应、重复分页及失败结果均受协调器约束；空闲轮询只读 revision，不每帧克隆历史列表。
- 窗口侧操作绑定 TerminalHandle、SDK generation、实际 view epoch 和弹层令牌。切换标签、停止、重连或重新挂载视图使旧选择失效；选择命令不附加回车。实际写入前再次验证当前本地清行能力，拒绝控制字符、空白和超过 64KiB 的输入，校验失败不关闭连接。
- 沿用已保存的历史／搜索快捷键，默认 Ctrl＋Shift＋H／Ctrl＋F；仅终端内容有焦点或历史弹层已打开时生效。宿主优先入口消费匹配键，IME 期间不启动或填入，Enter／Esc 长按在弹层关闭后仍被消费。快捷键录制页面的其他动作继续列入后续迁移，未宣称原生页面已可编辑全部快捷键。
- 本地命令继续由 Host 结构化通知写历史，远端命令继续走 SDK 事件，不增加第二条输出解析链路。保留默认允许重复记录的口径：选择、填入及复制不新增历史；一次明确执行仅新增一条记录。

### 实测发现与两库配套修复

真实 Git Bash／ConPTY 暴露旧 F12 清行前缀被解释为命令文本的问题（出现 [24 与 7~echo）；只有用户明确回车才执行，但不能将该前缀作为安全填入方式。该失败及夹具早期能力／去重假设错误的日志保存在项目外，不计为通过。

FsTTY 的 Bash 钩子保留旧 GUI 使用的原绑定和 input:clear 通知；仅在 Ctrl＋X、Ctrl＋Y 组合没有函数／宏占用时增加 kill-whole-line 绑定，在当前 emacs 模式、实际绑定匹配时额外发送带原令牌的 clear-control 通知。旧 WebView 对该未知通知返回空，不改变原协议与行为。宿主负责部署、能力和连接生命周期；不把配置或业务决策下放 SDK。

slint_term 仅增加 LocalHistory::ClearControlBinding 的令牌校验、解析，以及 Integration::local_history_control_input 的控制字节编码与输入校验。SDK 不安装 Shell 钩子、不持有应用设置、不附加回车。原生端仅在该新能力成立时直接清行填入；其余本地 Shell／自定义键位／Vi 模式走已有复制回退，不再冒险发送失效 F12 前缀。剪贴板失败保持弹层并允许重试。CMD 和 PowerShell 直接清行仍需独立适配与原生验收，本轮未宣称这两条路径可直接替换草稿；超过现有桌面复制上限的回退请求会明确报错。

FsTTY HEAD 仍为 815d2d8284619220d3b21c971e91482dc5154bc3，SDK HEAD 仍为 2a8bd6a1ebe1599a8a7a7e8c0c6dd0fd2b02e8f2，均包含保留的配套工作区改动。本轮 SDK 修改 crates/core/src/fstty.rs 与 docs/api.md；在发布可达的配套 revision 前，正式锁定依赖不能复现这些未提交能力。锁定 SDK 的兼容编译／单元通过不等同于支持新的物理快捷键与控制键填入；生产联调使用 --sdk-dir 和 sdk-next。

### 验证记录

| 层次 | 实际结果 |
|---|---|
| 核心协调器 | 新增 3 项：旧搜索／关闭后响应不覆盖、单飞分页与失败保留及去重合页、保存快捷键的焦点／修饰键／IME 边界；核心全量 107 项通过 |
| SDK 核心 | 2 项单元与 18 项协议集成通过；新增错误令牌拒绝、控制键前缀、无回车及非法命令拒绝 |
| 原生单元 | 配套及锁定 SDK 各 23 项通过，新增命令合法性及不会自动执行、本地已认证能力、执行阶段撤销能力及旧 F12 拒绝；严格 Clippy 通过 |
| 真实历史链路 | 同一进程以实际 SQLite、Git Bash 与 CMD 验证初始页／更早页、搜索与错误恢复、稳定记录 ID、旧令牌、IME、长按、标签切换及重绑、屏幕／代次保留、先填入再明确 Enter、只新增一条执行记录；复制平台使用可注入替身验证失败及重试，没有改写系统剪贴板 |
| 原生回归 | 项目外 e3666b8b1d5c4fd2bdd03a49b5aaaa32 副本上 history／history-en 及此前 15 场景全部退出 0。随后仅去掉历史工具栏默认内边距；最终 ready 副本重新通过 history／history-en，重新构建及严格检查；未把此前 15 场景描述为在最后布局二进制上重跑 |
| 全量 | npm run verify:all 退出 0：前端 110 文件／900 项，Rust 合计 544 项通过／10 项按既有环境忽略；版本、类型、Lint、构建、格式与严格 Clippy 通过。最后工具栏纯 Slint 调整由原生编译、严格检查及中英文窗口回归覆盖 |

日志位于 C:/Users/fengshi/AppData/LocalLow/ft-regression：slint-m2-history-verify-all.log、slint-history-native-final.log、slint-history-native-baseline-final.log、slint-history-native-clippy-final.log、slint-history-baseline-clippy-final.log、slint-history-sdk-core.log。中英文窗口通过 Slint 自身 take_snapshot 导出 10 组真实渲染截图，含浅色／暗色、两套玻璃和窄窗口；均在项目外。实际观察并修正了历史工具栏的高 DPI 布局裁切。

这里的真实窗口／Host 指应用自身回调与消息循环及本地进程，并非 OS 键鼠输入注入。物理 Ctrl＋Shift＋H／Ctrl＋F、微软拼音、跨屏 DPI、真实剪贴板争用、SSH／Broker／UAC 及本地清行的其他 Shell 仍待验收。computer-use guidance 禁止自动操作终端应用，本轮未绕过该限制，也未将框架回调当成物理交互验收。

### 新增文件与交付

新增 src-tauri/core/src/history.rs、native/src/history.rs、native/src/history_probe.rs、native/ui/history.slint。修改原生窗口／菜单／模态焦点接线、运行时与测试、NativeHost 的内部只读查询及 Bash 钩子；保留既有改动，没有新增第三方依赖。

M2 尚未完成：其他应用快捷键、远端 Shell 探测／钩子与历史完整管理、弹层尺寸偏好及完整轻量入口继续迁移；M3 文件管理、设备状态及其余设置，M4 桌面／更新仍按原计划推进。当前版本保持 2.1.0，不切换产品入口、不构建安装包、不替换宿主、不提交、创建标签、推送或发布。

最终项目外手工验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-history-ready-9f3c87e623c84778aa3db9fe222e7509。Windows x64 Debug 二进制 66,219,520 字节，SHA-256：ea5fa40c1c0ea14a5a9fe2a157509c9197442f2919cde97246b74b453614a189。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile，目录保留许可、截图、日志、源码来源及 SHA256SUMS；旧副本保留。这不是安装包或 Windows Sandbox 镜像。隔离应用目录仍可能读取已安装 Broker 托管目录，不自动连接，自动变更仅使用隔离本地数据。


## M2：应用快捷键与九项录制统一

### 实现与边界

- 接入复制、粘贴、新建终端、前后切换标签，继续复用历史／搜索和字号快捷键，九项动作都读取同一份已确认保存的设置。新增 core::shortcuts::Action，统一动作标识、显示、编辑／恢复、可清除范围、匹配和标签循环；复用现有校验、提交后发布及原子保存，不改变设置 JSON、数据库、公共 IPC 或 MCP。保留 FontAction 兼容入口。
- 设置页展示全部九项，支持键盘录制、冲突及保留键检查、Esc 取消、单项恢复和全部恢复。复制、粘贴、历史、搜索按既有必填结构禁止清除；其他五项可清除。仅字号动作接受带修饰键的滚轮，其他动作录制滚轮会报错并继续录制当前项。保存失败继续使用上一次成功的绑定。
- 生产窗口和验收夹具调用同一个 KeyHandler：设置／录制和表单优先，再处理历史、菜单、列表、应用动作及字号。弹窗、菜单、历史搜索、普通输入框和筛选控件不触发工作区快捷键；IME 期间不触发。配套 SDK 模式移除 SDK 默认的复制／粘贴／历史绑定，避免改绑后旧组合继续生效，普通未匹配按键仍由 SDK 编码。
- 新建沿用原表单，按键长按不会重复打开或启动进程；前后标签保持原有循环及长按切换，空列表／单项安全处理。复制仅在终端内容有焦点且有选区时消费，无选区时放行给 Shell，保留 Ctrl＋C 中断路径。粘贴只在当前终端可输入时执行；复制／粘贴同一按键长按不重复操作。
- 复制、粘贴、选区清理和终端编码仍由 SDK 完成，FsTTY 只决定快捷键作用域和动作。本轮没有修改 slint_term；上一轮配套 SDK 的 15 份来源文件逐一校验未变。未增加终端解析或键鼠编码旁路。

### 实际发现与修正

1. 新建快捷键打开表单后，取消原先返回列表搜索框。现在保存来源 TerminalHandle，返回时核对工作区仍持有同一实例，再选择原标签并恢复终端焦点；若已移除则回退列表。列表入口继续沿用既有恢复逻辑，避免同 ID 重连后被旧来源转发。
2. 快捷键列表曾在每次提交后替换模型，焦点请求可能丢失。现在保留模型，只更新行数据；保存／取消后，将焦点请求排到设置状态已发布的下一 UI 帧。新录制、关闭页面及窗口失去焦点都会清理旧请求；不增加持续抢焦点或延迟重试循环。验收等待实际焦点属性，有明确失败期限，不依赖固定帧数或调用次数。
3. 实际截图发现原生设置侧栏没有固定 x／y，造成窄窗口遮挡。已显式定位左侧；快捷键窄窗口使用标题在上、控件在下的排列，并在滚动后检查目标行可见及焦点轮廓。没有调整终端实例或连接。

### 验证记录

| 层次 | 实际结果 |
|---|---|
| 核心 | 快捷键专项 11 项通过；新增九项编辑／清除／恢复规则、焦点／选区／IME／改绑路由、空／单项／循环标签，以及非字号拒绝滚轮；核心全量 111 项通过 |
| 原生单元 | 配套 SDK 与锁定 SDK 各 23 项通过，二者严格 Clippy 通过。锁定 SDK 仅作为兼容编译与单元基线，不能替代配套 SDK 的真实宿主优先输入入口 |
| 编译后窗口 | 中英文实际 Slint 窗口分别验证九项录制、保存失败及重试、必填项不可清除、可选项清除、恢复、滚轮作用域、Esc／IME／重复键、保存后实际焦点、Ctrl＋F 录制不触发历史；使用与生产相同的按键分发入口 |
| 本地 Host | 三个隔离 CMD 验证循环切换、新建仅打开表单、取消回到来源终端、改绑与清除即时作用于新按键、编辑／弹窗隔离；剪贴板替身验证复制失败保留选区、成功清选区、粘贴失败及重试和长按去重；明确 Enter 后完成实际输出往返，所有原屏幕对象与 SDK generation 保留 |
| 回归 | 同一最终二进制的 settings／settings-en、application／application-en、history／history-en、menus／menus-en、form／form-en、editor／editor-en、groups／groups-en、list／list-en、appearance、rebind、local 共 19 场景全部退出 0 |
| 全量 | npm run verify:all 退出码 0：前端 110 文件／900 项，Rust 548 项通过／10 项按既有环境忽略；版本、类型、Lint、构建、格式和严格 Clippy 通过 |

全量日志在 C:/Users/fengshi/AppData/LocalLow/ft-regression/slint-m2-app-shortcuts-verify-all.log；原生配套／锁定单元与严格检查为 slint-app-shortcuts-native-final.log、slint-app-shortcuts-baseline-final.log、slint-app-shortcuts-clippy-final.log、slint-app-shortcuts-baseline-clippy-final.log；核心专项为 slint-app-shortcuts-core.log。失败夹具和误取旧二进制的隔离副本保留在项目外，没有计入通过结果；最终复制前已确认构建完成并校验源／目标二进制哈希一致。

截图由 Slint take_snapshot 导出，覆盖中英文常规与窄窗口设置页、目标控件焦点，以及历史的四类配色；原始 BMP 与 PNG 均在项目外。框架回调、逻辑焦点、实际本地进程与文件保存不等同于物理键鼠验收，未改写系统剪贴板。物理 Ctrl 组合键、微软拼音、系统剪贴板占用、跨屏 DPI、真实 SSH／Broker／UAC 仍待验收。[computer-use 指南](C:/Users/fengshi/.codex/plugins/cache/openai-bundled/computer-use/26.1117.41037/skills/computer-use/SKILL.md)明确规定“Do not automate terminal applications such as Windows Terminal, Command Prompt, or Windows PowerShell.”，因此没有用 OS 输入注入替代这些人工项目。

### 新增文件与交付

新增 src-tauri/core/src/shortcuts/actions.rs、native/src/application_input.rs、native/src/application_probe.rs。修改现有录制器、设置页／列表焦点属性、统一按键分发、来源表单焦点及设置验收；保留其他未提交改动，没有新增依赖，也没有修改 SDK。本轮关闭 M2 的其他应用快捷键及其录制迁移项。

M2 尚需远端 Shell 探测／钩子、历史管理与尺寸偏好、完整轻量入口；M3 页面和 M4 桌面升级仍按原计划。版本保持 2.1.0，原产品入口保持，不构建安装包、不替换宿主、不提交、创建标签、推送或发布。

项目外独立验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-shortcuts-checked-b9cd4ead3aac4dc9aa7e5396a0a2dac0。Windows x64 Debug 二进制 66,660,864 字节，SHA-256：758867f6e78d229c9310c5b971294debb8e09a0e8a3b3280a51ca682acfb3883。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile；附许可、截图、日志、两库源码来源及 SHA256SUMS，保留旧包。这不是安装包或 Windows Sandbox 镜像；隔离目录仍可能显示已安装 Broker 的托管元数据，不自动连接。


## M2：轻量模式入口、原生托盘与同会话恢复

### 实现边界与持有关系

- FsTTY 增加应用级轻量模式状态机和生产窗口循环。进入时先确认，等待外观、快捷键及列表偏好保存，再写入已有 lightweight-mode.v1.json；只有成功后才结束窗口事件循环。主窗口、TerminalBinding 和行图像随视图销毁，Workspace、SDK Session、解析器、SSH／本地 Host、后台任务及设置控制器继续由应用持有。
- 最小恢复托盘放在 FsTTY 平台层，不下沉 SDK。Windows 消息线程持有隐藏工具窗口和通知区图标，提供显示主窗口／退出；图标注册失败则禁止进入无窗口模式，已有轻量模式启动时回到正常窗口。注册失败、消息循环中断及 Explorer 重启后的重新注册失败均反馈错误。没有新增 crate 或原生透明窗口效果，只显式启用已有 windows-sys 的 GDI／LibraryLoader 功能。
- 主窗口从托盘恢复时先保存正常模式，重新加载已保存的会话资料，再清理进入前已知、恢复时确已删除的资料所对应标签。临时本地标签不参与这种清理。重新创建窗口并绑定原 SDK Session，先显示原视口，再 fit；保留标签顺序、活动标签、列表查询／筛选、选择及本次进程内窗口位置、普通尺寸和最大化状态。
- 按钮位于原生工作区和常规设置侧栏，共用同一入口与确认流程，支持不再询问。模态、录制、安全确认、资料保存期间禁止进入；设置页字号文本必须合法。确认及准备阶段阻止工作区输入，取消返回入口；保存失败保留可见窗口和连接并显示错误。恢复设置保存失败时仍显示窗口，暂禁再次进入轻量模式，可通过托盘重试。普通关闭窗口保持完整退出。
- 重复进入／恢复／退出归并到当前阶段，准备或恢复期间的退出等待该次 I/O 完成；迟到完成不能重新打开已退出状态。退出沿用现有任务取消、共享清理期限、连接／Host 与 SDK 关闭链路。正常轻量切换不会调用 Workspace.shutdown。上次退出为轻量模式时下次仅启动托盘，不自动连接任何旧标签。
- 新后端入口仅复用旧轻量服务的设置读取和原子保存，不调用旧 WebView 画面缓存、输出重放或 vt100 旁路解析。公共 IPC、MCP、配置和数据库格式不变。slint_term 本轮不修改，视图分离／重绑仍由 SDK 提供。

### 验证设计与限制

- core 状态机覆盖取消、保存失败回滚、重复及迟到回调、准备期间恢复排队、恢复期间退出和窗口重建失败；后端测试验证兼容设置文件、重载及临时文件写入失败时内存／磁盘同时保持上次成功值。
- 新增 --smoke-lightweight／--smoke-lightweight-en，共用生产窗口循环、真实 Win32 托盘消息循环和真实 CMD Host。检查托盘启动不自动重连、确认／取消／按键隔离、进入失败、字号未完成保存的刷新、组件及绑定弱引用失效、无视图时继续输出、同实例／屏幕／代次／顺序／活动标签／查询／滚动锚点／选区恢复、重复恢复、不再询问、恢复保存失败可达及重试、轻量模式直接退出。
- 取样前核对实际 fit 尺寸；新窗口截图等待 FemtoVG 实际可截图后推进，不用固定延时充当渲染就绪。旧历史夹具发现真实 CMD 就绪命令可能额外记录，已取消固定 152 条假设，改为全部 150 条种子、指定命令和 ID 唯一性核对；生产历史逻辑不变。
- 托盘信号由应用自身消息入口发送，不注入 OS 键鼠；确认按键调用与生产共用分发器。物理托盘菜单、Explorer 真正重启、真实 SSH／SFTP 传输中进入轻量模式、跨屏 DPI／最小化／多显示器位置恢复仍待人工验收。删除已保存资料后的清理已接入，真实远端及跨进程删除场景未在本轮原生夹具验收。M3 文件任务页面尚未迁移，不能把保留后台服务描述为该页面已验收。

### 新增文件及阶段状态

新增 src-tauri/core/src/native_lifecycle.rs、src-tauri/src/native/tray.rs、native/src/lifecycle.rs、native/src/lifecycle_probe.rs、native/ui/lightweight-dialog.slint；调整原生窗口和常规设置入口、旧轻量服务设置门面及 NativeHost，补充历史夹具稳定性验证。完整托盘偏好、单实例唤回、系统开机启动、安装和更新仍属于 M4。

本轮完成 M2 轻量入口的最小纵向链路。M2 的远端 Shell 探测／钩子、历史管理及跨启动尺寸偏好等仍需继续；M3 页面和 M4 平台升级没有完成。保留全部已有未提交改动，版本保持 2.1.0，不构建安装包、不替换宿主、不提交、推送、创建标签或发布。

### 本轮实测结果

- npm run verify:all：退出码 0。前端 110 个文件／900 项测试通过，类型／Lint／前端构建通过；Rust 工作区严格 Clippy 通过，554 项测试通过，10 项既有忽略。其中 core 共 115 项，本轮新增轻量状态机 4 项。
- 配套 SDK 与锁定 SDK 的原生单元测试各 23 项通过，严格 Clippy 均通过；后端新旧配置兼容及回滚专项通过。版本保持 2.1.0，SDK 的 15 份配套来源逐一核对，本轮未变。
- 同一最终二进制的 21 组原生／Host 场景全部退出 0：轻量、设置、应用快捷键、历史、菜单、表单、编辑、分组和列表分别覆盖中英文，另有外观、重绑和本地三类 Shell。生成 22 张 PNG 和 22 份原始 BMP，截图均在项目外。窗口验收结束后没有残留 fstty-native 进程。
- 独立 Windows x64 Debug 验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-lightweight-reviewed-9a2bf37166e246b28a3929ff49f0e3f5。二进制 67,455,488 字节，SHA-256：1f3fd1ad66cb6e1d16ac72789612313fc3d13277f2a060008be16b1e415b4654。Start-FsTTY-Native.cmd 使用独立 manual-data／manual-profile，附许可证、场景退出结果、原生日志、全量检查日志、来源清单及 SHA256SUMS。保留全部旧目录；这不是安装包或 Windows Sandbox 镜像，不替换宿主安装。
- 初始检查中的首次 fit／截图就绪时序及历史夹具固定数量问题已修正，最终结果来自修正后同一二进制；没有用重试失败命令掩盖未解决的产品错误。物理键鼠、真实 SSH／SFTP 及 Explorer／DPI 未完成项按上文保留。


## M2：远端 Shell 元数据、受保护钩子与历史链路

### 分工与接入

- NativeHost 原有 SSH 建连已经返回登录 Shell 和主目录，原生 Host 适配曾丢弃这两项。本轮通过内部 RemoteMetadata 传递，并以绝对、无控制字符的路径初始化运行时目录；后续目录和命令继续只消费 SDK 事件，不增加输出旁路解析，不改公共 IPC、MCP、会话或数据库结构。
- FsTTY core::remote_shell 持有一次性启动策略：等待协议就绪、记录是否安装、处理用户输入、排队输入、备用屏、关闭、安装错误和十秒超时。UI 仅展示中英文状态，普通输入保持可用。原生运行时在同一个 Terminal 锁内核对最新 SDK 状态和备用屏，避免使用已排队的旧提示符事件；关闭可打断正在等待的钩子写入。
- slint_term 增加只读 Terminal::shell_state／Integration::state，以及兼容的 activate_at_prompt 入口；保留旧 activate。SDK 负责 OSC 状态、模板生成、一次性激活和令牌校验；带当前令牌的 fstty-ready 回执确认安装完成。FsTTY 不复制 SDK 脚本或解析规则，SDK 不读取应用设置、调度重试或持久化历史。
- 用户已经输入、输入队列非空或进入备用屏后不再自动安装；原生 OSC 633 命令检测存在时直接使用该能力，不注入第二套钩子。只有安装回执在期限内到达才更新确认状态，不重试注入。断开后重连创建新 Session 和新随机令牌，旧输入、旧令牌回执不能复活新连接；视图隐藏／轻量模式保留原状态和令牌。
- 托管命令由 SDK 过滤内部钩子、错误令牌和同一周期的重复报告，再由 FsTTY 写入现有历史库。本地终端仍以 Host 结构化记录为来源，不因本轮远端适配增加双写。

### 就绪边界与剩余缺口

本轮只在收到明确的命令行阶段协议标记时自动注入。登录 Shell 名称、欢迎文字、文本里的 $／#、安静若干毫秒，均不能证明前台正在等待 Shell 命令，因此没有使用这些启发式判断。没有就绪标记的普通 Bash／Zsh 目前保持可输入、显示降级状态，不能将这部分描述为完整自动集成已完成；原 Tauri 链路保持原样。未知登录 Shell 如已有原生命令协议，仍可使用原生能力。

目录在当前会话及视图恢复中保留；跨启动目录／窗口偏好、完整历史管理页面仍待后续 M2。真实 SSH／Broker 的提示符时序、无标记 Shell 的安全接入及真实 Zsh 钩子执行仍待验收，不以本地 Bash 替身代替。M3／M4 及原产品入口均未切换。

### 验证方法

- 核心策略检查一次性安装、原生／未知／本地能力、用户输入、前台程序、超时、写入失败及迟到回执；SDK 检查所有拆包位置的正确／错误令牌、忙碌状态、原生能力和分离重绑状态。
- 原生 FakeHost 回归两种脚本选择、普通提示符文字不触发、真实协议就绪才触发、托管／原生报告不双写、无视图持续目录及历史、满写队列关闭、重连新令牌与旧输入隔离。
- 新增 --smoke-shell：受控真实 Git Bash／ConPTY 作为传输替身，通过夹具明确发出就绪标记，随后调用生产 Workspace／SDK／写入链路。检查一次安装、真实回执、空格及中文目录、实际命令仅在独立远端历史库落一条、内部脚本不入库，以及无视图继续输出／历史。夹具持有两个独立服务数据目录，共享已初始化的进程日志，避免全局日志重复初始化。本地 Host 结构化历史保存在另一目录，不能冒充远端 SDK 的入库结果。
- 没有 OS 键鼠注入，也没有连接外部服务器。真实 SSH、Zsh、物理输入／IME／DPI 及完整屏幕程序往返仍按原计划待验收。

### 文件及版本

新增 src-tauri/core/src/remote_shell.rs、native/src/remote_shell.rs、native/src/shell_probe.rs；调整 Host／运行时和状态展示。SDK 修改 crates/core/src/fstty.rs、crates/core/src/lib.rs、crates/core/tests/terminal.rs、docs/api.md，其余前轮改动保留。两库基线 revision 不变；本地 --sdk-dir 配套联调，新接口尚未发布。旧锁定 SDK 路径可编译并安全降级，不代表新功能已在该旧 revision 可用。版本保持 2.1.0，不升级依赖、不打包安装器、不提交、推送、打标签或发布。

### 本轮实测结果

- npm run verify:all 退出 0：前端 110 文件／900 项通过；Rust 工作区 558 项通过、10 项既有忽略；格式、类型、Lint、前端构建和严格 Clippy 通过。core 全量 119 项，包含新启动策略 4 项。
- 原生配套 SDK 单元 28 项通过；旧锁定 SDK 单元 24 项通过；两条路径严格 Clippy 通过。SDK 全工作区 46 项通过，1 项既有 OpenSSH／Bash／Zsh／tmux／Vim 环境夹具忽略；SDK 全工作区严格 Clippy 通过。
- 最终同一二进制的受控真实 Bash 和既有 21 组原生场景全部退出 0，合计 22 组。保留 22 张 PNG 和 22 份 BMP，窗口场景与 verify:all 顺序运行。未以本地 Bash 传输替身替代真实 SSH／Zsh 验收。
- 独立 Windows x64 Debug 验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-shell-reviewed-7dd44c03a0dc4e67a05f2554563ae6ac。二进制 67,565,056 字节，SHA-256：d03923c09c53b66be21b88e5eda3b78412f64297138e1e77961527a4e9e45647。附独立启动入口、许可、截图、日志、场景结果、两库来源和 SHA256SUMS；保留旧目录，不替换宿主安装。
- 本轮新增 FsTTY 三个文件，SDK 增改四个既有文件；配套来源清单记录全部当前未提交源码。SDK 新能力仅在本地配套模式可用，提交／发布新版 revision 后才能更新锁定入口，当前未做这些操作。


## M2：历史管理与跨启动窗口偏好

### 历史管理

- 常规设置新增命令历史统计、去重、JSON 导入／导出、清空及刷新。复用已有 CommandHistoryService、事务、JSON 格式和数据库，不扩展公共 IPC、MCP 或表结构。开启去重且已有重复记录时确认合并；清空同样确认，默认焦点在取消。所有数据库及文件工作均在后台执行。
- 应用级 core::history_management 串行持有操作与完成状态，保存成功后更新设置；失败保留上一次确认的设置与计数。窗口关闭或设置页离开后，已提交操作继续收尾，完整退出等待完成。打开设置时刷新统计，失败可显式刷新重试。
- 导入／导出共用 FsTTY 桌面请求控制器，使用独立 STA 线程上的 Win32 JSON 文件对话框、真实所属窗口校验、取消处理和导出覆盖确认。文件路径只在发起的设置视图仍有效时提交；迟到选择不转发到新视图。选择器仅返回路径，实际读取／写入仍由现有历史服务验证和执行。
- 远端命令历史改由 FsTTY 工作区持有的 128 条有界队列串行保存。数据库导入／导出占用锁时，单次写入不阻塞终端输入或标签关闭；队列满时施加背压，关闭仍可中断等待。单标签关闭不等待数据库，完整退出在终端 worker 结束后刷完已接受记录。写入失败保留终端连接并报告错误，不由 SDK 执行数据库工作。
- 成功修改历史会推进数据库代次；历史浏览器在操作进行中或代次变化时使旧目标失效，避免旧列表、旧查询或旧选择继续填入。SDK 不参与历史管理或文件对话框，本轮不修改 slint_term。

### 跨启动窗口偏好

- 新增独立 native-window.v1.json，原子保存普通窗口的逻辑尺寸、屏幕位置和最大化标记；不读取 WebView 偏好，不写收藏、分组或应用设置文件。缺失时保留既有默认窗口，损坏、未知版本、过大或无效内容明确报错，不覆盖主文件；保留当前文件的未知扩展字段。
- 窗口移动／缩放在停止变化 500ms 后合并保存，写入串行，保存期间的新变化保留最新值。旧请求失败后仍优先处理已排队的新变化；失败保留上次已保存布局，不把旧响应应用回正在操作的窗口。关闭前刷新最后状态，轻量模式仍优先恢复本次进程内视图快照。
- 恢复时限制尺寸，检查可用屏幕中的标题区域，旧位置不可达时使用系统默认位置，最大化不覆盖普通尺寸；最小化状态不写入。窗口恢复只接回界面，不启动旧标签、不重连 SSH，不重建现有终端实例。
- 当前实现覆盖窗口偏好，不等于全部跨启动工作区偏好已完成：目录偏好、标签／右栏布局等继续按后续迁移范围接入。真实混合 DPI／跨显示器和拔除显示器验收仍待人工。

### 验证方式及边界

- 核心测试覆盖串行管理、失败保留旧值、变更代次、默认配置、非法尺寸／版本、屏幕可见性、原子替换失败及损坏主文件拒绝覆盖。原生单元补充旧保存失败、最新尺寸仍保存及退出等待，以及历史慢写不阻塞输入／关闭、129 条已接受记录的满队列关闭与退出刷盘。
- --smoke-management／--smoke-management-en 使用真实 SQLite 和本地 Host，通过编译后的 Slint 回调验证统计、去重确认／取消、键盘确认及长按隔离、导入导出、含有效首项及无效后项的文件整体拒绝且无部分写入、文件选择取消及离开设置后的迟到结果。文件选择效果使用替身，校验所属窗口和语言；真实 Win32 文件对话框仍待人工，不能把替身测试记成原生选择器验收。英文页面的部分后端原始错误仍保留服务返回的中文详情，完整原生文案统一尚未完成。
- --smoke-layout-save 与 --smoke-layout-load 在两个独立进程中共用隔离数据，验证普通逻辑尺寸 1120×780、最大化标记、恢复后取消最大化以及不自动开启终端。已有终端屏幕对象和代次由管理场景与原有轻量／重绑场景交叉检查。
- 全部测试数据、截图及验收程序放在项目外；不进行 OS 键鼠注入。保持 2.1.0，不升级依赖，不构建安装包、不替换宿主、不提交、推送、创建标签或发布。

### 新增文件及剩余范围

新增 src-tauri/core/src/history_management.rs、src-tauri/core/src/window_preferences.rs、native/src/history_management.rs、native/src/window_preferences.rs、native/src/management_probe.rs、native/src/runtime/history_writer.rs、native/ui/history-settings.slint。复用已有确认保存控制器和平台接口，只为既有 Windows 依赖显式启用所用的 Shell Common API 功能，不更新依赖版本。

M2 仍包含无就绪标记 Shell 的安全接入、真实 SSH／Zsh／Broker 验收及其余工作区偏好；M3／M4 尚未完成，产品入口不切换。两库基线 revision 保持不变，SDK 配套源码本轮只校验，不修改。

### 本轮实测结果

- npm run verify:all 退出 0：前端 110 文件／900 项通过；Rust 工作区 561 项通过、10 项既有忽略；core 122 项。格式、类型、Lint、前端构建及工作区严格 Clippy 通过。该入口不包含独立 native 工作区，原生部分另列。
- 原生配套 SDK 单元 31 项、旧锁定 SDK 单元 27 项全部通过；两路径严格 Clippy 和配套最终 Debug 构建通过。慢写与满队列分别验证输入不中断、标签可关闭、重复退出共享收尾及 129 条已接受记录刷盘。
- 最终同一二进制 26 组场景全部退出 0，包括新增中英文管理 2 组、跨启动布局 2 个独立进程及既有 22 组。管理场景使用真实 SQLite／CMD 和编译 Slint 回调；选择器为注入替身。保存 32 张 PNG 和 32 份 BMP，无 OS 键鼠注入，不替代真实文件选择器／SSH／DPI 验收。
- 独立 Windows x64 Debug 验收目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-history-window-reviewed-045e5d9e947d43ef997b9eedc474e97a。二进制 68,765,184 字节，SHA-256：2d5d91b3fc3c12384d82cdc85c328e7ec56529cc7ce9ef99985286f7b039f529。附隔离启动入口、许可、截图、验证日志、场景结果、源码来源及 SHA256SUMS；保留旧目录。此目录为独立程序及测试材料，不是安装包或 Windows Sandbox 配置。
- 新增 7 个 FsTTY 文件；来源清单涵盖当前 111 个 FsTTY 源文件／文档和 17 个 SDK 配套源文件。SDK 17 个来源文件均与上一轮 SHA-256 一致，本轮没有修改 SDK，也未重复将上一轮 SDK 全工作区测试记作新结果。
- M2 剩余项及原生限制见上文；M3／M4、主入口及版本不切换。保留现有改动，不构建安装包、不替换宿主、不提交、推送、创建标签或发布。


## 2026-11-22 M2：待连接标签恢复与侧栏布局

### 实现与职责

- 新增独立 native-layout.v1.json，仅保存标签 ID、会话引用、创建时的本地权限快照、活动标签及左侧栏宽度／折叠。快速本地终端与已保存本地会话使用不同内部类型，不会把已删除会话降级成快速启动。文件不保存凭据、连接目标、终端输出、命令或脚本；原公共 IPC、MCP、应用设置和数据库不变。
- 启动从当前会话列表解析已保存引用，保留标签 ID、顺序及活动项；已删除引用被过滤，活动项缺失时选第一个有效标签。只创建 Restored 应用状态，不调用 Host，不创建 SDK Session、PTY、连接或 UAC。每次应用启动只恢复一次；轻量恢复继续使用现有工作区，不重复读取或重建。
- 待连接标签显示“连接／启动”。用户触发后调用同一 reconnect／Host 链路，原 SSH 指纹与凭据校验、本地进程及管理员 UAC 流程保持；重复请求去重，非当前标签或弹窗期间的迟到启动回调被拒绝；启动成功请求后焦点交给终端，不留在随后隐藏的按钮上。迟到旧句柄无法输入，关闭待连接标签不等待不存在的连接。已保存本地会话使用本次启动读到的当前名称／Shell／起始目录，本地管理员权限沿用创建时快照；不恢复旧命令或自动 cd。
- 左侧栏支持收起／展开、拖动调整及获得焦点后左右方向键调整，Home／End 到达上下限。宽度范围 220～420 逻辑像素，默认 260；与终端保留至少 440 像素的规则衔接。收起后设置入口仍可达。尺寸变化通过原 TerminalBinding fit／resize 更新，不修改终端、连接、输出及视图代次。文件管理右栏由 M3 接入，本轮没有用占位栏代替文件业务。
- 保存由 FsTTY 应用运行时持有，变化停止 300ms 后合并、串行写入；旧请求失败后保留最新请求，窗口分离与退出前刷新，轻量准备等待保存。旧失败响应不覆盖当前操作。窗口、收藏和布局各使用独立原子文件，不把过期快照写回其他设置。
- 文件有版本、64 KiB、100 标签、ID 唯一性、会话引用和尺寸校验；缺失使用默认值，损坏／新版本主文件拒绝覆盖，不从旧缓存恢复授权或标签。原子替换失败清理临时文件，保留最后成功的主文件，保留未知根字段。上限外的状态保存失败并报告，不以截断列表掩盖失败。
- slint_term 不承担偏好、会话解析或自动启动，本轮 SDK 不修改。输入编码、终端绘制与屏幕状态仍由 SDK 持有。

### 验证与限制

- 核心回归覆盖旧文件默认值、标签／引用校验、活动项裁剪、未知字段保留、原子替换失败及损坏主文件拒绝覆盖。
- 原生单元覆盖恢复零 Host 启动、无 SDK／屏幕／代次、旧输入拒绝、待连接关闭、手动启动后同 ID 新实例及重复启动去重；保存回归检查旧失败不丢最新快照。会话解析检查当前资料、本地权限快照、删除和快速入口区别。
- 所有 smoke 入口使用夹具会话列表，不调用 host.sessions() 同步真实 Broker 会话；正常启动仍使用真实资料。截图复核曾发现夹具混入 Broker 会话，已收紧测试入口并用新目录重跑；该轮材料不作为最终验收包。
- 新增 --smoke-workspace-save／load（及 -en）在两个独立进程间共用隔离数据。四个标签包含真实 CMD、未启动 PowerShell／Git Bash 和管理员 CMD 引用；重启四项均待连接，显式操作只启动普通 CMD，管理员项保持未启动。通过真实 Slint 消息循环、生产回调、实际几何和截图检查侧栏与活动项；显式让启动按钮持有焦点，再确认交还终端；运行中改变侧栏宽度，检查屏幕列数减少及还原，终端实例保持。不使用源码字符串断言或 OS 键鼠注入。
- 此机 CMD 的 Clink AutoRun 输出注入失败，测试仅用实际 echo 往返验证启动／输入／fit，不把 Clink 历史集成记作通过。物理拖动／键盘、真实 SSH／Broker、UAC、输入法及混合 DPI 仍待原生验收；无就绪标记 Shell 的安全集成、目录偏好及其余核心拆分仍未完成。M2 不宣告整体完成，M3／M4 与产品入口不切换。

### 新增文件

src-tauri/core/src/workspace_state.rs、native/src/workspace_state.rs、native/src/workspace_probe.rs。其余为现有宿主、运行时、侧栏 UI、轻量生命周期及验收适配；版本保持 2.1.0，不升级依赖、不打包安装器、不替换宿主、不提交、推送、创建标签或发布。

### 本轮实测结果

- npm run verify:all 完整运行退出 0：前端 110 文件／900 项，Rust 563 项通过、10 项既有忽略，core 124 项；格式、类型、Lint、构建及工作区严格 Clippy 通过。独立 native 工作区另列，不把它包含在原入口中。
- 配套 SDK 原生单元 34 项、旧锁定 SDK 30 项全部通过；两路径严格 Clippy 与最终配套 Debug 构建通过。SDK 17 个配套源码与上一轮 SHA-256 一致，本轮未修改或重跑 SDK 全工作区。
- 收紧 smoke 隔离后的同一最终二进制，30 组窗口场景全部退出 0：新增中英文跨启动 4 组、既有 26 组；保存 42 份 BMP 和 42 张 PNG。最终工作区夹具数据中没有 sessions 主文件，截图仅有快速入口，没有 Broker 会话列表。
- 新场景确认标签顺序／活动项、宽度 320 及折叠跨进程保留，启动按钮至终端的 Slint 焦点交接，非当前标签回调被拒绝，显式启动仅一个普通 CMD、管理员仍待连接；运行中侧栏变为 360 时列数减少，回到 320 时列数还原，终端实例保持。键鼠通过编译回调，不等同于物理输入验收。
- 独立 Windows x64 Debug 目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-workspace-reviewed-db2ad4962afd4647b5fe07c94f15856e；程序 69,178,880 字节，SHA-256：0607052dc064dfdecca6f96c61d16509621a4082772458c0efc234c5cfef7861。附隔离数据启动入口、许可、42 张截图、日志、场景结果、源码来源及 SHA256SUMS。不是安装包或 Windows Sandbox，不替换宿主；正常手动启动仍按产品逻辑读取已安装 Broker，自动 smoke 才使用夹具资料。
- 本轮新增 3 个 FsTTY 文件；来源清单涵盖 114 个当前 FsTTY 源文件／文档和 17 个 SDK 配套文件。版本保持 2.1.0，无依赖更新、提交、标签、推送或发布；M2 剩余范围及原生待验收项保留。

首轮跨进程回归暴露一次标签视图 RefCell 借用冲突，已在调用应用回调前释放视图可变借用。随后焦点复核补齐启动按钮至终端的交接。先前构建与失败场景不计入最终通过数，最终结果以同一最终程序重新运行记录为准。


## 2026-11-22 M2：共享业务后端与 GUI 适配边界

### 结构与职责

- 公共 RuntimeServices 独立在 services/runtime_state.rs，持有会话、凭据、SSH／本地 Host、任务、设置、历史、策略和 MCP 服务。NativeHost 使用该状态，不再构造 GUI AppState；from_services 可注入现有图，避免重复服务或日志初始化。
- 旧 GUI AppState 移至 services/gui_state.rs，只包装同一 RuntimeServices 并持有 GUI 更新器；通过原字段访问兼容层保持旧命令及测试注入。默认 tauri-ui 功能仍启用，原安装入口、IPC 名称、参数、事件字段和更新链路不变。
- 共享服务使用纯 Rust EventSink 回调端口；Tauri Channel 的序列化与关闭错误只在 gui_events.rs 转换。终端原始字节通道继续使用原有有界 Sender，旧编码事件保持原格式，不增加新的输出重放或 SDK 解析链。
- 上传／下载、任务接回、轻量快照的服务不再导入 Tauri Channel。进度转发及 worker 使用 Tokio 当前运行时，取消令牌、完成信号、冲突等待和 3 秒总清理期限保持。事件端口自身不引入额外队列，交付与限流仍由原服务持有。
- lib.rs 的共享进程入口独立到 entry.rs；旧 GUI 启动代码在 tauri_app.rs，按功能条件包含在原根作用域，以保持 Tauri 生成命令宏兼容，没有全局放宽编译器检查。该文件格式另由 rustfmt 检查。
- 后端包支持 --no-default-features --lib。Tauri、插件和 tauri-build 为可选 GUI 依赖；原生入口显式关闭后端默认功能。底层 Windows 服务实现仍在共享后端包中，不宣称所有平台代码已移进 fstty-core，也没有删除旧 GUI。
- STDIO 的只读初始化、JSON／SQLite 格式、身份校验、MCP 权限和主机指纹流程保留。分组事务直接接受共享业务状态，GUI 与原生继续使用同一事务逻辑。

### 依赖和防回退

- 日志从已锁定的 fern 0.7.1 直接使用，替代 GUI 日志插件的重导出；Windows Shell 显式声明既有调用需要的 FileSystem 功能。没有新增包版本或升级依赖。
- 原生锁文件从 985 个包记录变为 768 个：新增包标识 0、移除 217；原有包版本保持。原生锁原本使用 russh 0.65.2，仍为该版本；根工作区原锁另行保留，不将原有差异记成本轮升级。
- scripts/check-backend-boundary.mjs 检查实际 Cargo normal/build 图：无 GUI 后端禁止 Tauri／Slint／WebView，原生入口禁止 Tauri／WebView。默认检查不要求原生 SDK 缓存，--native 才检查原生入口；--offline 可选。后端依赖边界、无 GUI 库严格编译及 GUI include 文件格式已加入 verify:rust，不只检查依赖树。
- 图检查排除测试专用依赖；根工作区保留原 GUI 测试用的 Tauri dev-dependency。原生消费者没有这些开发依赖，其共享图行为测试直接验证设置和历史保存，不能把根测试开发依赖描述成产品运行依赖。

### 验证与交付边界

- 默认 GUI 与无 GUI 后端分别编译／测试；GUI 专项核对旧事件 JSON 字段及通道断开错误。既有关闭、文件任务、MCP 授权／STDIO 竞争、HTTP 票据及主机指纹回归继续运行。
- 原生消费者注入同一服务图：一侧修改代理，另一侧保存字号，随后核对双方读取及历史统计，避免独立状态或过期结果覆盖。未调用 Broker 会话枚举，也不构造 GUI。
- SDK 配套源码不修改。版本保持 2.1.0，不构建安装包、不替换宿主、不提交、推送、创建标签或发布。无标记 Shell、目录偏好及真实 SSH／UAC／IME／DPI 等既有验收仍待后续；M2 不宣告整体完成。

### 本轮实测结果

- 最终 npm run verify:all 退出 0：前端 110 文件／900 项通过；Rust 工作区 565 项通过、10 项既有忽略；core 124 项。总入口已包含后端依赖边界及无 GUI 库严格编译，原 GUI 全目标严格 Clippy／测试也通过。check:release 退出 0，版本仍为 2.1.0。
- 默认 GUI 库单元 367 项通过、10 项既有忽略；无 GUI 库单元 311 项通过、10 项同类既有忽略；后者全目标严格 Clippy 通过。两个计数分别报告，不相加充当不同测试总数。
- 原生配套 SDK 单元 35 项、旧锁定 SDK 31 项全部通过，两路径严格 Clippy 及最终配套构建通过。新增消费者共享设置／历史测试在无 Tauri 的原生依赖图中运行。
- 实际 normal/build 图：无 GUI 后端 281 个包名，Tauri／Slint／WebView 命中 0；原生 461 个包名，Tauri／WebView 命中 0。原生锁包标识新增 0、移除 217；SDK 17 份配套源码哈希与前轮一致，不重记旧 SDK 全工作区测试为新结果。
- 对照基线核对旧 GUI 95 个命令注册，缺失 0、新增 0。GUI 专项事件 JSON 字段与断开错误通过；两种配置既有 STDIO 实时授权、启动竞争、HTTP、SFTP 和任务收尾测试通过；真实外部服务器及物理输入仍待原生验收。
- 同一最终原生二进制 30 组隔离窗口场景全部退出 0，保存 42 份 BMP 和 42 张 PNG。仍由编译回调驱动真实 Slint／SQLite／CMD，JSON 文件选择是替身；没有导入真实 Broker 会话或 OS 键鼠注入。
- 独立 Windows x64 Debug 目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-backend-reviewed-f3479ca695b4464089f056b3442100c0；程序 68,725,248 字节，SHA-256：eb9d9576637d15d0979b10e237b2e9daa2a12af4624ae2076e4807976f513550。附入口、许可、截图、验证日志、依赖图证明、场景结果、源码来源及 SHA256SUMS。不是安装包或 Windows Sandbox，手动启动依然按产品逻辑读取已安装 Broker。
- 新增 7 个文件：event_sink.rs、gui_events.rs、entry.rs、tauri_app.rs、services/runtime_state.rs、services/gui_state.rs 及 scripts/check-backend-boundary.mjs。来源清单包含 132 个 FsTTY 当前源文件／文档与 17 个 SDK 文件；保留全部旧改动、旧验收目录和当前版本，不提交或发布。


## 2026-11-22 M2：目录参考与连接状态隔离

### 实现与边界

- 对照旧版 sessionRemoteFiles 与 useSessionConnections：旧界面在当前连接／轻量恢复中跟随 Shell 目录，没有跨启动自动执行 cd 的行为。本轮不增加自动执行、目录探测命令或文件访问。
- 在独立 native-layout.v1.json 的标签引用上增加可缺省的 lastDirectory，仅作显示参考；旧文件缺失字段仍兼容。不写应用设置、会话配置、凭据、公共 IPC 或数据库。沿用 64 KiB、100 标签、原子保存、未知根字段保留与损坏主文件拒绝覆盖。
- SDK Directory 事件仍只走既有输出解析链，FsTTY 在接收及保存边界检查绝对路径、控制字符和 4096 字节上限。远端使用 POSIX 路径，本地兼容盘符、UNC 与 Git Bash 路径；此检查仅为词法与容量校验，不证明目录存在、权限有效或 OSC 来源可信，不赋予文件操作或 Shell 执行权限。非法或超长事件保留原有效状态，不使布局保存失效。
- 待连接标签的 previous_directory 与本次连接的 directory 分离。恢复仅显示“上次目录（仅供参考，不会自动切换）”；用户显式启动后创建新代次，清空旧参考，随后使用本次连接报告的目录。启动仍使用当前会话原有起始目录规则，不恢复旧命令，不将上次目录传给 Host、Shell 或文件任务。
- 当前连接的目录在页脚显示；关闭最后一个标签时清空显示，切换标签及轻量恢复继续绑定原状态。只更新 Slint 文本，不重建终端、视图、连接或进程。上次目录可包含历史目标上的路径，故不能被后续文件面板当作已核实的导航／上传目标。
- 保存复用已有布局运行时的 300ms 合并与串行队列，关闭／轻量分离前刷新。旧请求失败时继续提交最新布局和目录，旧失败响应不覆盖当前状态。未报告目录的终端不推测当前路径。
- SDK 无源码修改；通用 OSC 解析、解码和代次依旧属于 slint_term。本轮 FsTTY 修改 9 个现有实现／测试文件及本记录，无新增文件。

### 验证范围

- 核心测试覆盖旧标签缺省值、POSIX／盘符／UNC／Git Bash、中文与空格、相对路径／控制字符／超限拒绝、序列化、原子替换失败、未知根字段及损坏主文件保护。
- 原生运行时使用真实 SDK 解析器和替身 Host，验证非法恢复不创建标签或启动 Host、历史参考不冒充当前目录、显式重连不发送自动 cd、旧句柄不污染新代次，以及超长 OSC 目录不覆盖有效目录。保存控制器检查旧写入失败后的最新目录仍落盘。
- 跨进程 Slint 夹具经真实 CMD／ConPTY 发送合成目录报告（不声称该报告对应实际 cwd），验证页脚与保存后的字段，以及中文／英文上次目录提示、待连接无 SDK／PTY／UAC、活动项切换、显式启动后旧提示清空。真实 Git Bash／ConPTY 的受控远端替身验证带中文和空格的 Shell 目录经 SDK 事件后保存到独立布局；这不是外部 SSH／Broker 验收。
- 文件管理导航、面板路径和上传选择器浏览位置由 M3 接入，不把参考目录当作已完成的文件管理恢复。M2 仍有无就绪标记 Shell 的安全接入及真实 SSH／Zsh／Broker、物理键鼠、UAC、IME／DPI 待验收；M3／M4 与主入口不切换。
- 版本保持 2.1.0，不升级依赖、不构建安装包、不替换宿主、不提交、创建标签、推送或发布。所有临时数据和截图位于项目外。

### 本轮实测结果

- npm run verify:all 退出 0：前端 110 文件／900 项，Rust 工作区 566 项通过、10 项既有忽略，core 125 项。格式、类型、Lint、前端构建、后端依赖边界和 GUI／无 GUI 严格编译均通过。check:release 退出 0，版本仍为 2.1.0。
- 原生配套 SDK 单元 36 项、旧锁定 SDK 32 项分别通过；两路径严格 Clippy 与最终配套 Debug 构建通过。目录核心专项 3 项包含在 core 125 项中，不重复计入新增总数。
- 截图复核后为页脚目录文字增加右侧留白；最终同一程序重新运行 30 组场景，全部退出 0，保存 44 份 BMP／44 张 PNG。此前预检场景不累加为本轮最终通过数。实际 Slint 消息循环及编译回调、CMD／ConPTY 合成目录报告、Git Bash／ConPTY 受控替身与真实 SQLite 已验证；物理输入及外部 SSH 仍未验收。
- 独立 Windows x64 Debug 目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-directory-reviewed-b71b852540ac44328c50aa5f6a6920d9；二进制 68,789,760 字节，SHA-256：72f9f479b8399c3b2f5422087bdf2327c0168744ceee0cf65cd43e73e85ee350。附隔离启动入口、许可、截图、场景结果、日志、来源与 SHA256SUMS。不是安装包或 Windows Sandbox；自动 smoke 使用夹具会话，正常手动启动仍按现有逻辑读取已安装 Broker。
- 本轮修改 9 个既有实现／测试文件和本记录，无新增文件。来源清单包含 132 个 FsTTY 文件和 17 个 SDK 配套文件；SDK 17 个哈希与前轮一致，没有修改 SDK 或把旧 SDK 全工作区测试记成新结果。保留旧验收目录、所有已有改动和 2.1.0；M2 未宣告整体完成，不提交或发布。


## 2026-11-22 M2：无就绪标记 Shell 的显式确认接入

### 原因与接入方式

- SSH 的 PTY／Shell 请求成功不等于已到空闲提示符。登录脚本、密码提示或同屏前台程序均可能继续读输入，不能靠延时或屏幕上的美元符号／井号判断。本轮保留原请求 Shell、登录配置、认证、主机指纹和 Broker 路径，不用 exec 替换登录 Shell，不写远端 rc 文件。
- 明确 OSC 就绪标记仍走既有自动流程。对于已探测为 Bash／Zsh、尚未启用集成的远端连接，新增“启用 Shell 集成”入口。用户须确认当前也是所显示的 Shell，并已回到空闲提示符、没有未提交输入或前台程序；确认后才发送一次脚本。未知 Shell、本地终端、已具有原生集成、已发送／失败／回执超时的连接不开放重复执行。
- 这是一条用户确认的手动接入路径，不是新的自动就绪探测。用户仍需判断同屏程序是否结束；应用不能从普通输出证明这一点。取消不发送数据；默认焦点为取消，Esc 取消，Tab 切换，Enter／Space 长按去重，组合输入及 Ctrl／Alt／Meta 等修饰组合不确认，避免输入法或系统快捷键误触。该额外确认步骤是相对旧版自动注入的交互差异，尚需真实远端使用验收。

### 职责与生命周期

- FsTTY 持有确认目标、30 秒有效确认票据、连接代次、视图代次和输入／输出活动序号。确认和真正消费输入队列前各校验一次；窗口失焦、切换标签、输入／输出、视图重绑、超时、断开与重连使未提交确认失效，不转发到其他标签。已确认操作绑定原连接，仍遵守同一关闭收尾。
- 输入与输出活动只用于确认失效，不解析提示符或复制终端协议。SDK 继续生成 Bash／Zsh 模板，持有随机令牌校验、OSC 解码、目录和历史事件；FsTTY 使用已有 activate 接口，不修改 SDK 源码、版本或锁文件。
- 区分等待提示符超时与脚本回执超时：前者可以在用户确认后接入；后者保持不可重试，防止脚本实际已经执行而客户端再次发送。确认过程不会改变字号、主题、连接、屏幕、输出或视口。
- 新弹窗沿用现有确认组件的表面和焦点模式；历史确认标题保留默认值。弹窗期间阻断终端键鼠／滚轮／IME 目标及应用快捷键；取消或失效后恢复可用入口或当前标签焦点。窄窗口为新增入口预留空间，目录文本继续省略显示。
- SDK write 的返回可以表示输入已入队，不代表 Host I/O 已完成；测试和文案不将它当作脚本执行成功。完成仍以认证回执和任务／会话完成信号为准。

### 验证与边界

- 核心测试检查手动状态转换只能执行一次、原生／未知／失败／回执超时均不能复活。原生测试通过真实 SDK 和替身 Host 覆盖 Bash／Zsh 模板、无标记无自动写入、重复确认、认证回执、输入／输出／视图／30 秒超时／副屏／原生标记／关闭／重连使旧确认失效，以及阻塞 Host 写入时关闭等待实际 I/O 结束且没有迟到写入。
- 新增中英文 --smoke-shell-manual／--smoke-shell-manual-en：实际 Git Bash／ConPTY，无人工插入就绪标记；等待自动流程超时后通过真实 Slint 回调确认，检查默认取消、组合输入、长按、切换标签及确认期间新输入的失效。随后执行带中文／空格目录的命令，核对目录事件及真实 SQLite 历史恰好一条，终端实例／屏幕／代次保持。
- 上述 Git Bash 是本地传输替身，不是外部 SSH／Zsh／Broker、物理键鼠、微软拼音、UAC 或混合 DPI 验收。实际窗口覆盖最小宽度、宽侧栏、中英文及确认遮挡／焦点；不使用 CSS 源码字符串断言或 OS 键鼠注入。M2 不宣告整体完成，M3／M4 和产品入口不切换。
- 新增 native/src/shell_integration.rs 和 native/src/manual_shell_probe.rs；其他为既有状态机、运行时、确认组件和验收适配。版本保持 2.1.0，不修改公共 IPC、配置、数据库或依赖，不构建安装包、不替换宿主、不提交、创建标签、推送或发布。测试材料与截图继续放在项目外。


### 间歇异常与失败材料

一次加入修饰键保护后的窗口重跑，在确认前的前置 echo 命令等待阶段失败。隔离的本地命令历史记录为 cho FSTTY_MANUAL_BEFORE_CONFIRM，缺少 echo 的首字符；此时未发送远端集成脚本。失败二进制及日志保留在 C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-manual-shell-reviewed-5a735818b3bd46ddb59e48f25734e095。该早期构建没有原始输入追踪，尚不能判断字节、Shell 状态或其他原生因素的归属，不将其描述为已修复。

已为受控 Shell Host 增加有界原始输入追踪，失败时记录屏幕及阶段；夹具从失败断言改为先退出窗口、清理后台任务，再返回错误，避免 panic 跳过关闭导致外部超时。带诊断的中英文隔离重复场景通过，但未复现不等于根因已消除。最终单次窗口矩阵的通过数与这一待查异常分别记录，不承诺 Windows 原生输入已经稳定验收。

### 本轮实测结果

- npm run verify:all 退出 0：前端 110 文件／900 项，Rust 工作区 567 项通过、10 项既有忽略，core 126 项包含其中；格式、类型、Lint、构建、后端依赖边界及 GUI／无 GUI 严格编译通过。check:release 退出 0，版本保持 2.1.0。
- 原生配套 SDK 单元 39 项、旧锁定 SDK 32 项分别通过，两路径严格 Clippy 与最终 Debug 构建通过。新增手动接入测试没有替代既有自动标记、指纹、实时授权、传输清理及历史保存回归。
- 最终同一程序 32 组窗口场景全部退出 0，50 份 BMP／50 张 PNG。新增中英文无标记 Shell 场景使用实际 Git Bash／ConPTY 和 SQLite，通过编译 Slint 回调验证最小窗口、默认取消、组合输入、Ctrl+Space／Alt+Enter 不确认、长按去重、标签／新输入失效、一次脚本、实际目录及单条历史记录。原窗口、终端屏幕及代次保持；此前预检不累加为最终数量。
- 独立 Windows x64 Debug 目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-manual-shell-reviewed-2db6560a8a3243eab9972f34f6a6299a；二进制 68,994,048 字节，SHA-256：14be9dd83f4deb9eb28f13207fb11b3b8ac2efc164420f87a241dda03a9ce61e。附隔离入口、许可、截图、完整日志、场景结果、来源及 SHA256SUMS；不是安装包或 Windows Sandbox，不替换宿主。自动 smoke 不枚举真实 Broker 会话；正常手动入口仍按现有逻辑读取已安装 Broker。
- 新增 2 个文件，修改 10 个既有文件（含本记录）；来源清单涵盖 134 个 FsTTY 文件与 17 个 SDK 配套文件，SDK 17 个哈希与前轮一致。前置 echo 首字符异常仍未定位，另附失败二进制校验值、日志和诊断重复材料，不将重跑通过描述为异常已修复。未修改 SDK、依赖、公共 IPC、配置／数据库或版本，不构建安装器、不提交、创建标签、推送或发布。无标记场景依赖用户确认；真实 SSH／Zsh／Broker、物理键鼠、微软拼音、UAC／DPI 及最终视觉拟合仍待验收，M2 不宣告整体完成。


## 2026-11-22 M2：首字符异常的双向诊断与输入边界回归

### 实现与职责

- 本轮针对上一节未定位的确认前 echo 首字符缺失，增加受控夹具诊断，不修改生产输入、Host、Shell 钩子或 SDK 的行为，也不以延时、补字符或重发命令掩盖异常。
- 受控 ShellHost 记录双向原始字节及 resize 的单调时间线。最多保留 512 个事件、每个事件前 4096 字节，并保留原始长度和总事件序号；满容量淘汰最早事件。追踪只在显式 smoke 夹具中启用，结果写入项目外 fixture-shell-io.tsv，测试覆盖容量、截断、二进制字节、事件顺序和长度。
- 输出追踪通过一个额外有界通道转发到现有 SDK 解析链，不增加旁路屏幕或 OSC 解析。它会改变调度时序，故通过结果不能排除原故障，也不能把这条夹具通道推广成产品修复。原手动窗口场景在退出及关闭后台服务后保存追踪，成功和失败均保留材料。
- 新增 --smoke-input 受控入口（仅 sdk-next，必须显式隔离 data-dir）。分别通过 FsTTY／SDK 输入队列和直接 Host 写入生成的 echo 命令；两路都使用原 SDK 解析输出，直接路径只同步其屏幕尺寸。检查独立完整输出行，并在关闭后从实际受控 Host 的 SQLite 读取接受的命令，逐条恰好一次、无额外记录。
- 固定尺寸、尺寸增减、先 resize 后输入、先输入后 resize，以及首字节和余下字节之间 resize 分别测试。最多每进程 256 条，夹具不会执行用户命令、使用真实 Broker 会话或向远端注入探测命令；分页读取只查询自身隔离记录。
- 新增 native/src/input_probe.rs，修改既有 main.rs、shell_probe.rs、manual_shell_probe.rs 和本记录。FsTTY 继续持有 Host／应用编排，SDK 继续持有解析器、输入编码与屏幕；17 个 SDK 配套文件哈希未变化，不修改依赖、公共 IPC、配置、数据库或版本。

### 结论与验收边界

- 历史失败材料继续保留，根因未建立，不标记为已修复。正常时间线中的输入包含完整 echo，不能据此反推历史失败当时也相同。直接与 SDK 两路的成功结果仅证明本次负载未复现，不证明物理键盘、原生 IME 或所有 ConPTY 时序稳定。
- 有界追踪可能只保留最后 512 个事件，完整成功命令数以隔离 SQLite 和期望／接受清单为准；不同阶段使用过不同二进制，来源及哈希分别记录，不混作同一最终程序的验证结果。
- M2 仍保留此间歇异常、真实 SSH／Zsh／Broker、物理键鼠、微软拼音、UAC／DPI、长期输出及活动历史内存预算／视觉性能验收。M3 文件管理及其余页面、M4 升级与主入口切换没有完成。
- 当前版本保持 2.1.0，保留既有改动和旧验收目录。本轮仅交付源码诊断、回归及独立 Debug 验收材料，不构建安装器、不替换宿主、不提交、推送、创建标签或发布。

### 本轮实测结果

- npm run verify:all 退出 0：前端 110 文件／900 项，Rust 567 项通过、10 项既有忽略，core 126 项包含其中；check:release 退出 0，版本保持 2.1.0。原生配套 SDK 41 项、旧锁定 SDK 32 项通过，两路径严格 Clippy 和最终 Debug 构建通过。
- 诊断基线四路径共 384 条、完整命令与 resize 交错两路径共 512 条、初次首字节拆包两路径共 256 条分别通过，各组使用的程序及结果单独记录。最终程序再次执行首字节拆包两路径共 256 条，完整输出、接受总数及每条恰好一次均通过；不将前期结果混记为同一最终程序。
- 最终同一程序完成 8 次独立 Slint 窗口启动（中英文各 4 次），全部退出 0，保存 24 份 BMP／24 张 PNG；每次默认取消、组合／修饰键、长按及标签／新输入失效、单次脚本、中文空格目录、SQLite 历史和终端实例保留均通过。由编译 Slint 回调驱动，不是物理键鼠、真实外部 SSH 或微软拼音验收。
- 独立 Windows x64 Debug 目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-input-reviewed-b82e7aa7cbbd4b25bbbf556be6368ec2；程序 69,123,072 字节，SHA-256：411ab6cd2f12d692f9b4c0beff8fdf8571239eb2c203a801ef0704bb5654d50d。附入口、许可、截图、输入与接受清单、双向追踪、验证日志、来源及 SHA256SUMS。不是安装器或 Windows Sandbox，手动入口仍按现有逻辑读取已安装 Broker。
- 本轮新增 1 个源文件，修改 3 个既有实现文件和本记录；来源涵盖 135 个 FsTTY 文件和 17 个 SDK 配套文件。SDK 源码哈希未变化；原首字符异常未复现、未定位，不将本轮通过描述成修复完成，M2 尚未整体验收。


## 2026-11-22 M2：活动终端与后台标签的持续历史预算

### 缺口与两库职责

- 源码确认原 SDK 只在 detach 时建立历史租约、attach 时释放；FsTTY 虽在打开连接时设置分离预算，但首次挂载后失效。活动终端仍有 10,000 行限制，却未参与 32 MiB／共享 128 MiB 的字节预算。这是设计缺口，与此前未定位的首字符异常分开处理。
- slint_term 增加可选 Terminal::set_history_pool：历史租约跟随 Terminal 而非视图，活动、后台、重绑及轻量模式继续使用宿主选择的池。detach 的缺省池参数不覆盖已选择的持续策略。再次设置时归还原池额度、立即应用新预算；最终 Terminal 观察者释放时归还额度。
- SDK 保留原最旧历史裁剪、主副屏、重排和协议事件链。活动视图现在也受限；视图重绑不重置一次性 HistoryTruncated 提示。共享池不主动淘汰其他终端，也不承诺公平分配，其他会话释放后后续输出可使用空余容量。
- SDK 新增 history_bytes 只读计量，继续使用既有 reserved_bytes。仅计保守历史单元和附加元数据负载，不包括可见主副屏、容器预留容量、字形缓存、输出队列、行图像、GPU 或进程工作集，不能把 128 MiB 描述为进程内存上限。
- FsTTY 在配套 sdk-next 会话首次挂载前选择既有共享池（单会话 32 MiB、共享 128 MiB），继续消费裁剪提示。没有复制屏幕、协议或裁剪逻辑；终端、连接、Host、输出及命令历史持有关系不变。旧锁定 SDK 路径保持原行为，尚须配套 SDK 正式 revision 后再更新产品锁定依赖；本轮只使用既有本地覆盖联调。
- 未调用新增 API 的其他 SDK 使用方仍保留 detach 计量、attach 释放的行为。版本、公共 IPC、配置及数据库格式不变；SDK API 文档说明 opt-in、计量范围和兼容行为。

### 验证设计与边界

- SDK 检查活动历史上限、共享池合计、会话释放和换池、重绑不漏计、旧接口行为、主副屏 resize、协议继续响应、选区和滚动锚点裁剪安全、原 10,000 行上限；绑定层检查挂载／分离／旧视图析构不会替换宿主池。
- FsTTY 运行时检查默认活动租约确实保留，预算裁剪反馈可见，查询应答及后续输入仍可使用，同一屏幕／代次／连接保持，最后观察者释放后预算归零。
- 新增 --smoke-budget／--smoke-budget-en：真实 CMD／ConPTY、编译 Slint 回调，夹具以独立 512 KiB／1 MiB 池快速触发裁剪，分别产生 2,500 行活动输出和 2,500 行后台输出。记录历史行数／负载、池额度、视口及行图像 RGBA 负载，检查空闲重绑的滚动和选区保留、后台行图像释放及同一会话接回。夹具阈值不修改生产配置或公共设置。
- 进程工作集由外部运行器按自身 PID 抽样，与历史／行图像指标分别记录；不包含本地 Host／ConPTY 子进程，不是峰值全量内存或与旧 xterm 的性能对照。字形缓存、队列计量、长时间压力和完整性能基线仍需后续验收。
- FsTTY 新增 native/src/budget_probe.rs，修改 main.rs、runtime.rs、runtime/tests.rs 及本记录；SDK 修改 core/src/lib.rs、history.rs、core/tests/terminal.rs、view/src/lib.rs 和 docs/api.md。不升级依赖，不修改生产输入、Shell 集成、凭据、安全授权或连接关闭次序。
- 历史首字符偶发异常仍未定位，不由本次预算修复覆盖。真实 SSH／Zsh／Broker、物理键鼠、微软拼音、UAC／DPI、视觉性能仍待验收，M2 不宣告全部完成，M3／M4 和主入口不切换。

### 验收过程中发现的缺口

- 预算预检及第一次矩阵的 -en 场景漏入语言初始化列表，截图实际仍为中文；不能计作英文验收。已补上初始化并让窗口夹具明确核对目标语言，最终结果重新记录，旧目录保留。
- 第二次矩阵中英文 Shell 在确认前再次出现 cho；本次已有完整双向追踪：Host API 只收到一次完整 33 字节 echo，后续原始回显和认证 Shell 命令均为 cho。其间有延迟重绘，但这不足以确认因果；本次排除了单纯显示问题，Host 入口之后至 Shell 执行之前仍需定位。失败目录 C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-history-budget-reviewed-bf5d704862004c6d83772bb3fe5a7f47 独立保留，不以重跑通过标记修复。


### 本轮实测结果

- npm run verify:all 退出 0：前端 110 文件／900 项、Rust 567 项通过、10 项既有忽略（core 126 项包含其中）；check:release 退出 0，版本 2.1.0。配套 SDK 原生单元 43 项、旧锁定 SDK 32 项分别通过，两路径严格 Clippy、格式及最终 Debug 构建通过。
- SDK 本轮全工作区 53 项通过、1 项既有忽略，全目标严格 Clippy 通过。忽略项依赖隔离 OpenSSH／Bash／Zsh／tmux／Vim，不将其描述为外部服务器验收。新增核心 6 项、绑定 1 项以及 FsTTY 运行时 2 项包含在对应计数中。
- 最终同一程序 9 组真实窗口场景：9 项通过、0 项失败，覆盖中英文预算、轻量模式、重绑、外观、本地终端及中英文无标记 Shell。英文预算场景已核对实际语言与英文裁剪提示；预算场景各产生 2,500 行活动和 2,500 行后台 CMD 输出；核对中英文裁剪提示、视口／选区保持、无重建和退出回收。此前英文 Shell 首字符失败继续单独保留，后续通过不代表已修复。保存 20 份 BMP／20 张 PNG；使用编译 Slint 回调，不替代物理键鼠／IME／DPI。
- 中文预算场景活动历史 521856 字节、151 行，活动行图像 RGBA 负载 8584704 字节；分离后行图像为 0，历史预算仍保留。512 KiB 为隔离夹具阈值，生产保持单会话 32 MiB／共享 128 MiB；不同指标不相加充当进程内存。
- 独立 Windows x64 Debug 目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-history-budget-reviewed-33a7ec9eaefa450bb4b71935f509471f；程序 69,220,352 字节，SHA-256：38993a8d958c2b1f6ae0e284aafe7f04388516c2d1e2dfc1b707533524b81cc2。附入口、许可、截图、预算 TSV、PID 工作集抽样、验证日志、来源和 SHA256SUMS；不是安装器或 Windows Sandbox，正常手动入口仍按现有逻辑读取已安装 Broker。
- 本轮 FsTTY 新增 1 个源文件，修改 3 个既有实现文件及本记录；SDK 修改 5 个既有文件。来源清单为 FsTTY 136 个文件和 SDK 18 个配套文件，含本轮新纳入清单的 history.rs。两库 HEAD 不变，本地覆盖配套哈希明确记录；未提交配套代码不充当已发布 revision。此前英文 Shell 再次复现首字符缺失：Host API 只收到一次完整 33 字节 echo，原始回显和认证命令记录却为 cho，排除本次单纯绘制错误，根因仍待定位。失败二进制、截图及双向追踪单独保留，不以此前通过覆盖本次失败。保留旧包和全部旧改动；版本、IPC／配置／数据库、依赖均未改变，不构建安装器、不替换宿主、不提交、创建标签、推送或发布。


## 2026-11-22 M2：首字符异常的 Host 与独立 PTY 对照

### 诊断实现与边界

- 新增 src-tauri/src/services/local_terminal_service/host_input_fixture.rs，仅在 cfg(test) 中编译。直接通过现有认证管道启动受控 Host，保留安全标签、父子 PID、映像及实际权限校验；生成的 echo 输入和输出写入显式指定的项目外隔离目录。追踪包括输入写入前、write_all 返回成功后、尺寸调用前后及原始输出，使用单调时间和十六进制，最多每进程 8 MiB／每事件 16 KiB。产品没有此原始输入日志或诊断环境开关。
- 夹具分别比较正常命令钩子、关闭钩子、完全不加载 profile／rc 的裸 Bash、不同 TERM 和 ConPTY 标志。诊断变体只在测试构建生效；产品 ConPTY 标志仍为 0，未更改正常 Shell 参数或 TERM。新增测试默认忽略，必须显式运行；不能把常规测试中的忽略记为实际通过。
- 在 slint_term 的 crates/transport/tests/local.rs 新增独立的显式忽略诊断，直接使用 SDK 自身 portable-pty，不调用 FsTTY。仍通过 SDK 唯一解析链核对完整输出行，关闭后等待 closed 完成。SDK 产品实现、解析器、输入编码与屏幕保持原样，不增加旁路解析。
- 初始原始输出判定曾将 OSC 插在换行和输出之间误判为失败，已改为开启命令钩子时检查接受记录，裸 Bash 检查独立输出并保留原始错误。另一次构建脚本错误后运行了旧程序，未计入 ConPTY 标志矩阵。Cargo 直接执行还遇到目录／命名管道权限错误，没有到达输入阶段；将同一测试程序复制到项目外后正常测试，未弱化安全或申请 UAC。

### 已确认的结果与已撤回的候选

- 直接 Host 的输入前后追踪均包含完整 echo，但 Shell 原始回显和实际错误为 cho；不依赖 Slint、xterm 或 SDK 绘制。这确认了字节在 Host 管道成功写入后至 Bash 接受之间丢失，write_all 成功不证明 Shell 已收到全部字节。
- 最初四组各 24 次：原 capture 1 次缺字，其余 3 组未复现。把提示符 bind 命令替换改为父 Bash 查询的候选在 128 次连续命令及 32 次能力切换中通过，随后真实 Slint 窗口第 12 组再次失败；不能据此认定钩子是根因。后续去掉启动查询也未解决，所有候选脚本和临时文件实现已撤回，highlighting.rs 恢复，bash.sh 与上一轮验收程序内嵌的 7,268 字节完全一致。
- 裸 Bash --noprofile --norc -i、无 FsTTY 钩子：8 个新会话中 2 次明确出现 cho。TERM=xterm-256color、原标志 0 时 8 次中 4 次；继承 TERM=dumb、分别使用标志 0／1／2／4／6／7，各 4 次，共 24 次中 5 次；TERM=xterm-256color 加标志 1／7，各 8 次，共 16 次中 7 次。单改 TERM、创建标志或两者组合均不能作为修复。
- 独立 SDK 的裸 Bash 对照，默认 TERM=xterm-256color 时 8 次未复现；反向设为 TERM=dumb 时 8 次中 3 次出现缺字。两条路径还存在提示符、I/O 调度等差异，不能把不同样本的通过率当作 SDK 优于 Host 的结论；该独立复现排除了“只由 FsTTY 命令钩子造成”的解释。
- 本机 Git 2.53.0.windows.1、Bash 5.2.37(1)-release、MSYS 3.6.6。尚未确认 MSYS、Readline 或系统 ConPTY 内部的具体责任；未新增延时、补字节、命令重发或启动空命令作为产品补丁。

### 验证与后续边界

- 禁用 Readline（--noediting）的裸 Bash 对照：8 个新会话全部通过。正常编辑模式在相同时序存在明确失败，说明交互编辑状态或其调度与现象有关；这仍不能证明 Readline 本身有错，也不能把关闭编辑功能作为产品修复。历史失败、候选成功及候选再失败材料均保留在项目外，不以重跑通过覆盖已知失败。
- FsTTY 负责现有 Host、管道安全和应用编排；SDK 负责通用终端协议与独立传输诊断。当前未有证据支持改动 SDK 编码器，也没有把 FsTTY 业务迁入 SDK。
- 此项尚未修复，M2 不能整体验收。真实 SSH／Zsh／Broker、物理键鼠、微软拼音、UAC／DPI、长期输出和性能／视觉基线仍待验收。M3／M4 及产品入口不切换，版本保持 2.1.0；不更新依赖或公共 IPC、配置、数据库，不打包、不替换宿主、不提交、推送、创建标签或发布。

### 最终回归与证据归档

- 撤回候选后的 npm run verify:all 退出 0：前端 110 文件／900 项，Rust 567 项通过／11 项忽略，core 126 项包含其中。相较上一轮多 1 个必须显式运行的 Host 诊断，不将它列为常规通过。npm run check:release 退出 0，版本保持 2.1.0。
- 原生配套 SDK 43 项、旧锁定 SDK 32 项分别通过，两路径严格 Clippy 通过。SDK 全工作区 53 项通过／2 项忽略，格式及全目标严格 Clippy 通过；多出的忽略项是本轮独立裸 Bash 诊断。显式执行的失败矩阵与常规通过分开列出，不将已知缺字标记为修复。
- 本轮 FsTTY 新增 host_input_fixture.rs、修改 host.rs 的测试插桩和本记录；SDK 仅修改 transport/tests/local.rs。Shell 脚本保留上一轮内容，highlighting.rs 没有本轮改动。产品行为候选已撤回，没有交付未经验证的输入补偿。
- 项目外证据目录：C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-input-diagnostic-e04badaf6cba44f0854b2f9f23dd4b86。包含本轮日志、分组结果、复现步骤、当前两库来源哈希及历史材料引用；旧二进制和截图留在各自原目录。此证据集没有新安装器，未用此前窗口通过覆盖本次失败。


## 2026-11-22 M2：纯 Win32 复现与输出队列计量

### 缺字定位：不把输入补偿当作修复

- 增加保持初始尺寸的裸 Bash 对照，8 个新会话均通过。原拟通过父进程忽略 WINCH 做对照，但交互 Bash 会重新安装处理器，已验证 trap -p WINCH 没有保留忽略状态；该组 3／8 失败不能用于排除信号路径，测试分支已移除。
- 尝试 Git 自带 strace 时，Bash 在初始化阶段以 0xc0000005 退出。脱离 FsTTY、直接跟踪非交互 printf 的最小程序同样崩溃，故视为追踪基础设施失败，不能算输入复现。测试包装已撤回，原失败材料保留。
- 项目外复制相同 Bash 与依赖：Git MSYS 3.6.6 的 16 个新会话中 6 次缺字；只将运行时 DLL 改成官方 MSYS2 3.6.12，16 次中 4 次。新运行时来自 MSYS2 上游，与 Git 分支还存在补丁差异，不能将此比较视为只有版本号不同。仅换用官方 Git 2.56.1 免安装包中的 Readline DLL，保留原 Bash、MSYS 及其余依赖，16 次中 5 次；该副本在 SDK 独立 portable-pty 中 8 次有 3 次失败。没有证据支持单独升级这两个 DLL 能修复问题，未替换本机 Git 或项目依赖。
- 官方运行时包与 Git 免安装包均在执行前核对官方 SHA-256，仅提取到项目外。来源：[MSYS2 包信息](https://packages.msys2.org/packages/msys2-runtime)、[Git 官方发布](https://github.com/git-for-windows/git/releases/tag/v2.56.1.windows.1)。运行时对照路径 C:/Users/fengshi/AppData/Local/Temp/fstty-msys-runtime-control-dd9a57d2af1643c7a573f6e27a55f864；comparison-source.json 和 git-new-source.json 记录来源及哈希。未运行 pacman、安装器或系统更新。
- 最小复现移到纯 Win32 程序：只有标准库和已有 windows-sys 0.61.2，直接创建 ConPTY、启动不加载 profile／rc 的 Bash、持续读取原始输出、调整尺寸并一次写入生成的 echo。没有 FsTTY、Slint、SDK、MCP、认证管道、命令钩子或旁路屏幕解析。8 次中 3 次实际输出 cho: command not found，write_all 均成功；这将该复现的责任边界收缩到系统 ConPTY 与 Bash／MSYS／Readline 组合，尚不能指定具体组件或补丁。源码、输入字节和原始输出保存在 C:/Users/fengshi/AppData/Local/Temp/fstty-win32-input-repro-666fb4e1779d483eab12a4505b7c8abe，该诊断退出 1，与通过的常规测试分列。
- 本机为 Windows 11 Pro 10.0.26300，系统 conhost 文件版本 10.0.26100.9949；Bash 5.2.37、Git 2.53.0.windows.1、MSYS 3.6.6。没有做跨 Windows／ConPTY 版本比较，不将本机结论推广到其他环境，也未加入重复发送、补字节、空命令、禁用编辑或等待时间作为产品修复。

### 输出计量：应用复用 SDK，分开记录内存类别

- FsTTY TerminalHandle 在配套 sdk-next 路径只读转发 SDK 已有 OutputStats；不复制输出，不增加队列，不改变输入、背压、关闭或会话归属。旧锁定 SDK 路径不增加 API 要求。SDK 产品实现不改，只扩展已有显式忽略诊断以接受绝对 Bash 路径，便于版本隔离。
- 预算窗口 TSV 在历史负载、池额度、视口和行图像负载之后新增 output_queued_bytes、output_peak_queued_bytes、output_accepted_bytes。它们分别为本连接 SDK 有界输出队列当前字节、观察峰值及累计接受字节，不包含 OS／SSH 缓冲、历史、字体缓存或进程工作集；累计量不是当前占用，不能与内存类别相加。
- 扩展现有运行时测试：活动视图有输出计数；空闲分离和重绑的累计量保持；完整关闭后队列占用为 0。中英文真实 CMD／ConPTY 窗口各产生 2,500 行活动输出和 2,500 行后台输出，保留同一会话、屏幕、代次、输出、选区及滚动位置；以编译 Slint 回调驱动，不替代物理键鼠、IME 或 DPI 验收。
- 中文样本历史负载 521,856 字节、151 行，活动行图像 RGBA 8,584,704 字节，分离后行图像为 0；输出队列峰值 187,794 字节，后台输出后累计接受 870,779 字节。英文队列峰值 180,372 字节、累计 870,936 字节。5 个阶段采样时队列当前占用均为 0，空闲重绑前后计数一致；512 KiB 为既有隔离历史阈值，生产继续 32／128 MiB。指标不是进程内存上限，也不是完整峰值采样或长期性能基线。

### 本轮回归与交付

- npm run verify:all 退出 0：前端 110 文件／900 项，Rust 567 项通过、11 项忽略；core 126 项包含其中。check:release 通过，版本 2.1.0。原生配套 SDK 43 项、旧锁定 SDK 32 项分别通过，两路径严格 Clippy 通过；配套 SDK 全工作区 53 项通过、2 项忽略，格式和全目标严格 Clippy 通过。诊断中的已知失败不包含在这些常规通过数中。
- 新 Debug 程序两组中英文预算窗口均退出 0，保存 6 份 BMP／6 张 PNG；已检查中英文截图和各阶段 TSV。独立验收目录 C:/Users/fengshi/AppData/Local/Temp/fstty-native-m2-output-metrics-reviewed-e7af50c45f3a4f5b91c53fff96ed9cba，程序 69221376 字节，SHA-256 d92415c59de84930c18a31a007c2872f049465298d326d3b9ac968c32dc8ce56。含独立数据入口、许可、来源、验证日志、截图、指标及诊断引用；不覆盖旧包，不是安装器或 Windows Sandbox。
- 本轮仓库内没有新增源文件：FsTTY 修改 runtime.rs、runtime/tests.rs、budget_probe.rs、Host 测试插桩／夹具和本记录；SDK 仅修改 transport/tests/local.rs。另在项目外建立最小复现源码和临时运行时副本。两库 HEAD、版本、产品依赖、公共 IPC、配置和数据库格式不变；本地覆盖配套哈希随来源清单记录。
- 首字符异常仍未修复，M2 不能整体验收；后续需系统 ConPTY 版本对照，以及真实 SSH／Zsh／Broker、物理键鼠、微软拼音、UAC／DPI 和长期渲染性能验收。字形缓存及完整进程内存基线尚未完成。M3／M4、产品主入口和旧 WebView 移除不在本轮切换，不构建安装器、不替换宿主、不提交、推送、创建标签或发布。
