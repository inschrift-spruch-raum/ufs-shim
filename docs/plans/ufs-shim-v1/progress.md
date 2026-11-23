# ufs-shim v1 实施记录

本页记录已执行的检查，不改变[规格与交付验收](<acceptance.md>)。续作以当前工作树和工具输出为准。

**交付判定：WP01–WP07 / A01–A11 通过。** 用户侧接入见[仓库说明](<../../../README.md>)。实际挂载、临时 seam 和已知测试边界在下文分别记录。最终确认所有测试目标退役，QEMU 来宾正常关机；删除九个临时 Windows 写时复制层（含诊断失败样本），保留基础镜像、构建和原始日志供复验。未安装、卸载或重配宿主驱动。

## 第 1 轮 · 公共接口、无驱动控制层

基线为 `res` 的 `8ba77b3` 加本轮工作树。环境：Windows x86_64 MSVC，Rust/Cargo 1.100.0；本机没有已安装的 WSL 发行版。

| 工作包 | 已验证 | 尚无证据 |
| --- | --- | --- |
| WP01 | 外部集成测试能导入 `ufs`、实现十二方法的 `Filesystem` 合同、构造名称和打开请求；无 feature 的普通依赖树仅有 `ufs-shim`。临时验证非法编码、保留名、名称长度、几何、限额、原始选项和能力拒绝。 | 只读夹具不是后续 RW 或稳定同步夹具；未验证原生权限。 |
| WP02 | 私有候选完成 `new → bind → mount → open/read → unmount → wait → bind`，使用同一冻结配置并释放旧会话。临时验证无候选、乱序、预检回退及首次启动锁定、部分成功后保留所有者、卸载拒绝可重试、阻塞中的 Serial 请求与管理准入、预算独立性、最后请求及资源排空、Drop 弃置。 | 真实适配器仍要证明握手后、首应用回调前发布就绪，且能够确认终止与解绑。 |
| WP03 | [Cargo 清单](<../../../Cargo.toml>)固定 `fuser` 的 `c0420fc49d3f1ce09603beb127f392eb2726c2a1`；[Linux 原生投影](<../../../src/platform/fuser/wire.rs>)用 x86_64 GNU 目标交叉检查通过。 | 原生控制、inode/fh、回调和目录续读还未接通；未执行 Linux 真挂载。 |

~~~powershell
$base = (Resolve-Path -LiteralPath 'target/clippy-linux-validation').Path
$env:CARGO_HOME = Join-Path $base 'cargo-home'
cargo fmt --all -- --check
cargo test --locked --offline --no-default-features
cargo tree --locked --offline --no-default-features -e normal

# 本机复用现有交叉编译缓存；Linux 原生工具链不需要 --sysroot。
$env:CARGO_TARGET_DIR = Join-Path $base 'build'
$root = Join-Path $base 'linux-sysroot'
$env:CARGO_ENCODED_RUSTFLAGS = "--sysroot$([char]31)$root"
cargo check --locked --offline --target x86_64-unknown-linux-gnu --no-default-features --features platform-fuser --all-targets
~~~

两条常驻成功测试和六条临时探针通过；临时探针已移除。当前有效 Rust 行 `P=1710`、`T=421`，测试占 19.8%（高于 15% 理想上限、低于 30% 硬上限）。未接通的模块仍有 unused/dead-code 警告。

从 [WP03](<tasks/03-fuser.md>) 继续。固定版 `SessionUnmounter` 在卸载失败时也会消费内部挂载句柄，不能把第二次空调用当作清理完成。保留未确认退出的原生所有者；不要仅凭可能已换主的路径再次卸载。本机 WinFsp 和 Dokan 驱动存在，版本探测不证明固定 ABI、授权或实际挂载通过。

## 第 2 轮 · Linux fuser 原生主路

本轮使用工作树（无提交）和计划固定提交 `fuser c0420fc49d3f1ce09603beb127f392eb2726c2a1`。实现新增 [fuser 所有者](<../../../src/platform/fuser/owner.rs>)、[回调映射](<../../../src/platform/fuser/fuser.rs>)、[inode/fh 表](<../../../src/platform/fuser/table.rs>)、[稳定目录视图](<../../../src/platform/fuser/directory.rs>) 和 [挂载身份确认](<../../../src/platform/fuser/binding.rs>)，并把它接入 `Mount` 控制层。

### 可复验检查

