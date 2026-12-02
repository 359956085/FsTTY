# Git 运行时输入问题：上游修复材料

核对日期：2026-12-01。用户已选择官方优先：整理复现和补丁材料，暂不捆绑私有运行时。本记录不代表上游已接受、已发布修复或 FsTTY 已向用户分发候选 DLL。

## 来源与现象

- [官方 Git 发布](https://github.com/git-for-windows/git/releases/tag/v2.56.1.windows.2)：Git 2.56.1.windows.2，发布时间 2026-11-30 18:16:21 UTC，Bash 5.3.20；便携包实测 MSYS2 runtime 3.6.12-d25c02bd。
- [实际发布版源码](https://github.com/git-for-windows/msys2-runtime/tree/d25c02bd8bbfef7da4b42eab6f0834bcb9d9343e)；[已核对主线](https://github.com/git-for-windows/msys2-runtime/tree/bc89bbfaf0bcb548ab8f978a55c72f8517b3e052)。两者 console.cc 字节相同。不能用 main 的版本名称代替便携包的实际 DLL 版本。
- PortableGit-2.56.1.2-64-bit.7z.exe，69,576,064 字节；SHA-256：61c3b2828a05e801c8b0f70abfd6df3d8af8c25dfd117d96aadb28f6f326f391，匹配 GitHub 资产摘要后才解压和测试。
- 官方 DLL SHA-256：a0cd88f95779f6729dbc01414d8aefdb56f7ebcbdcd045986909f9b968efcfe1。
- 独立 Win32 ConPTY 复现器不使用 FsTTY、Slint 或 xterm。100×30 → 188×46，等待 10 秒，变为 64×31，等待 1100ms；每组仅提交一次完整 echo 命令，不补字符、不重试。等待属于夹具，不是产品就绪策略。
- 第一批八组：五组通过，2／4／6 号丢首字符；第二批清理后的共享复现器八组：七组通过，4 号丢失。输入原始记录含完整 echo，Bash 报 cho: command not found，均核对了实际 DLL 模块。两批分开保存，不据此比较成功率或宣称问题已稳定解决。

## 源码判断与候选

process_input_message 在 input_mutex 内取得控制台快照；send_winch_maybe 为允许信号处理函数跳转而暂时释放锁。回调可能读取这些记录，外层再按旧长度清理会错误消费新记录。新版 discard_key_events 循环读取指定数量，因此还可能等待已经被回调取走的记录。

补丁只改 console.cc 与 fhandler.h：在通知前清理已完成前缀，复位该前缀计数，然后沿用释放锁／通知／重新获取锁。鼠标保留尚未翻译的当前记录；窗口尺寸事件包含自身。通知后直接返回 input_winch，不再清理旧快照。不改默认按键、终端解析、Shell 命令、就绪规则或 FsTTY 的权限校验。

补丁能干净应用到上述两份固定源码。行为验证针对主线的自编译对照件；发布版源码的应用检查不是其自编译行为验收。旧 1cdd4371／3.6.6 候选另行保留，不能冒充本次主线构建。

| 验证层 | 原实现 | 候选 |
| --- | --- | --- |
| 主线同一同步点，九场景各两次 | 8 组通过、8 组超时、2 组前缀重复 | 18 组通过 |
| 无测试同步点的原生 resize 输入 | 官方两批仍复现，见上文 | 4 组通过 |
| 无同步点 canonical／less resize／Ctrl+C／echo | 本轮不作发生率比较 | 2 组通过 |
| 实际 Slint／SDK／Host 双语历史 | 官方 2 组通过，不能证明竞争修复 | 候选 2 组通过 |

受控场景包含回调读取、忽略前缀、数据前缀、带前缀的 siglongjmp、SA_RESTART、NOFLSH、单独 siglongjmp、无回调读取、几何未变。两个变体使用相同测试同步点。超时前的独立回执记录 K 已读、Z 写入成功且队列有一个事件；没有声称取得卡住时的调试堆栈。带前缀跳转在原实现重复 P，在候选中仅保留一次。

无同步点候选 SHA-256：409231517e59842c5620b40e228079c7a98ad826eb51531d4e71168179c2f3fb。该二进制仅用于本机验证，不在材料包或 FsTTY 安装资源中。最终信号／GUI 验证在哈希固定后启动；与文件准备并发启动的初步运行不算最终证据。GUI 进程退出后只读复核数据库，草稿均为 0，选择命令均为 2。

## 材料与许可

项目外目录：C:/Users/fengshi/AppData/Local/Temp/fsm2-runtime-source-cee2c814。

upstream-source-materials.zip 只含源码和文本：

- 英文 UPSTREAM-REPORT.md 草稿及当前主线补丁；尚未发送。
- 独立系统 ConPTY 复现器的 Rust 源码、Cargo.toml／Cargo.lock 和项目许可证。
- 受控 C 子进程、Rust 驱动、测试同步点、两个测试变体及构建脚本。
- 来源清单、文件摘要、已去除本机路径／提示符的结果摘要，以及运行时许可原文。

包内不含 DLL、EXE、便携 Git、工具链、GPG 私钥、Cargo token、用户目录模块清单或原始提示符日志。完整本地证据和验证 DLL 留在项目外，不随该包发布。

许可核对以固定源码 winsup/CYGWIN_LICENSE、winsup/COPYING.LIB、winsup/COPYING 为准：前者说明运行时核心通常使用 LGPLv3+，并附链接例外；其它组件另有条款。不把仓库顶层的旧 COPYING.LIB 当成 winsup/COPYING.LIB。本轮仅保留原文与来源，不把 SDK 的许可证套用到 MSYS。正式官方二进制仍应保留其完整发行材料。

构建使用隔离 MSYS2 工具链 GCC 16.2、C 的 GNU11 与 C++ 的 GNU++17；两个变体使用相同旗标，仅保留第三方 unused-but-set-variable 警告兼容，不改 FsTTY 检查。独立 DLL 目标需要先生成四个 BUILT_SOURCES；第一次缺失 globals.h 的失败日志保留，正确生成后构建通过。

## 后续边界

- 审阅材料后，再由用户决定是否提交上游；本轮不创建 Issue／PR，不发送邮件，不提交或推送 Git。
- 若上游接受，记录修复提交及首次包含修复的官方资产，重新校验摘要并重跑受控、无同步点和 Slint／Host 回归；不能只看版本号或普通 smoke 成功。
- FsTTY 暂沿用现有 Git 发现规则，运行时诊断特性保持默认关闭。SDK 不加入 MSYS 专用补偿，不把第三方 DLL 捆绑进 SDK。
- Computer Use 初始化两次超时，未完成窗口枚举或系统输入。原生控制台队列与编译回调测试不代替实体键鼠、IME、DPI、管理员 UAC 或其它尚待完成的 M2 验收。
