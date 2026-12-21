# Windows 自选目录与覆盖升级

桌面目录可选，默认 `Program Files\FsTTY`。凭据服务、原生管理工具和卸载入口固定在这个受保护目录。新安装记录位于其 `installation\active.json`，普通用户只能读取。

独立服务构建时静态链接 C 运行库，可在未安装 Visual C++ 运行库的系统上启动。发布前同时检查桌面和服务的 DLL 依赖；安装工具无法启动时，安装器显示退出码并返回失败，不显示空白错误框。

安装器首先使用受保护安装记录；首次升级则读取机器级和原调用用户的 NSIS 安装登记。多个候选要求选择，静默安装遇到多个候选直接返回失败；便携版可手动选择原目录。更换目录只切换有效安装，旧目录保留，不自动递归清理。安装包只替换 `fstty.exe`，不删除同目录其他文件。

安装器在 UAC 前保留普通调用进程；另一管理员批准后仍读取原用户登记，桌面以原用户令牌启动。从已提权终端启动时，安装器先验证调用进程：存在可信的关联普通令牌就用它启动桌面；内置 Administrator 或关闭 UAC 导致没有普通令牌时进入管理员兼容模式，桌面会继续以管理员权限运行。会话 0、SYSTEM、服务账号、跨会话调用、SID 或会话不一致的关联令牌均会被拒绝。