- `cargo fmt --all -- --check` 通过。
- Windows 无 feature：`cargo test --locked --offline --no-default-features` 通过（1 个私有生命周期成功用例、1 个公开契约成功用例）；`cargo tree --locked --offline --no-default-features -e normal` 只有 `ufs-shim`。
- Linux 目标交叉检查：`cargo check --locked --offline --target x86_64-unknown-linux-gnu --no-default-features --features platform-fuser --all-targets` 通过。
- 使用校验过的 Alpine `3.23.8` virt 内核（`6.18.60-0-virt`，SHA-256 `5e0879304cfbc433bcafd007f5ef88f6c717020bf739a7636b5d5598fd1b4671`）、QEMU `10.2.0`、Rust musl 标准库 `1.100.0`、fuser 设备，生成静态测试程序并在无网络虚机运行。证据文件：[串口记录](<../../../target/ufs-native-lab/linux-round2.serial.txt>)。
- 真挂载通过：同一下游完成旧数据读取、目录创建、UTF-8 名称创建、定位写、原子追加、打开期间改名、截断、目录枚举、`sync_all`、卸载/等待、同一 `Mount` 重绑后重读并清理。补充临时验证通过：Owner + `DefaultPermissions` 下 65534 无法读、列举、创建或删除；192 个长名在 192 次 256-byte `getdents64` 调用中完整续读；`statvfs` 的 4096 分配单位、255 名称上限和容量投影正确；RO 的创建/写/改名/删除/属性修改全部返回 `EROFS`；RequireStable 在 fuser 能力不足时拒绝；覆盖挂载、启动失败和 FUSE abort 保留绑定，未触碰不相关 sentinel，之后可重新挂载；串口记录包含 `UFS_LAB_RESULT: 0`、`OWNER_AND_PAGING_OK`、`READ_ONLY_AND_SYNC_REQUIREMENT_OK` 和 `OCCUPIED_COVERED_ABORTED_REBIND_OK`。
- QEMU、Alpine、Zig 和 Rust musl 下载均有固定校验；只写入 `target/ufs-native-lab/`，没有安装宿主驱动或修改现有挂载。测试用例 `tests/native_edges.rs` 已在验证后删除；仓库只保留一条 `tests/native_mount.rs` 共享成功路径（带忽略门槛）。

### 结论和下一包

WP03 的 Linux 原生挂载主路和计划列出的局部验收已有证据；本机没有证明 Linux `RequireStable` 正向屏障，也没有完成 WinFsp/Dokan、Windows 双候选装载隔离和 WP07 三端交付。因此不能宣称 v1 完成。下一轮从 [WP04](<tasks/04-winfsp.md>) 开始；固定 Windows 源已抓取到 `target/ufs-native-lab/upstream-winfsp-rs` 与 `target/ufs-native-lab/upstream-dokan-rust`，可先实现 Windows 私有绑定并保持 no-feature 构建不引入它们。

## 第 2 轮 · Windows 适配、回归与耐久性

快照范围：规划提交 `8ba77b3` / 设计基线 `6de5565ae382` 之上的当前实现。所有本地验证均未安装、卸载或重配置宿主驱动。单独的 Windows 来宾使用微软 Server 2019 Evaluation x64 媒体（SHA-256 `6dae072e7f78f4ccab74a45341de0d6e2d45c39be25f1f5920a2ab4f51d7bcbb`）、签名的 WinFsp 2.1 与 Dokan 2.3.0 MSI；QEMU 来宾唯一可写设备为临时磁盘。WHPX 初始化后报告 `Unexpected VP exit code 4`，改用 TCG，不能把该退出代码当成来宾成功。

### 构建、控制层与 Linux

- 无平台 feature 的独立 Cargo 下游只链接 `ufs`，正常执行后得到 `NoCandidate { stage: Prepare, .. }`，目标未变化；`cargo tree --locked -e normal --no-default-features` 只有根包。四个 Windows 构建组合（无 native、WinFsp-only、Dokan-only、双选）分别运行常驻功能测试；Linux 使用 `--target x86_64-unknown-linux-gnu --features platform-fuser --all-targets` 交叉检查。Rust 1.96.0 (`ac68faa20`) 全部通过，见 [MSRV 日志](<../../../target/ufs-native-lab/msrv-validation.txt>)。主开发工具链 Rust 1.100.0 下运行两端 Clippy、无平台 rustdoc、无平台及 Windows 双选常驻测试；Clippy 仍报告普通和 pedantic 警告。
- 临时 session 检查通过 `UFS_ADMISSION_SERIAL_AUTO_MANAGEMENT_AND_DRAIN_OK` 和 `UFS_REQUEST_LIMIT_REF_VIEW_NATIVE_AND_NON_REPLAY_OK`：阻塞在途请求，验证 Serial 与 Auto、停止后拒绝新应用请求、管理许可和保活排空；分别耗尽单请求尺寸和三类账本，逐项归还；下游不确定提交转 Degraded，拒绝后续变更、不重放，仍允许读。见 [session 日志](<../../../target/ufs-native-lab/dispatch-evidence.txt>)；用后移除探针，不扩大常驻测试。
- 另一条可撤销注入通过 `UFS_STAGE_VALIDATION_PRE_ATTEMPT_FALLBACK_LOCK_AND_STOP_RETRY_OK`：乱序、WinFsp 明确预检不兼容后选择 Dokan、WinFsp 绑定阶段的非预检错误锁住候选，以及明确拒绝停止后可重试。见[阶段日志](<../../../target/ufs-native-lab/stage-evidence.txt>)。它不能代替真驱动的拒绝与退出验证。
- Linux Alpine 3.23.8 x86_64 / Linux 6.18.60-0-virt / QEMU 10.2.0 / Rust 1.100.0 musl，同一常驻真挂载用例在更新跨平台夹具后连续两次通过。RequireStable 临时下游先验证缺作用域拒绝；再把同步范围的名字、元数据和数据写入来宾独立 FAT 磁盘上的预先建立文件。实际回调执行文件 `sync_all`、`sync_data`、目录 `sync_all`；分别看到 `STABLE_BARRIER file DataAndMetadata`、`STABLE_BARRIER file Data`、`STABLE_BARRIER directory DataAndMetadata`。在 Linux null 设备发出真实无效 fsync 返回 EINVAL，挂载端同步调用收到 EIO，重试成功；普通 flush 只核对延迟错误。卸载后退出进程与重启来宾，在第二次启动独立打开 backing 文件确认三个范围的完整快照。见[第一次启动](<../../../target/ufs-native-lab/linux-stable-1.serial.log>)（SHA-256 `24ab337562dc5a383ad79d66d3832d470a7a71a2e09d4ae24ad2b6b69666a53d`）、[重启后](<../../../target/ufs-native-lab/linux-stable-2.serial.log>)（`a6d994c9923d2c1ae70035f8a09afab5bbdc7027bb74b525620093c83b153b75`）。不把内存状态或模拟成功当作持久化证据，也不宣称断电性质。

