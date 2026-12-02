# 原生终端视图准备诊断

此诊断属于 FsTTY 的 SDK 接入验收；字体发现、回退和资源复用的实现属于 slint_term。没有应用业务规则进入 SDK，也没有修改公共接口、应用依赖锁定或正常启动路径。

## 复跑

先编译，再将 EXE 复制到项目外独立目录运行，避免将低完整性构建目录当作正常原生交互环境。输出目录必须是尚不存在的绝对路径；验收命令使用项目外临时目录。

~~~powershell
cargo build --manifest-path native/Cargo.toml --release --example view_preparation --locked
# 将产物复制到独立验收目录后：
.\view_preparation.exe --out C:\Temp\fstty-view-default --mode binding --font default --lifetime overlap
.\view_preparation.exe --out C:\Temp\fstty-view-bundled --mode renderer --font bundled --lifetime sequential
~~~

--mode 为 binding 或 renderer；--font 为 default 或 bundled；--lifetime 为 overlap 或 sequential（默认 overlap）。每个组合创建八个实例。overlap 保留前面的实例但清理行图像／派生缓存，模拟隐藏标签；sequential 在下次创建前销毁前一个实例，检查所有视图释放后重新发现字体的行为。

使用默认 native/Cargo.toml 测量的是注册表 alpha.3。验证本地 SDK 修复时，在项目外创建临时 Cargo manifest，将三个 SDK 包替换为本地路径，给 build.rs、Slint UI、主程序及本 example 指定原仓库的绝对路径，并使用 native/Cargo.lock 作种子。新锁文件只保存在临时目录。对照两端必须使用同一 example 源码、编译档、模式和生命周期；分别保留 EXE、SHA-256、manifest、锁文件及两库源码哈希。

## 输出与断言

- timing.tsv 分开量出 SDK 构造、输入策略、外观、首次 fit、首次 refresh；prepare_us 只到首次 fit，不能当作总首帧时延。renderer 模式直接量出 Renderer::new，排除宿主绑定与 fit。
- images.tsv 记录图像尺寸；32 张原始 RGBA 覆盖每个实例的 Regular／Bold／Italic／BoldItalic、中文与组合字符。对照时逐字节比较尺寸清单及每张图像，不能只比较行数或构造调用次数。
- 绑定遵守先呈现、再 fit 的 SDK 契约；之后再次 fit 并检查 100×30 尺寸。视图销毁后检查屏幕 Arc 引用释放。
- scope.txt 记录选项和边界。不会读取实际会话、启动连接或注入输入。

这不是窗口、GPU、IME、实际字体安装变化或整体帧率测试。首次 FontSystem 初始化仍可能较慢；目录复用后的构造仍要建立独立回退索引。需结合真实原生多标签测试及[周期回调时间线](native-ui-timeline.md)核对。计时中不要并行编译或运行其它测试，也不要把独立进程的首个冷样本与已有目录的样本混成一个平均值。