交互式安装在欢迎页创建后安排一次 50ms 定时回调，进入消息循环、向导及首页实际可见后才尝试激活。已经在前台则不再调用激活；用户已最小化或隐藏向导时不恢复。回调先注销定时器，离开首页及关闭时也清理，返回首页不重复执行。若 Windows 拒绝激活，仅将任务栏按钮闪烁三次；不置顶、不模拟按键、不循环抢焦点。静默安装及 /UPDATE 不安排激活。保留 MUI 默认按钮和键盘焦点流程。规则见 [SetForegroundWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow) 及 [NSIS 回调时机](https://nsis.sourceforge.io/Reference/.onGUIInit)。

原生焦点逻辑使用 scripts/windows-wizard-focus.test.mjs 和不执行安装的 NSIS 夹具。设置 FSTTY_NSIS_DIR 为包含 makensis.exe 的目录后运行 npx vitest run scripts/windows-wizard-focus.test.mjs；工具缺失时明确跳过，不自动联网下载。夹具真正显示欢迎页并进入消息循环，覆盖已经在前台、激活成功／拒绝、最小化／隐藏、提前离开／关闭、返回首页、静默及更新；检查 FLASHWINFO 布局和完整模板编译。设置 FSTTY_FOCUS_NATIVE=1 可额外运行真实 Win32 窗口五次及返回首页场景，FSTTY_FOCUS_REPORT 指定 JSONL 结果路径。系统拒绝激活时验证提醒并记录失败，不冒充实际获得焦点；要求当前交互环境必须获得前台时另设 FSTTY_FOCUS_REQUIRE_FOREGROUND=1。真实 UAC 及安装包焦点仍须在 Windows Sandbox 或可还原虚拟机验收，不能用替身测试替代。

程序替换由受保护暂存目录中的 Rust 安装工具完成。目录逐层相对已验证句柄打开，并持有不可删除句柄；末级目录使用自动清理的不可删除哨兵保持非空，防止验证后改成重解析点。拒绝已有重解析点和硬链接，写入新文件后原子替换目录项，避免修改竞争过程中创建的硬链接所指向的原文件。读取产品版本信息不会执行旧程序。旧桌面结束后才替换文件；取消关闭或文件占用都会停止操作。非空目录限制见[微软重解析点文档](https://learn.microsoft.com/en-us/windows-hardware/drivers/ifs/fsctl-set-reparse-point)。

桌面、服务、卸载程序、安装登记和密文数据库有恢复记录。部署以原子写入 `active.json` 为提交点。若安装中断，下一次安装或卸载先核对事务。当前记录与本次候选完全一致时只重试清理，不回滚已提交的版本。清理报错时，在线更新仍会尝试启动新桌面。

当前记录仍为旧状态时，先检查登记快照和所需备份，再停止服务、打开全部目标并逐个恢复，最后恢复服务与登记值。新事务记录程序和数据库备份的 SHA-256。旧事务没有这些摘要或候选代次，仅在当前记录与原记录一致时尝试恢复。遇到代次冲突、备份缺失或校验失败时停止并保留材料，请勿手动删除事务文件。恢复过程可能中途失败，可在解除文件占用后重新运行安装包。

在线更新继续校验发布签名，目标目录只能来自当前有效安装记录。普通卸载保留用户配置、原始私钥和 ProgramData 中的受保护凭据。

新版首次运行修复匹配旧目录的快捷方式、自启和 stdio 配置；保留自启关闭状态、命令参数、其他服务器配置及提示词。MCP 使用稳定启动器和更新后的独立运行副本。旧副本不能通过新版本的哈希检查时提示重启 Agent。无法识别的自定义命令保留并提示重新一键配置；设置中的“安装与启动入口”可查看失败项和重试。

## 管理员兼容与只读诊断

交互安装进入管理员兼容模式时只显示一次说明；确认后自动继续。静默安装不新增参数，会直接继续并在日志中标记 `caller_mode=alwaysElevated`。若存在关联普通令牌，日志标记 `linkedStandard`，安装后的桌面恢复普通权限；普通调用者标记 `standard`。

在出现调用者身份或会话错误的机器上，从启动安装器的同一个桌面或终端运行仓库中的只读诊断脚本：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\diagnose-windows-installer.ps1
```

脚本只读取当前令牌、Windows 版本和 UAC 策略，输出 `CallerMode`、`TokenElevationType`、关联令牌状态、`EnableLUA`、`FilterAdministratorToken` 及会话 ID，不修改系统。SID 以 `-500` 结尾表示内置 Administrator；`EnableLUA=0` 表示 UAC 管理员批准模式关闭。

独立安装器日志位于 `C:\ProgramData\FsTTY\logs\installer-<date>-<run-id>.log`。SYSTEM 和 Administrators 可写，普通用户只读，日志保留 15 天。它记录安装版本、安装或更新模式、阶段、会话、调用者模式、目标路径、退出码和回滚结果，不记录完整 SID、代理凭据、签名或安装包内容。应用更新日志继续位于 `%APPDATA%\FsTTY\logs`。

不要手工构造 `/CALLERPID` 或跳过 Broker 的令牌校验。兼容模式只适用于交互式的非 SYSTEM 管理员账号，不能放宽会话、身份、安装路径、签名和事务回滚边界。完整验收仍需在原报错环境或可还原虚拟机中进行。

## 本地开发与 RustRover 调试

Windows 的 Debug 和 Release 桌面构建均使用 GUI 子系统，启动时不额外创建终端窗口。RustRover 的运行输出仍在 IDE 中查看，应用日志可在设置中打开日志目录；MCP stdio 继续使用客户端传入的标准输入和输出管道。

Windows 桌面启动时读取有效安装记录，核对当前程序的路径和版本，Debug 构建同样执行此检查。已有安装记录时，从 RustRover、`cargo run` 或 `npm run tauri dev` 启动 `target/debug/fstty.exe` 会显示“这份 FsTTY 已不是当前安装”，并给出应启动的安装路径。这是应用的启动校验，不是 RustRover 的编译错误；管理员权限也不能使路径匹配。当前没有与现有安装隔离的开发启动模式。

在项目根目录构建本地 Debug 验证安装包：

```powershell
npm ci
npm run tauri -- build --debug --bundles nsis --config src-tauri/windows/validation.conf.json
```

已有匹配的 `node_modules` 时无需重复 `npm ci`。Windows 配置的 `beforeBuildCommand` 自动构建前端和静态链接运行库的凭据服务；无需单独手工复制程序。安装包位于 `src-tauri/target/debug/bundle/nsis/`。从普通权限桌面双击安装包，由安装器请求 UAC，完成后启动它登记的安装目录中的 `fstty.exe`。直接打开构建目录里的程序仍会触发路径校验。验证包不含正式在线更新签名，不能用于发布。

构建前关闭开发版的报错对话框或停止 RustRover 中的运行进程。对话框未关闭时，`target/debug/fstty.exe` 仍被进程占用，Cargo 可能显示 `failed to remove file` 和“拒绝访问”。

安装包会更新当前有效桌面、凭据服务和安装登记；若需保留日常使用的安装，请在 Windows Sandbox 或可还原的虚拟机中安装验证包。

在安装了对应 Debug 验证包的机器上调试时，打开同一份源码并在 RustRover 中附加 `src-tauri/Cargo.toml`，保留本次构建生成的 `src-tauri/target/debug/fstty.pdb`。启动已安装的桌面后，使用 **Run → Attach to Process**（`Ctrl+Alt+F5`），选择对应的 `fstty.exe` 进程；检查其路径与安装记录一致。程序和调试符号必须来自同一次构建。需要检查启动阶段时，可使用 **Run → Attach to an Unstarted Process**，指定已安装程序的完整路径后再启动它。菜单及调试器支持见 [RustRover 附加调试文档](https://www.jetbrains.com/help/rust/attach-to-process.html)。在 Sandbox 或虚拟机中测试时，调试器也需运行在对应测试环境中。

自动回归使用 `npm run verify:all`，不需要启动桌面或替换已安装的服务。仅检查前端布局时运行 `npm run dev`，在浏览器访问 `http://127.0.0.1:1430/`；浏览器没有 Tauri 后端，SSH 连接和配置保存不能通过这种方式验证。

## 隔离环境验收

以下涉及安装、关闭进程及卸载的步骤只能在可还原的 Windows 虚拟机中执行。先拍摄虚拟机检查点；使用生成的测试凭据，禁止导入真实秘密。脚本仅检查状态，不替用户点击 UAC 或安装确认。

1. 从普通用户桌面启动，由 UAC 完成安装；新装到含中文和空格的目录，运行下方 `AssertInstalled`，并验证普通用户不能改写服务及安装记录。
2. 从已登记的旧 NSIS 版和未登记便携目录分别原地覆盖；放置额外测试文件，确认保留。多候选不得默认覆盖任何一个。
3. 换到第二个目录并检查新路径；旧目录额外文件和旧程序保留，机器卸载登记只有一个。测试快捷方式、自启开／关、stdio 自定义参数和 HTTP Token 均保持预期。
4. 普通管理员从已提权终端启动安装，确认日志为 `linkedStandard`，安装后的桌面恢复普通权限；使用另一管理员批准普通用户发起的 UAC，桌面仍属于原用户。取消 UAC 和旧进程关闭确认时保持旧安装。
5. 分别在内置 Administrator 和关闭 UAC 的快照中测试交互安装、静默安装与在线更新；确认日志为 `alwaysElevated`，交互安装只说明一次，静默安装自动继续，桌面保持管理员权限。
6. 以 SYSTEM、会话 0 和跨会话进程尝试调用 Broker，并伪造 SID 不一致、会话不一致或仍提权的关联令牌；均须在部署前拒绝。
7. 用虚拟机检查点模拟服务安装失败、磁盘写入失败及安装中断；重新运行包后核对旧版本、服务、登记、凭据数据和桌面恢复一致。签名在线升级还需使用匹配发布测试密钥的两个递增版本。
8. 尝试硬链接、目录联接、父目录替换及伪造产品文件；应拒绝替换且不改变目录外文件。检查安装日志 ACL、重解析点和硬链接防护，以及 15 天保留期。
9. 卸载当前安装，执行 `AssertUninstalled`；旧目录、额外文件、用户配置及受保护数据必须保留。

```powershell
powershell -NoProfile -File scripts/test-windows-installation.ps1 -Mode AssertInstalled -ExpectedDesktopDirectory 'D:\测试 Apps\FsTTY'
powershell -NoProfile -File scripts/test-windows-installation.ps1 -Mode AssertUninstalled -ExpectedDesktopDirectory 'D:\测试 Apps\FsTTY'
```

本地自动验证使用 `npm run verify:all`，安装包使用 `npm run tauri -- build --debug --bundles nsis --config src-tauri/windows/validation.conf.json`。验证包没有正式在线更新签名，不用于发布。构建成功和文件锁单元测试不能代替上述隔离环境验收。

2026-09-15 隔离验收：Windows Sandbox 中已通过完整 NSIS 包覆盖用户级旧目录、无旧登记时安装到默认目录、中文及空格目录迁移、多个候选时拒绝静默覆盖、机器快捷方式、强制中断后的事务恢复和核心卸载。普通测试用户无法读取凭据数据库或服务内存，也无法改写服务程序、有效安装记录或服务配置。测试数据库未导入真实凭据，卸载保留数据库、旧目录及额外文件。

2026-09-16 补充验收：原生安装向导、自选中文目录、原用户普通权限启动、取消卸载和完整卸载均通过。实测用户快捷方式、自启及 stdio 路径修复，并保留参数、HTTP 配置和全局提示词；已关闭的自启没有被重新开启。第二个普通账号首次启动仅修复自己的入口，未改动原用户配置。新版从非有效目录启动时，明确提示当前安装位置。

本次自动验证通过前端 417 项、Rust 337 项，另有 2 项原有忽略测试。双账号测试位于同一沙盒桌面会话；实际 UAC 交互、快速用户切换或跨远程桌面会话、带发布签名的在线升级与更多失败回滚场景仍需验收。当前工作环境的正式安装没有被替换。

## WebView2 启动失败排查（2026-10-08）

若只有托盘及后台进程而没有主窗口，先查看 `%APPDATA%\FsTTY\logs` 中是否有 `Could not find the webview runtime`。本次 Windows Sandbox 的 WebView2 注册版本为 `154.0.4258.53.deleting`，磁盘上却有有效的 `154.0.4258.62` 运行时；旧安装器只判断注册字符串非空，误判为已安装。此故障取决于运行时状态，不能推断所有沙箱或普通 Windows 都会发生。

安装器改为运行受保护暂存目录内桌面的内部只读命令 `--check-webview-runtime`，通过 WebView2 API 判断可用性。不可用时运行包内微软引导安装器，随后再次检测；仍不可用则在部署桌面前终止。桌面创建主窗口前也检测运行时，初始化或恢复失败显示原生错误提示，避免只留下日志和无窗口进程。该检测入口不初始化 GUI、单实例、MCP 或凭据服务。检测方式参考 [Microsoft WebView2 分发文档](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)。

本次异常沙箱中，微软引导安装器未能修复注册状态。仅在该隔离环境中，验收目录的 `Start-FsTTY-in-sandbox.cmd` 调用同目录的 `sandbox-runtime.ps1`，检查已有 WebView2 程序的微软签名并为新进程设置 `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER`，随后启动有效安装。设置只随该次进程继承，不写系统环境变量或注册表，不用于生产环境固定运行时版本。重复启动已验证可激活现有主窗口。

修正版验收包为 `artifacts/acceptance-package-20261008/FsTTY_1.7.2_x64-acceptance-startup-fix.exe`。在当前异常沙箱中更新时，先正常关闭 FsTTY，再从映射目录 `C:\FsTTYAcceptance` 双击 `Install-FsTTY-in-sandbox.cmd`，由用户完成安装向导；该入口为安装器及后续桌面传递同一进程环境。以后从 `Start-FsTTY-in-sandbox.cmd` 启动。普通环境直接使用修正版安装包，缺失运行时需联网安装。不要把这两个沙箱辅助脚本替换为系统级运行时设置。

自动校验和实际 API 探测已通过；修正版安装器的完整向导、安装后启动及真实 UAC 流程仍待人工验收。本次实际恢复的是沙箱中原已安装版本的主窗口，没有替换宿主安装，也没有覆盖用户正在使用的沙箱桌面进程。

## 依赖审计

2026-09-15：将 `rustls` 更新至 `0.23.45`，修复 RUSTSEC-2026-0285；`chacha20`、`wnaf` 分别更新至 `0.10.2`、`0.14.1`，移除撤回版本。`cargo audit --file src-tauri/Cargo.lock` 返回成功，未新增豁免。Tauri 间接依赖的维护状态和 glib 提示继续显示，未隐藏或改成忽略。


## 2.0.1-beta.2：关闭确认与旧进程退出

关闭旧 FsTTY 的确认框使用普通模态 MessageBox，未选择时一直等待。部署命令不再设置 nsExec 的 5 分钟输出空闲超时，安装器不会因用户长时间未操作而终止后台工具。WebView2 的只读检查仍有自身 30 秒限时，和这次人工确认无关。

用户确认后才启动 10 秒进程退出总预算。安装工具按完整桌面路径识别进程并持有句柄，先请求全部结束，再等待各进程；终止调用失败但最终已退出仍视为成功。退出未完成、等待失败或最终扫描仍发现匹配进程时中止，不能跳过退出检查替换程序。详细日志区分扫描、等待、超时及残留阶段，并保存 PID、路径、Windows 错误和耗时，不记录命令行或终端内容。取消确认不按部署失败报告。

这次用户现场日志的错误是旧桌面未能退出，事务尚未开始替换文件，旧桌面及 Broker 仍为 2.0.0。现场日志不足以还原具体 PID／Windows 错误，不能断言该次必定由哪一个 host 导致。beta.2 调整已退出进程竞态和逐个终止等待的处理，并增加后续定位信息；是否解决现场安装失败仍需原生覆盖升级验证。

验收包 `artifacts/acceptance-2.0.1-beta.2-20261015/` 提供独立 WSB、安装／启动入口、包信息和 SHA-256。入口仅允许默认 Windows Sandbox 用户，WSB 只读映射包目录；不访问宿主个人数据。安装及 UAC、关闭确认仍由用户操作。原生确认框停留超过 6 分钟后取消／确定、真实旧版覆盖、MCP／轻量与多 host 组合、UAC 和失败回滚仍待隔离 Windows 人工验收。不要在宿主机用验收包替换日常安装。

### beta.2 验收修订 r2：确认后的进程复查

确认弹窗之前的扫描只用于判断是否需要提示。用户确认后重新扫描，不使用可能已经过时的进程列表；取消不执行终止。确认之后新出现的进程若在最后复查时仍存活，则中止并要求重试，不循环追杀新进程。如果最初没有旧进程，不弹窗；最后发现新进程同样中止，不未经确认终止它。

扫描只申请查询和等待权限，按完整程序路径匹配。只对匹配项申请终止权限，并比较原、新句柄的进程创建时间，核实实例后才终止。扫描期间进程已消失可以忽略；同名进程无法打开或无法读取路径时，不假定它与安装无关，也不按名称终止，而是报告 `desktop_inspect_failed`，记录 PID、阶段及系统错误。因无法排除该进程属于当前安装，保守中止；错误提示区分无法核实状态和实际未退出。

10 秒总预算只用于确认后的进程退出。最后复查并非阻止进程再启动的全局锁，文件替换仍依赖原有目录锁、占用检查和事务保护。没有新增退出 IPC，也未将强制终止改称为优雅退出。

旧验收目录保持原样；r2 使用 `artifacts/acceptance-2.0.1-beta.2-r2-20261015/`，仍为同一产品版本，只用于本地隔离验收，不可与旧包按哈希混用。两包均未完成真实安装验收，不应宣称已解决现场故障。
