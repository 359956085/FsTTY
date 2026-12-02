# 终端字节对照

此工具补充 M2 的输出协议与缓冲回归。它让 FsTTY 现有的 xterm 初始化函数和注册表 SDK 参考程序读取同一份 JSON 轨迹。八组是**顺序回放**，不是八个同时运行的终端，也不是旧 Tauri 与 Slint 整应用性能对照。

## 运行

需要项目已锁定的 npm 依赖、Chromium，以及与应用 SDK 来源对应的参考可执行文件。无需升级依赖，不创建安装包，不访问保存的 SSH 会话。

在 Windows PowerShell 中执行，三个参数都必须为绝对路径：

~~~powershell
node scripts/terminal-reference.mjs --out C:/Temp/fstty-reference-new --browser 'C:/Program Files/Google/Chrome/Application/chrome.exe' --native-runner C:/Temp/reference-app/fstty-reference.exe
~~~

输出目录必须尚不存在且位于仓库外；不能借目录联接把实际输出放回仓库。每次运行使用独立浏览器 Profile，不连接用户的现有浏览器配置。页面由当前 Vite 构建 API 离线打包，调用 src/features/sessions/terminalRuntime.ts，包括既有 xterm 配置、插件和清理流程。没有启动 Tauri／Broker，不发送输入、剪贴板或网络请求到 FsTTY。

参考程序使用 slint-term-core 发布包中的 examples/replay.rs。当前应用精确依赖 0.1.0-alpha.3；不要用不同版本的参考程序替代。推荐在项目外准备独立 Cargo 消费者：

~~~toml
[package]
name = "fstty-reference-consumer"
version = "0.0.0"
edition = "2024"
publish = false
[workspace]
[dependencies]
slint-term-core = "=0.1.0-alpha.3"
serde_json = "1"
[[bin]]
name = "fstty-reference"
# 替换为本机 Cargo 注册表里该发布包的实际绝对路径。
path = "C:/.../slint-term-core-0.1.0-alpha.3/examples/replay.rs"
~~~

复制 native/Cargo.lock 作为该消费者的初始锁文件；消费者源码和运行数据保存在项目外，构建可复用现有 CARGO_TARGET_DIR 缓存，再以 --locked 复查。将消费者与应用的 cargo tree -p slint-term-core --edges normal --prefix none 比较，确认解析库依赖树相同。消费者可以裁剪不使用的锁条目，但不得写回应用锁文件。保存发布包 .cargo_vcs_info.json、参考源码与二进制 SHA-256，以及构建命令／锁文件；这些来源证据由构建步骤提供，运行器仅能记录所给可执行文件的哈希。

本机已有低完整性标签的 esbuild 时，构建进程需使用可写的 LocalLow 临时目录。运行器会给浏览器与参考程序单独的项目外临时目录。不要通过更改系统 ACL、完整性级别或全局环境来处理测试目录问题。

## 覆盖与结果

默认固定生成八组 100×30 轨迹，每组 10,080 行，总计 80,640 行。字节分包轮换 1／2／7／31／257／4096 字节，最后一包允许不足；开头另将一个中文字符明确拆为 1／2 字节两包，然后清屏。内容含 ASCII、中文、组合字符及 ANSI 颜色，每七条文本记录追加超过屏幕宽度的内容以检查软换行。分别检查最终视口、向上滚动 17 行、进入副屏、返回主屏和最终状态。

40 个检查点完整比较 120,000 个单元格及其文本、宽度、前景／背景、粗体、斜体、下划线、反色、暗色和删除线；同时比较软换行、光标、历史行数、滚动偏移、主副屏、选区及协议输出字段。本轨迹主要改变颜色、宽度和软换行，不替代全部粗斜体及反色组合矩阵。轨迹不包含按键、鼠标、IME、查询应答或剪贴板操作；空字段相同不能作为这些功能的验收。SDK 参考程序使用默认核心终端，不覆盖 FsTTY 的共享历史预算、Session 背压或连接生命周期。

- traces.json：两端唯一的共同输入。
- browser.json／native.json：两端原始状态；发现差异时也保留，进程非零退出。
- result.json：仅在完整比较通过后写入。
- provenance.json：共同输入、实际 xterm 初始化源码、浏览器与参考程序的 SHA-256，及 Node／xterm 版本。
- browser.stdout／stderr、native.stdout／stderr：原始进程结果。

Chromium 使用虚拟时间完成异步 write 回调，因此这些文件**不提供墙钟耗时、输入延迟、帧率、内存或 GPU 对比**。Canvas 真正呈现、字体回退、窗口布局、并发多标签、原生输入和完整 WebView2 环境仍需分别验收。源码中的上限校验、差异检测和输出路径保护由常规 Vitest 测试覆盖；真实 Chromium 对照是显式执行的验收步骤。