### Windows 进度（不是最终验收）

- 两个 Windows 功能独立构建：WinFsp Rust/sys 固定到 `0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f`（2.1），Dokan Rust/sys 固定到 `ce2ec8565591d21ed5b58f8233e9d81a730823ad`（2.3.0）。WinFsp DLL 与驱动必须同为 `0x00020001`，Dokan 2.3 系列使用活动驱动协议 `0x0190`。带两个功能的独立下游经 `dumpbin /dependents` 与 `/imports` 未看到驱动框架 DLL 导入。只能把该结果算为构建隔离，运行矩阵必须实跑。
- 宿主双候选进程在已安装的 WinFsp 2.2 与 Dokan 2.3.1 上曾经确认：跳过不匹配的 WinFsp，由 Dokan 挂载，只读精确打开和枚举及卸载成功。宿主进程和令牌处在低完整性，真实 AccessCheck 拒绝普通文件可写打开；不降低安全要求，也不以只读主路冒充 RW/授权证据。另行执行来宾的两种单候选、同产物运行矩阵、两种私有档、Windows 同步和专属语义验证。

### Windows 来宾首轮发现

- Windows Server 2019 x64 运行了固定安装包和独立双选程序（SHA-256 `c771fadb8e2c73b4e2e9f4de32f0cb26b728bb1d17a6747ec99a4e645f00f6aa`）。[驱动缺席与 WinFsp-only](<../../../target/ufs-native-lab/windows-guest/windows-full-02.serial.txt>)：无驱动时两项都报告预检不在且没有盘符；固定 WinFsp 2.1.25156 的 bind 立即产生盘符，未启动即可退役，之后挂载/停止都返回，但首个常规打开返回 Win32 50。定位到 WinFsp 把 NT disposition 放在 CreateOptions 高字节，和低 24 位实际 options 一同转发；shim 原来错误拒绝了该字节。现已在 [WinFsp 投影](<../../../src/platform/winfsp/context.rs>)解包，等候新产物真挂载复验。
- [双装与真实不匹配](<../../../target/ufs-native-lab/windows-guest/windows-full-03.serial.txt>)：双装首选 WinFsp、绑定/启动/退役时序成立，但受上述打开错误阻断；不宣称双装主路通过。同一个产物在 WinFsp 2.1 驱动、真实 WinFsp 2.2 DLL 及 Dokan 2.3.0 时选择 Dokan，完成只读读取、精确枚举、停止，盘符消失。首轮 PowerShell 收集子进程 ExitCode 存在空值；只使用具有独立标记的可观察结果，后续脚本先抓进程句柄并验非空退出码。

### 固定 Windows 运行时复验

- [更正后的来宾串口](<../../../target/ufs-native-lab/windows-guest/windows-fixed-02.serial.txt>)：Server 2019 x64（10.0.17763.0）以同一独立双选产物（SHA-256 `193315ef0532b6f206e5c463174f5f86295b9c599402449ae54ec847b6f88ea9`）在 Dokan-only、双装/WinFsp 2.1、双装/WinFsp 2.2 DLL 不匹配和 WinFsp-only 下运行。选中顺序分别为 Dokan、WinFsp、Dokan、WinFsp；每次均有退出 0、解绑后目标不存在和只读精确读取/枚举。双装时，WinFsp 原生绑点占用报告 Bind 错误，不尝试 Dokan，已存在的 sentinel 文件不变。PE 装载检查及同批的单候选哈希见 [产物记录](<../../../target/ufs-native-lab/windows-guest/assemble-update.txt>)。
- 两个单候选的共享 RW 测试均通过，重绑后数据保留、最终盘符消失。两个实际框架均观察到第二个本地用户对私有卷的查询、读取、写打开、列举、目录创建和删除均拒绝，原所有者可读；同一查询返回需要的 SD 缓冲长度和有效描述符。五种打开处分、双向 share 拒绝且不截断、待删打开拒绝、撤销后恢复、DeleteOnClose 及旧句柄保活、86 个小缓冲批次的冻结目录视图、关闭文件句柄后映射写入可见均通过。首版临时几何探针两个框架均收到 Win32 50，尚需分开记录原生路径下具体查询，不能把其他子项的成功替代几何通过。
- 两个 Windows 框架的稳定夹具在独立 NTFS backing 上触发真实屏障失败，观察到挂载端显式同步失败，再成功重试。WinFsp 发出 `STABLE_BARRIER file DataAndMetadata` 和 `STABLE_BARRIER volume DataAndMetadata`，Dokan 发出文件范围；均另起进程独立重读对应快照并确认退役。探针没有把清理当同步。 WinFsp 应用端返回 1117；Dokan 返回 50。固定 Dokan [DispatchFlush](https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/flush.c#L39-L51) 将本 shim 返回的非成功状态统一为 `STATUS_NOT_SUPPORTED`（不是静默成功），因此不能声称 Dokan 保留了 backing 的具体错误码。
- [临时 Windows Adapter 检查](<../../../target/ufs-native-lab/windows-adapter-edge-evidence.txt>)通过 packed disposition、WinFsp Overwrite 失败及不变的旧数据、资源耗尽在 Create 前拒绝、空 EOF 和零长读；Dokan 在 Cleanup 后拒绝前台写但仍允许已授权的 paging、KeepEof 与 Append+KeepEof、撤销删除、关闭后拒绝旧 Context 和成功重新打开。停机后新 paging 不准入。这些测试没有原生驱动调用，补充但不替代来宾证据，源中的临时测试已移除。
- 更新后的 Rust 1.96 [复验日志](<../../../target/ufs-native-lab/msrv-validation-final.txt>)通过无平台、WinFsp-only、Dokan-only、双选构建与轻量常驻测试、Linux GNU 目标交叉检查。忽略的真挂载入口不计入该日志中的单元通过数。

### 第 3 轮 · Linux 原生边界补验

- [Linux 边界串口](<../../../target/ufs-native-lab/linux-edges-05.serial.log>)：同一 Alpine 3.23.8 / Linux 6.18.60-0-virt / musl 构建，8 线程 CreateNew 只有一个赢家；unlink 后旧打开继续读、同名新 inode 独立；RENAME_NOREPLACE、非空目录、类型错误、缺父路径返回预期 errno；稀疏定位写、EOF、配额拒绝保持旧长度、mtime 和 futimens 可见；hard link、EXCHANGE、WHITEOUT、FIFO、xattr 被拒绝且无残留；外部 detach 后返回 Disconnected，同一 Mount 重绑并读回数据，最终正常卸载。
- 同一串口记录 `FUSE_DIRECTORY_DOTS_SNAPSHOT_COOKIE_REPLAY_FOREIGN_COOKIE_AND_RETRY_OK`：用 128 字节 getdents64 跨页读旧视图，改名后旧视图和重放 cookie 保持原结果，新视图见新名称，异视图 cookie 与不足以装首项的缓冲均报 EINVAL。4095 字节 RW 请求上界低于内核最小写入，真实 INIT 在 Start 阶段以 EINVAL 拒绝且无残留；耗尽 live_refs 时原生 create 在修改前拒绝，释放目录后重试成功；view 和 native buffer 分别耗尽时报 ENOMEM，而不是 EOF。最终 `FUSE_EDGE_RESULT 0`。
- 同一串口还记录 `PORTABLE_NAMES_PRESERVE_CASE_AND_NORMALIZATION_BAD_SEED_AND_PROJECTION_REJECT_OK`：大小写及组合/预组合 Unicode 文件各有不同内容，无效编码、设备名、保留字符、末尾点/空格和超 UTF-8 上限均拒绝，未多建文件；待导入的非法名称在临时下游 init 中拒绝，故障夹具返回超出协商上限的名称时原生 getdents64 报 EIO，而非隐藏坏项。
- [临时 FUSE 表验证](<../../../target/ufs-native-lab/linux-fuse-protocol-01.serial.log>) 在相同 musl 来宾中直接检验对调 release/forget、批量计数、fh 不复用、在途对象保活和遗失终止事件时断连清表，`FUSE_PROTOCOL_RESULT 0`。此项是协议表验证，不是引擎实际注入丢包。
- 同一实机追加卷取整：非法 4097 分配单元及越界引用预算在 `new` 拒绝；statvfs 对下游 `(12289, 8193, 4097)` 字节给出 `(3, 2, 1)` 块，块与片段均 4096，倒置容量报 EIO。把引用预算设到刚好只容纳根和已打开目录时，普通 `readdir` 仍枚举四条（含点项），而普通名字查找报 ENOMEM，证明前者不增加 lookup。

### Windows 运行时与几何补验

- [五种环境记录](<../../../target/ufs-native-lab/windows-guest/windows-fixed-02.serial.txt#L147-L161>) 到达 `WINDOWS_MATRIX_DONE`。Dokan-only、双装首选 WinFsp、真实 WinFsp DLL/驱动版本不匹配时选择 Dokan、WinFsp-only、两者均无（Prepare NoCandidate），使用同一双选程序（SHA-256 `193315ef0532b6f206e5c463174f5f86295b9c599402449ae54ec847b6f88ea9`）；每次目标都回收。阶段 11–13 另有两个单候选的 RW/rebind 与稳定屏障；阶段 14 独立重开 backing，不替代几何查询。
- [阶段 21 对照](<../../../target/ufs-native-lab/windows-guest/windows-clean-edge-01.serial.txt#L15-L46>)：两个旧二进制对 GetDiskFreeSpaceW/GetDiskFreeSpaceExW 都返回 Win32 50，临时诊断捕获 `0x00800021` 中未识别的 `FILE_OPEN_FOR_FREE_SPACE_QUERY`。纳入标准 hint 后，两端都报告 8 扇区/单位、512 字节/扇区、16384 单位总量、67108864 字节总容量、卷标 `ufs native test`，且没有改变访问授权。Dokan 原生名称上限为 255；[同次 WinFsp](<../../../target/ufs-native-lab/windows-guest/windows-clean-edge-01.serial.txt#L58-L98>) 返回 510，因此不能算 WinFsp 几何通过。两端其余端到端检查均通过：可写下游 RO 的五种变更拒绝、真实不支持流/链接且数据未改、两个实例同时挂载、其中一个正常停止/重绑/Drop 时另一个仍读写、所有目标已退役。
- WinFsp 官方头文件把字段描述为 bytes，但固定驱动 [volinfo.c](https://github.com/winfsp/winfsp/blob/ddca7bd5481857a65ba552f643b8776fd070836f/src/sys/volinfo.c#L106) 直接返回这个值，[file.c](https://github.com/winfsp/winfsp/blob/ddca7bd5481857a65ba552f643b8776fd070836f/src/sys/file.c#L2631) 比较 UTF-16 字节长度时才乘 `sizeof(WCHAR)`。这里按 UTF-16 code units 配置 255，shim 仍严格检查每个名字的 UTF-8 字节数。另拆分目录回复 buffer 的字节和条目计量。
- [阶段 31 WinFsp 对照](<../../../target/ufs-native-lab/windows-guest/windows-closeout-01.serial.txt#L29-L76>)：同一已安装 2.1.25156.ddca7bd 来宾，旧单位版得到 `(8, 512, 510)`，旧会计版在 `single-native-item` 的原生枚举报 1450；更新版（edge SHA-256 `d6061cdc4ba4b4af4bc8e5b5aea9582d384cbf34df058be066c31c1fab495f79`）得到 `(8, 512, 255)`，能创建/读取/删除 255 字节 ASCII 及 255 字节多字节名，拒绝 256 字节名字，一条目预算成功枚举。真实 WinFsp 另通过原生 pattern、目录重复审批/撤销/阻止新增及祖先移动/提交、8 线程 CreateNew 唯一赢家和 Serial 下游写入峰值 1；WinFsp-only 共享 RW/rebind 与 RO 都通过，三个目标退役。
- [阶段 31 选型及反例](<../../../target/ufs-native-lab/windows-guest/windows-closeout-01.serial.txt#L77-L108>)：当前最终双选产物（SHA-256 `6894f68b544f0d2e01ce325685ad8acc44df8c48f56f27bb048ebbeb4e560946`）在 neither、WinFsp-only、dual、真实版本不匹配四种环境通过。在同一来宾移除 WinFsp 后，Dokan-only 已选择 Dokan、启动并确认退役，但 RO 读/属性/枚举之一报 Win32 1；故本轮主矩阵没有 `WINDOWS_CLOSEOUT_PASS`，不以 QEMU 退出 0 代替。阶段 21 与 11 的独立 Dokan 正向仍有效；当前最终 Dokan 重验改用新的无驱动来宾先装 Dokan，不预设原因。
- [阶段 32 新装 Dokan-only](<../../../target/ufs-native-lab/windows-guest/windows-dokan-first-01.serial.txt#L11-L49>)：WinFsp 从未安装，最终同一双选产物加独立标记 probe 均完成 RO、选中 Dokan 并退役（`T:/`、`U:/`），补齐当前双选产物五种选型。最终 `platform-dokan` 单选共享 RW 走完首次目录/文件/rename/append/flush/EOF/枚举以及 `unmount → wait → bind → mount`，但之后首次 `fs::read(&renamed)` 返回 Win32 1（落在共享用例第 82 行），退役目标无残留。故阶段 31 的 Win32 1 不能仅归因于卸载 WinFsp；当前重绑主路不通过，WP07 保持未完成，要查原生卷/路径与回调。
- [独立重绑复现](<../../../target/ufs-native-lab/windows-guest/disposable-rebind-04.serial.log#L1-L121>)：在该测试盘的独立写时复制层、交互会话 1 上重复运行同一 `platform-dokan` 常驻共享用例 8 次，5 次在重绑后读报 Win32 1、3 次通过，8 次均退役。说明故障可重复但非必发，不是选型不正确。其后的诊断子程序因 PowerShell 空 `ArgumentList` 没启动，该轮不提供 open/read 分解；修正 runner 后继续验证，不调整宿主驱动。
- [打开与读取分解](<../../../target/ufs-native-lab/windows-guest/disposable-rebind-05.serial.log#L129-L152>)：原盘符经 `wait` 消失，换另一盘符也可失败，新的设备 GUID 与旧实例不同。`File::open` 返回成功但 `GetFileInformationByHandle` 报 87，读报 1；独立重开（同一新设备）随即成功。固定 Dokan [原生 create](https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/sys/create.c#L446-L474) 确实在 `HasEventWait` 前返回成功而不建立 CCB；[第一次 worker wait 才置位](https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/sys/fscontrol.c#L523-L545)，[读侧检查 CCB](https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/sys/read.c#L101-L105)。[Dokan 所有者](<../../../src/platform/dokan/owner.rs#L242-L284>)现在不以 `Mounted` 为就绪，原有应用 gate 保持关闭，发非变更根目录 open 并等待本实例确实进入 create 或 volume 回调；只有见到该回调才放行并返回。无回调按启动失败处置，不以固定睡眠、重放用户请求或切换后端替代就绪。
- [Dokan 就绪修复红绿对照](<../../../target/ufs-native-lab/windows-guest/disposable-readiness-07.serial.log#L1-L230>)：同一个离线 Windows Server 2019 17763 x64/Dokan 2.3.0.1000 来宾、同一盘符 V:，共享常驻 RW 用例旧版 3/8 次失败（重绑后 Win32 1），修复版 0/14 次失败，所有目标经退役检查。两版 SHA-256 分别为 `11b3bfacada167a2a4e6792faa7011357090f5835c7f9c7350bbcaf0dc6101f4` 与 `15eaacc31cec7ec1a1ce9e0160ad2cae4fe34f9cf7e01d1b841a677b409f322a`。修复版用同一单选用例另外在 NTFS 空目录挂载/重绑，检查未残留 reparse point 或子项。
- [修复后 Dokan 扩展实跑](<../../../target/ufs-native-lab/windows-guest/disposable-readiness-07.serial.log#L231-L267>)：8 扇区/单位、512 B/扇区、255 B UTF-8 名称边界（ASCII 和多字节）、标签和动态总量；第二主体属性写拒绝、SD 无变更的 ACL 写拒绝（87）、共享/两段删除、86 批目录分页、映射、并行实例、pattern 和 Serial 峰值 1。把先前 Drop 后重用的盘符改为未用的 R:，一条目预算通过。文件屏障实际失败（50）并重试成功。该轮独立重开进程的参数传成 `file` 而非 `file:DataAndMetadata`，没完成重开验证；不能以屏障成功替代。
- [WinFsp ACL 红样本](<../../../target/ufs-native-lab/windows-guest/disposable-readiness-07.serial.log#L316-L353>)：原生 `SetFileSecurityW` 对固定私有 SD 的修改尝试返回成功，虽然 v1 不提供 ACL 写。固定包装默认拒绝为 `STATUS_INVALID_DEVICE_REQUEST`，固定 [WinFsp DLL](https://github.com/winfsp/winfsp/blob/ddca7bd5481857a65ba552f643b8776fd070836f/src/dll/fsop.c#L1460-L1470) 将实现返回的 NTSTATUS 传回；[shim 回调](<../../../src/platform/winfsp/context.rs#L241-L247>)改用已有 `FsError::Unsupported → STATUS_NOT_SUPPORTED`。仍不宣传持久 ACL、不改变谁有权限、不调用下游。下文的同一原生写入绿样本证实拒绝且 SD 字节未变。
- [Windows 临时回译检查](<../../../target/ufs-native-lab/windows-translation-evidence.txt#L20-L28>)：Windows x64 双 feature 在未改宿主驱动的独立临时源副本，调用固定 2.1 MSI 原生用户态目录编码 helper，验证 WinFsp 不存在的合法 marker 后严格续读、坏 UTF-16/无效点 marker 拒绝、首项放不下的错误与后项重试；另注入 Dokan fill 回调失败，明确不是 EOF、下次可重扫、Close 后额度回收；共同 Windows 容量回译拒绝错误大小顺序与超 `i64::MAX`。这些不是内核挂载：WinFsp 使用验证过的 helper（SHA-256 `08d7389b8d030770a4de108a60a86047d5cdd00b9ecafc6dd66e957bc51c2437`），Dokan fill 由探针控制。固定 Dokan [安全回调默认实现](https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/security.c#L183-L216) 在未注册写 ACL 时回拒绝，而不是无操作成功。
- [双端最终实机矩阵](<../../../target/ufs-native-lab/windows-guest/disposable-readiness-08.serial.log#L1-L216>)：Windows Server 2019 17763 x64、QEMU TCG 无网络，双选独立下游 `probe-ready.exe` SHA-256 `e4c85565f54bdbb56335c9a6f71ea657ecc7d0e05e5145323618553090ba72d6`（[实际 PE import](<../../../target/ufs-native-lab/windows-guest/readiness-final-imports.txt>)不含框架 DLL）。Dokan 单选同盘符 RW/rebind 5/5、NTFS 目录 RW/rebind，WinFsp 单选 RW/rebind；二者的扩展、RO 和 pattern/并发/删除序列均退出 0，目标均退役。原生 `SetFileSecurityW` 在最终 WinFsp 版返回 50、Dokan 返回 87，再读 SD 字节完全相同。
- 同一最终快照的稳定档：Dokan 文件同步实际失败 50、重试完成 `file DataAndMetadata`；WinFsp 失败 1117、重试完成 `file DataAndMetadata` 与 `volume DataAndMetadata`。传对应 `scope:level` 序列另起进程从 NTFS backing 独立打开，二者均打印 `STABLE_INDEPENDENT_REOPEN_OK` 并确认 `W:/` 已退役。`READY_NATIVE_MATRIX_COMPLETE Issues=`，但其 WinFsp-only 和 neither 时 Dokan MSI 卸载返回 3010、服务 `STOP_PENDING`（DLL/SYS 已无）；服务真正不存在的判断另用重启控制，不混同无加载 DLL与无驻留驱动。
- [重启后的实际无驱动对照](<../../../target/ufs-native-lab/windows-guest/disposable-clean-boot-09.serial.log#L1-L39>)：同一 SHA-256 `e4c85565f54bdbb56335c9a6f71ea657ecc7d0e05e5145323618553090ba72d6`；重启消除 3010 的待停状态，确认两框架 DLL/SYS 文件均不存在，两个驱动服务的注册项均无且 `sc.exe query` 都返回 1060，运行在 Prepare 报 `NoCandidate`，无目标。然后只安装固定 WinFsp 2.1.25156.ddca7bd，Dokan DLL/SYS/服务仍无；同一双选产物完成 RO 并退役，独立 WinFsp 单选 RW/rebind 也通过。与上一轮的全新 Dokan-only、双装、真实 WinFsp 2.2 DLL/2.1 驱动不匹配三个案例组成最终五环境矩阵。

### A01–A11 当前证据账本

| 验收 | 当前判定 | 证据与仍需区分的边界 |
| --- | --- | --- |
| A01 | 通过 | [公开消费测试](<../../../tests/public_contract.rs>)、无 feature 依赖树、无候选 Prepare 和独立 Cargo 下游；十二方法，不暴露原生类型或选择器。 |
| A02 | 通过 | 初始化一次、坏配置/缺能力启动前拒绝，冻结配置跨重绑；Linux 4096 分配单位和取整/倒置拒绝及 FUSE 写入下限；两 Windows 框架原生 8×512 单位、255 ASCII/多字节名上限、卷标和动态容量；坏数据/溢出回译用临时 ABI 检查。可写下游 RO 在三端实跑。 |
| A03 | 通过 | [阶段注入](<../../../target/ufs-native-lab/stage-evidence.txt>)覆盖状态、拒绝停止重试和锁定；Linux 真占用、覆盖、abort/detach 与重绑；Windows 真 bind/start、未启动解绑、占用无回退及独立实例退役。Dokan 实机红绿（旧 3/8 失败、新 14/14 通过）补齐同对象同盘符重绑，另有 NTFS 目录重绑与退役。 |
| A04 | 通过 | [会话注入](<../../../target/ufs-native-lab/dispatch-evidence.txt>)覆盖 Serial/Auto、在途/管理准入、独立额度归还和无重放；Linux 真 create 的 lookup/fh 预留、独立 view/native 资源拒绝；Windows Adapter 注入了创建前的预留失败。 |
| A05 | 通过 | Linux Owner/mode、精确大小写和规范形、非法名字/坏投影；两 Windows 框架原生所有者和隔离第二主体（读/写/属性/目录/删除/SD），匹配 SD 尺寸和有效性，两端 255 字节 ASCII/多字节名成功、256 拒绝，Dokan token 缺失分支按源代码核对为拒绝，不使用服务主体替换。 |
| A06 | 通过 | Linux 真 CreateNew/NoReplace、类型与 unlink/新 inode，Windows 五种处分、审批/撤销、DeletePending、映射与 Close；注入补证 WinFsp 覆盖失败/Dokan Context 复用、KeepEof 与停机。 |
| A07 | 通过 | Linux 稀疏/EOF/配额/时间等与 Windows 写/刷新/EOF；会话及回译覆盖 KeepEof 与失败无重放。真实稳定屏障失败、重试、独立重开覆盖三端；Linux 追加重启后重开。Dokan 文件、WinFsp 文件与卷、FUSE 文件（Data/DataAndMetadata）与目录分别核对。 |
| A08 | 通过 | Linux raw getdents64 小缓冲/异视图 cookie/点项、不增加 lookup；Windows 真 86 批次冻结视图，两框架一条目预算及原生 pattern；未知合法 WinFsp marker、首项放不下与提前 fill 拒绝在原生 helper/翻译 seam（非内核丢包）通过。 |
| A09 | 通过 | 三端单选、固定依赖和 MSRV、[最终双选 PE](<../../../target/ufs-native-lab/windows-guest/readiness-final-imports.txt>)无原生框架 DLL 静态导入。同一独立产物完成仅 Dokan、仅 WinFsp、双装、均无及真实版本不匹配；其中均无和仅 WinFsp 有重启后 DLL/SYS/服务缺席的直接证据。 |
| A10 | 通过 | FUSE errno、WinFsp EOF、Dokan collision/share，真实同步错误及不支持的链接/流/扩展拒绝。两端原生 ACL 写均明确失败且 SD 未改；控制 seam 证实不确定提交后不重播、不允许新变更；未把 FUSE 协议表 seam 当作实际内核丢包。 |
| A11 | 通过 | [共享测试下游](<../../../tests/native_mount.rs>)真实走完三端 RW/rebind/退役，另有三端 RO 和专属检查；独立 Cargo 下游重跑 Windows 选型及三端真实同步。公开[接入与验证说明](<../../../README.md>)含工具链、features、控制与错误；最终快照、失败重试、退役和预算见本页。 |

### 交付复核：快照、命令和预算

- 规划提交 `8ba77b3` 之上的未提交工作树，源快照 SHA-256 `1a99ce5a1349481f493e94537613773edfcba8babdff51b1f55b4c5cdd7ac7b3`。口径：51 个文件（`Cargo.toml`、`Cargo.lock`、`src/**/*.rs`、`tests/**/*.rs`），路径统一 `/`、按路径排序，逐文件哈希 `路径 + NUL + LF 规范化内容（含末尾换行）+ NUL`。MSRV `rustc 1.96.0 (ac68faa20)`；实机测试产物由 Rust 1.100.0 构建，Linux musl 和 Windows x86_64 MSVC 分开。
- [Rust 1.96 回归](<../../../target/ufs-native-lab/readiness-toolchain-04.txt>)：`cargo +1.96.0 test --locked --offline --no-default-features --all-targets`，分别再加 `platform-winfsp`、`platform-dokan` 及两者；Linux `cargo +1.96.0 check --locked --offline --no-default-features --features platform-fuser --target x86_64-unknown-linux-gnu --all-targets`。`cargo fmt --all -- --check` 和 `git diff --check` 通过。五个相应组合的 Clippy（`--all-targets`）与 rustdoc（`--no-deps`）均通过；Windows 的 Linux 交叉检查复用实际 GNU sysroot，Clippy 和 rustdoc 分别设置 sysroot；不把普通 warning 当作错误，也不把交叉编译当作驱动验收。
- 常驻有效 Rust 行：`P=7045, T=1267`，`T/(P+T)=15.24%`。按计划扣空行、注释，混合文件仅把 `cfg(test)` 专用区段计入 `T`，包含所有 `tests` 夹具和支持代码。略高于 15% 理想值，低于 30% 硬上限。常驻范围为公开消费、共享生命周期、Windows 标准 volume-query flag、三端共用一次真 RW/rebind。临时故障和原生探针仅在本地忽略目录，未进入产品/常驻预算；关键输出写入本页，完整本地原始日志由对应链接保留。
- 运行共享主路时只给 `UFS_TEST_MOUNT` 指向隔离空目录或未用盘符，再执行 `cargo test --locked --no-default-features --features <feature> --test native_mount -- --ignored --nocapture --test-threads=1`。Windows 同一双选产物在无网络 Server 2019 来宾运行。Linux 实机记录覆盖可见覆盖挂载和外部 abort/detach；固定 fuser 首次 `SessionUnmounter` 仍有原生路径回退，不能据此声称已覆盖并发替换路径的所有竞态。同步覆盖是实际调用成功/错误和独立重开，不声称断电测试。
