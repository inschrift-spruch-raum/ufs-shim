# Windows Projected File System（ProjFS）对 ufs-shim Windows 后端的适配性

> 调研日期：2026-12-26。范围是 Windows ProjFS 的微软公开契约，以及它与当前 ufs-shim `Filesystem`/Windows `NativeOwner` 的适配性。本文不启用 Windows 可选组件、不调用 ProjFS 原生 API，也不改产品清单或源码。
> **事实**由微软 Learn、Microsoft Windows SDK header 或微软维护的 sample 直接支持；**判断/建议**是本文基于这些事实与项目接口作出的推论。

## 0. 结论摘要

**ProjFS 不适合作为当前 ufs-shim WinFsp/Dokan 的等价替代后端。** ProjFS 是用户态 provider 把 backing store 的层级内容投影到一个目录；底层文件系统在该目录中保存 placeholder、缓存的文件数据和本地修改。它提供枚举、缺失项 placeholder 创建、数据 hydration 等回调，而不是把每次应用的 open/read/write/create/delete/rename/flush 请求完整转发给 provider。[P1][P3][P5][P8][P9][P10][H] Heddle 与 fsk 确实实现了 ProjFS provider；Heddle 还用 close notification 与本地文件回读做受限写回桥接，见第 6 节。[R1][R3]

对 ufs-shim 而言，目录枚举和关闭实例的生命周期有可复用部分；读取仅能映射到“填充尚未本地化的文件数据”。ProjFS 没有逐次写回 callback；provider 可以自行在通知后读回本地文件并提交，例如 Heddle，但这会形成 close-time whole-file reconciliation，而非 UFS 的逐请求 offset write。原子 namespace edit、稳定授权与调用者身份、后端同步屏障、卷几何/容量等核心合同仍没有等价的 ProjFS 请求/卷接口。两个先例证明可做特定产品桥接，不证明与现有完整文件系统语义等价。[U1][U2][U3][U4][P5][P7][P11][P12][H][R1][R5][R6]

**root 定位：** ProjFS 的实例挂在一个被标记的目录下，不是将该目录替换成一整个卷或独占接管其 mount point。该目录本身可以是选定的 UFS 路径；微软指南没有要求必须再创建一个与目标分离的额外“容器目录”。但该路径必须是目录并被标记为 virtualization root，实例和普通本地文件系统共用该目录树；它不能等同于 WinFsp/Dokan 将文件系统挂到盘符或目录的完整卷语义。[P3][P4][H][S][U1]

## 1. 支持平台与启用条件

| 项目 | 一手来源所能确认的内容 | 边界 |
|---|---|---|
| Windows 客户端 | ProjFS API 的 Minimum supported client 是 **Windows 10 version 1809，desktop apps only**。[P4][P5] Microsoft RegFS sample 写明 Client：Windows 10 version 1809 or newer。[S] | 这是 API 最低版本与 sample 所列运行要求；没有据此推导每个 Windows SKU/发行映像都预装或默认启用该组件。 |
| Windows Server | API reference 的 Minimum supported server 只写 **Windows Server [desktop apps only]**；RegFS sample 的 server requirement 写 **Windows Server 2019**，sample 的启用说明称 Windows Server 2019 及后续版本提供该可选组件。[P4][P5][S] | Learn API 表没有在该栏给出服务器版本号；按特定 Server SKU、Core/容器映像或按需功能源的可用性，仍须目标环境核验。 |
| 应用模型 | Windows SDK header 将接口置于 `WINAPI_PARTITION_DESKTOP`，并受 `_WIN32_WINNT >= _WIN32_WINNT_WIN10_RS5` 条件编译。[H] | 不能把它描述成 UWP 可用的通用应用 API。 |
| 安装/启用 | ProjFS 随 Windows 以 **Optional Component** 提供；provider 使用前必须启用。Learn 示例要求提升权限的 PowerShell，命令为 `Enable-WindowsOptionalFeature -Online -FeatureName Client-ProjFS -NoRestart`；若结果 `RestartNeeded: True`，重启。[P2][S] | 本研究没有执行该命令；产品部署还要处理管理员权限、组件源与重启。可选组件未启用时，不应把 API DLL/服务存在等同为功能已就绪。 |
| SDK / 链接 | `PrjStartVirtualizing` 的 API reference 指定 header `projectedfslib.h`、library `ProjectedFSLib.lib`；微软 SDK header 声明 user-mode ProjFS API。[P4][H] | 这只确认开发期接口，不证明目标系统上可用或已启用。 |

微软一手资料没有提供完整的按 SKU、edition、Server Core、镜像组件源分类的部署矩阵。若产品需要精确 Windows 支持清单，应以目标 Windows 构建中 `Client-ProjFS` 的实际可用性单独验证；目前不能从 API 的最低版本字段补全该矩阵。[P2][P4][S]

## 2. Provider 与 virtualization root 模型

### 2.1 root 是目录投影，不是完整 volume mount

- **事实：** provider 是维护 backing store 的 user-mode application；它实现 callbacks 并通过 ProjFS API 把层级数据投影进文件系统。backing store 可以在本机，也可以远端。[P1][P3]
- **事实：** virtualization root 是 provider 选择的目录；其后代属于 virtualization instance。Microsoft SDK header 说 provider 选择该目录并管理其中所有文件；一个 root 不能成为另一个 virtualization root 的后代。[P3][H]
- **事实：** 官方 lifecycle 例子先用 `CreateDirectoryW` 建普通目录，再以 `PrjMarkDirectoryAsPlaceholder(root, NULL, ..., &instanceId)` 把 root 标为 virtualization root；`PrjStartVirtualizing` 要求该 root 已先这样标记。`PrjMarkDirectoryAsPlaceholder` 的 API 说明目标必须是 directory。[P3][P4][P16][H]
- **事实：** 初始目录枚举会把 provider 返回的项与 root 下已经存在于 local file system 的项合并。打开和读取会令项目在本地形成 placeholder/已 hydration 的缓存；由用户在本地创建的文件也存在于该树中。[P8][P10]

**推论：**已有的 UFS 目录路径可以被选作 ProjFS root（满足目录、标记和管理前提）；微软资料没有要求另建一个“容器再在容器里挂目标”。但 ProjFS 不会把这个路径变成自有 volume：它在该路径下与承载目录的本地文件系统协作。若目标语义是把 `C:`、盘符或挂载点整体交给 UFS 文件系统实现，则 ProjFS 的 root 模型不等价。当前 WinFsp/Dokan adapter 的接口围绕完整 native mount target 与 volume 运行。[U1][U2][U5][P3][P8][H]

### 2.2 创建、启动、回调和停机

1. **创建 root：**创建目录，产生 instance GUID，再调用 `PrjMarkDirectoryAsPlaceholder`；root 可以在同一 virtualization instance 停止后再次启动，不需每次重建。[P3][H]
2. **启动：**填充 `PRJ_CALLBACKS`，调用 `PrjStartVirtualizing(rootPath, callbacks, instanceContext, options, &context)`。成功返回 opaque virtualization context，后续 API 使用该句柄。[P4][H]
3. **必需 callback：**`StartDirectoryEnumerationCallback`、`EndDirectoryEnumerationCallback`、`GetDirectoryEnumerationCallback`、`GetPlaceholderInfoCallback`、`GetFileDataCallback`。可选的是 `QueryFileNameCallback`、`NotificationCallback`、`CancelCommandCallback`。[P5][H]
4. **可选 callback 的默认后果：**没有 `QueryFileNameCallback` 时 ProjFS 可以通过 directory enumeration callbacks 判断 provider store 中路径是否存在；没有 notification callback 就不收通知；没有 cancel callback 时其它 callbacks 都不可取消，provider 将同步处理。[P5][P13]
5. **回调线程：**ProjFS 通过 kernel-to-user library 消息与 provider worker threads 调用回调。`PoolThreadCount` 控制 provider 希望创建的线程数，`ConcurrentThreadCount` 指最大并发回调数；值为 0/未给 options 时，Learn 说明并发数取逻辑处理器数、pool 数取并发数的两倍。全部 worker 忙时，触发 callback 的应用 I/O 会等到 worker 可用。[P6][P13]
6. **异步/取消：**callback 可返回 `HRESULT_FROM_WIN32(ERROR_IO_PENDING)`，之后以保存的 `CommandId` 调 `PrjCompleteCommand`；使用异步时应支持 `CancelCommandCallback`。取消通知可能与原 callback 并发，provider 需要协调；没实现 cancel callback 则 callbacks 不可取消。[P7][P13][H]
7. **停机：**`PrjStopVirtualizing(context)` 停止实例。Learn lifecycle 明确指出该调用返回前，ProjFS 仍可能继续调用 provider callbacks；调用返回并处理完在途调用后才可销毁 callback state、instance context 和 backing resources。[P3][H]

**推论：**UFS 的控制面可将 start/stop 映射为 ProjFS instance 的启停，owner 持有 context 并在 stop 完成后回收；不能在“stop 已发出”时立即 Drop callback 上下文。将 `DispatchPolicy::Serial` 映射为 `ConcurrentThreadCount=1` 是自然方案，但还须把 notification、cancel 以及自有 worker 任务纳入同一串行/排空证明。[U1][U2][P6][P13]

## 3. 回调究竟做什么

### 3.1 目录枚举：对接点较好，但也是与本地项合并的投影

ProjFS 为每次目录枚举先调用 start，零次或多次调用 get，最后调用 end。以 `enumerationId` 关联一次枚举；同一目录可以并行存在多个 enumeration。provider 要返回按 ProjFS filename collation 排序的条目，遇到 `PrjFillDirEntryBuffer` 的 `ERROR_INSUFFICIENT_BUFFER` 要记住尚未成功装入的条目，下次继续；restart flag 要重置进度与 pattern。ProjFS 再把 provider 项与本地文件系统项合并。[P8][H]

UFS `begin_scan/read_dir` 也表达打开目录的稳定 view、分页 cursor、真实 EOF 和资源预算。因此可以把 UFS `DirScan` 存在 enumeration table 中，以 `enumerationId` 保存 cursor，并将 UFS 项投影到 `PRJ_FILE_BASIC_INFO`/entry buffer。**这是局部 fit，不是无损同义：**ProjFS 还会合并本地占位符、dirty/full 文件与用户新建项；它的 restart、pattern、buffer-full 语义必须映射到 UFS view，不能当成单纯把 UFS 页原样复制。[U3][U1][P8][P10]

### 3.2 Placeholder 与 file data：首次/缺失数据召回

- 当路径一部分尚未在本地磁盘存在时，ProjFS 为每个缺失路径组件调用 `GetPlaceholderInfoCallback`；provider查 backing store，填 `PRJ_PLACEHOLDER_INFO`，调用 `PrjWritePlaceholderInfo`。metadata 的基本字段包括类型、大小、时间和 attributes；`PRJ_PLACEHOLDER_INFO` 还定义 EA、安全描述符与 stream 信息字段。[P18][P9][H]
- 当系统需要让 virtualized file 具备内容（例如读文件）时，ProjFS 调 `GetFileDataCallback`；provider 调 `PrjWriteFileData(context, DataStreamId, buffer, byteOffset, length)` 把数据写入本地文件。回调必须在成功完成前提供完整请求范围；可分多次写入，也可多提供数据覆盖请求范围。[P9][P17]
- `PrjWriteFileData` 使用用户的 `FILE_OBJECT` 写本地文件。非缓存 I/O 可能需要 provider 提供对齐 buffer 和对齐 offset/length；官方建议用 `PrjAllocateAlignedBuffer`，并可用 `PrjGetVirtualizationInstanceInfo` 取得 write alignment。[P17][P9]
- 本地状态有 virtual、placeholder、hydrated placeholder、dirty placeholder、full、tombstone。文件被内容修改后会成为 full file；placeholder 下创建/删除子项会使目录 dirty。用户本地删除的项目会以 tombstone 隐藏 backing store 中同名的 virtual 项。[P10]
- placeholder 的 `VersionInfo` 可携带 provider/content ID；provider 可用 `PrjUpdateFileIfNeeded` / `PrjDeleteFile` 维护由 backing store 版本变化产生的本地 view。[P14][H]

**推论：**UFS 的 `Filesystem::read(handle, offset, out)` 可以作为 `GetFileDataCallback` 的上游数据来源，但语义是把冷/未 hydration 文件的字节填入底层本地文件系统，不是每次应用 read 都到 UFS。文件 hydration 后，ProjFS 使用本地缓存；所以它不能等同 UFS 当前 WinFsp/Dokan adapter 的逐请求 `read` 派发。[U3][U2][P9][P10][H]

**写入方向的关键缺口：**`PRJ_CALLBACKS` 没有逐次 `WriteFileData` / `SetAttrs` / `Open` / `Create` / `Flush` callback。`GetFileDataCallback` 是 provider 向 ProjFS 提供文件内容的召回方向；它不是应用写入通知或将写入数据送回 backing store。ProjFS 的本地 full/dirty 状态说明本地文件可能已修改，但 API 不会自动调用 UFS `Filesystem::write` 或 `set_attrs`。provider 可自行加上通知驱动的回读与提交；Heddle 是一个实例，fsk 的 Windows adapter 则只把通知作为 opt-in raw event 交给 backend。[P5][P9][P10][H][U3][R1][R5][R6]

## 4. 修改、删除、改名与 notification 边界

ProjFS notification callback 是可选项，且只收到启动 options/mappings 或之后为项目设置的 notification mask 所选择的类型。Microsoft SDK/Learn 列出的类型包括：`FILE_OPENED`、`NEW_FILE_CREATED`、`FILE_OVERWRITTEN`、`PRE_DELETE`、`PRE_RENAME`、`PRE_SET_HARDLINK`、`FILE_RENAMED`、`HARDLINK_CREATED`、handle close（未修改/已修改/已删除）和 placeholder `PRE_CONVERT_TO_FULL`。[P11][P12][P6][H]

- **预操作：**`PRE_DELETE`、`PRE_RENAME`、`PRE_SET_HARDLINK` 和 `FILE_PRE_CONVERT_TO_FULL` 在相应操作前发生；返回错误可以否决该操作。[P11][P12]
- **后操作：**create、rename、overwrite、handle closed modified/deleted 等类型在相应操作已完成后通知。Learn 还明确 `FILE_OPENED` 虽属操作后通知，provider 仍可返回错误从而取消 open。[P11]
- **通知选择：**启动时可按 root/subtree 配 mask；callback 对特定创建/改名可更新后续 notification mask。未注册/被 suppress 的变化不会自动完整呈现给 provider。[P11][P12][H]
- **业务写回责任：**从 placeholder 变 full 和 handle-close-modified 通知可让 provider 发现本地写入；provider 必须自行定义读取本地 full file、校验冲突、提交 backing store、更新版本/placeholder 等逻辑。ProjFS 不提供写入 payload callback，也不承诺自动把 dirty cache 回写到 backing store。Heddle 在 handle close 后回读整份 NTFS 文件并提交；这是 provider 自己实现的 reconciliation。[P9][P10][P11][H][R1]

**与 UFS namespace/delete 合同的区别（推论）：**UFS 下游 `edit_namespace` 是带绑定前置条件的原子 Create/Remove/Rename，`prepare_unlink` 绑定已授权 open，并要求在 native cleanup 信号确认时一次性 publish。ProjFS 的 pre/post notifications 可用于拒绝某些本地操作、观察其结果，但它们不是可直接把 `NamespaceEdit` 交给下游并收回原子 commit 结果的请求回调；通知是 opt-in，路径/实例信息与 UFS `LinkId` / `PreparedUnlink` 也不是同一类型。若实现通知驱动的桥，必须另外设计本地状态对账、并发 rename/delete、通知丢失/抑制和提交失败后的恢复；不能直接宣称满足当前两阶段删除及原子 namespace 语义。[U3][U4][U1][P7][P11][P12][H]

## 5. 与现有 ufs-shim Windows contract 的 fit / gap

| 当前 UFS 责任 | ProjFS 一手事实 | 评估（推论） |
|---|---|---|
| `Mount::bind(Path)`、`mount`、`unmount`、`wait` 管理完整 native mount；WinFsp/Dokan 以盘符或目录 mount point 表达目标。[U1][U2][U5] | ProjFS 以现有目录作为 virtualization root；start/stop 管理该目录下的 provider instance。[P3][P4][H] | **Gap：**生命周期 owner 可适配；mount-kind 不同。ProjFS 是叠加在宿主卷目录上的虚拟 namespace provider，不是完整 volume adapter。若产品只想投影到现有目录，可作为不同产品模式/不同合同，不宜放进自动 WinFsp→Dokan 的同义后端 fallback。 |
| `inspect/open` 和 `OpenIntent` 把路径检查、打开处分、kind、access/share、create/truncate、delete-on-close 交给下游。[U3][U4] | callback table 没有逐次 open/create/disposition/share callback；placeholder callback 只在 item 还不存在本地时提供信息；notification 是可选观察/有限拒绝点。[P5][P9][P11][H] | **Gap：**无法直接复用现有 `open` 原子语义、打开句柄和 share admission。缺失项 hydration 不是完整 open 请求。 |
| `read(handle, offset, out)` / `write(handle, WriteIntent, bytes)` 是逐请求 offset I/O；write 要原子提交范围与属性。[U3] | 只有 `GetFileDataCallback` 请求数据供 `PrjWriteFileData` 缓入 local file；本地写入可使 placeholder 成 full，通知可报告变化。[P9][P10][P17] | **Partial fit / write gap：**读仅可服务 hydration；ProjFS 不带回逐次写入 buffer 或原子写结果。Heddle 证明可在 close-modified 后回读整份本地文件并 `write(0, full)+flush`；fsk 则不内建这条桥。两者的例子都不是 UFS 逐请求 write 的等价映射。[P9][P10][P17][R1][R5][R6] |
| `begin_scan/read_dir` 要稳定 view、cursor、EOF、扫描预算。[U3][U1] | start/get/end enumeration 以 ID 关联，支持 restart、wildcard、缓冲续页；provider entries 与本地项合并。[P8] | **局部 fit：**可复用 view 和 cursor 核心；需额外管理本地 namespace 合并、dirty/tombstone 与通知后的 view 更新。 |
| `edit_namespace` / `prepare_unlink` 要绑定身份、原子提交、delete-on-cleanup 发布。[U3][U4] | 可选 notification 中有 pre/post delete/rename/create、close-deleted、pre-convert-to-full；pre error 能否决某些操作，post 只报告已发生结果。[P11][P12] | **Gap：**具备 provider 自行写回的钩子，不具备 UFS 直接 namespace request/reply/commit API；幂等和原子性要另建协议。 |
| `RequestContext` 要由 shim 提供 verified identity 与授权证据；Windows open 要有 `WindowsAccessChecked { granted }`，并跟踪打开 rights/share。[U4] | `PRJ_CALLBACK_DATA` 对部分 callback 给 `TriggeringProcessId` / image path；也可能 PID 为 0。该结构没有 `AccessToken`、requested/granted access、share mode 字段。placeholder info 可承载 security descriptor 数据。[P7][P18][H] | **Gap / 需另证：**PID 和 image 不是 UFS 要求的已验证用户身份或 Windows granted-rights 证明。NTFS placeholder ACL 可协助本地 access check，但不能仅据此证明后端对象授权/share 逻辑与 `Filesystem` 一致。需要独立权限设计，不能凭 ProjFS callback 数据直接填 `WindowsAccessChecked`。 |
| `sync(target, level)` 能返回 `Stable` 证明后端 file/metadata/directory/volume 的稳定屏障。[U3][U1] | ProjFS callback table 没有 flush/fsync/volume-sync callback，也没有对应用 flush 进行转发的 ProjFS provider API。[P5][H] | **Gap：**provider 可自行对自己的 backing store 做同步，但 ProjFS 不提供应用 flush→`Filesystem::sync` 的请求通道；无法单靠 ProjFS 满足 UFS 的 `RequireStable`。 |
| UFS `Config` 固定 volume geometry/capabilities；`space()` 返回总量、free/available 和可选 node 数。[U3][U1] | ProjFS 的 root 继续位于现有 local file system；回调项有 file basic info，header 没有 volume-information/space callback。[P8][P9][H] | **Gap：**placeholder metadata 能填条目属性，不会把承载卷的几何/容量改成 backing store 的 `VolumeGeometry` / `SpaceInfo`；应用仍面对宿主 volume 语义。 |
| `DispatchPolicy::Serial` 或并发 dispatch；停机后等待 callback 与 session drain。[U1][U2] | start options 有 callback 并发上限；stop 返回前仍可能收到 callback；异步 callback 支持 command cancellation。[P3][P6][P13] | **可适配但需证明：**以 owner 保持 callback state、收拢 dispatch permit，并在 stop 返回与 session drain 后释放；取消与同步 `Filesystem` 调用之间需明确定义，不应把命令取消误当下游事务已撤销。 |

项目当前源码只注册 WinFsp/Dokan platform kinds；Windows 模块目录包含 WinFsp/Dokan adapter 与共享 loader/security/wire，`Cargo.toml` 没有 ProjFS feature 或 Windows ProjFS binding。此处是当前 checkout 的源码观察，不代表任何尚未实现设计。[U5][U6]

## 6. 已有 ProjFS 实现：Heddle 与 fsk

两个项目都实际实现了 ProjFS provider，但 writeback 策略不同。此处记录的是源码中的实现能力，不表示本轮在 Windows 上运行了它们。

### Heddle

- 当前 `main` commit 为 `6c4a4a57…`；`v0.31.3` 稳定 tag 的 `projfs.rs`、ProjFS smoke test 和 mount manifest blob 与当前 main 完全相同。因此下列 ProjFS 代码也包含在该 release tag 中。[R1][R2][R3]
- provider 处理 ProjFS 的 placeholder/hydration callback；首次数据 hydration 从 `PlatformShell::read` 取数据。ProjFS 不给逐次写回 callback。收到 `FILE_HANDLE_CLOSED_FILE_MODIFIED` 后，Heddle 从 virtualization root 重新读出整个本地文件，再调用 `shell.write(node, 0, contents)` 和 `shell.flush(node)`。这是确实存在的写回桥接，但按关闭事件做整文件提交，并非原始 offset/write intent 的逐次转发。[R1]
- 对删除和改名，源码将 close-deleted 作为 `release` 送给 shell；rename 则先 release 旧节点，再解析目标并回读整个目标文件后 write+flush。notification 已发生在 namespace 操作之后；这套流程不是 `Filesystem::edit_namespace` / `prepare_unlink` 的原子请求/提交协议，失败恢复和并发语义需要单独证明。[R1][R2][U3][U4]
- ProjFS smoke test 用 `#[ignore]` 标记，要求 Windows/ProjFS 并显式 opt-in。写回用例只对已有 `hello.txt` 做同长度 `world` → `WORLD` 覆盖，不启用 truncate，再在重新读取时检查结果。因此源码提供了窄场景测试，不覆盖 create、truncate、分享冲突、原子 rename/delete、flush durability 或错误恢复；本轮未运行该测试。[R3]

### fsk

- crates.io `fsk 0.2.0` 发布于 2026-11-12；发布包中的 `.cargo_vcs_info.json` 指向 Git commit `22e6bcd702f6a5039f180fed08fbe15f3e56ea18`。下面用该 release commit 的源码链接，避免拿未发布的 `main` 代替 crate 内容。[R4][R5]
- Windows adapter 标记 root、注册 ProjFS callbacks、提供目录枚举/placeholder/数据 hydration，并有 notification 与 cancel callback。hydration 调用 portable `Filesystem::read`，向 ProjFS 写入本地缓存。Portable trait 虽然也定义 `write`、`create`、`remove`、`rename`、`set_metadata` 和 `synchronize`，Windows ProjFS callback 路径没有把相应应用操作派发到这些方法。[R5][R6]
- fsk 的通知路径只在 backend 选择相应 raw-event mask 时调用 `Filesystem::raw_event(Operation::Notification, …)`；默认 mask 是空。crate 文档说明 Windows hydration 缓存在 virtualization root，不自动逐文件淘汰，并提供显式 eviction handle；本地修改由 ProjFS 留在 cache，可由 backend 选择观察通知。这给应用自行做 reconciliation 留了扩展点，但 crate 自身没有像 Heddle 那样实现 close-time readback/writeback。[R5][R6][R7]

**适配结论：**这些先例修正了“没有逐次写 callback，所以不能写回”的过强理解：ProjFS 可以承载 provider 自己定义的写回桥。Heddle 是应用专用的受限整文件回读桥；fsk 0.2.0 是可扩展的 ProjFS adapter，但 Windows 端没有内建 write-through。它们没有消除逐请求 write、namespace 原子性、授权证据、`sync(RequireStable)` 或卷容量等 ufs-shim 契约缺口，也没有证明完整 WinFsp/Dokan 等价性。[U1][U2][U3][U4][R1][R5][R6]

## 7. 平台边界与尚未由官方保证的内容

1. **高延迟 backing store：**微软明说 ProjFS 面向 high-speed backing stores；它不提供 recall progress 或 file online/offline 状态，慢存储需要的功能建议看 Cloud Files API。虽允许远端 backing store，不等于保证高延迟远端适用。[P1][P3]
2. **本地缓存与一致性：**placeholder 代表创建时的 backing view；外部 view 变化要由 provider 维护 version/content ID，并用 update/delete API 调和已落地缓存。微软建议 view 更新相对少，以避免额外磁盘开销。[P10][P14]
3. **不是通用请求代理：**Microsoft sample RegFS 只读，README 明确写不支持删除/改名，且阻止内容修改；sample 是示例而非平台上限，但与官方 callback/cache 模型相符：写路径由 provider 另行实现。[S][P9][P10][P11]
4. **SDK API 版本扩展：**`PrjWritePlaceholderInfo2` 和 `PrjFillDirEntryBuffer2` 的 Learn 页标明 Windows 10 version 2004 起支持；符号要在运行时探测。当前 UFS portable profile 未要求符号链接，不应把此扩展当最低基线。[P8][P9]
5. **未确认的边界：**本轮微软 Learn/API/header/sample 未找到完整按文件系统类型、网络重定向器、所有 Windows SKU 与各部署方式展开的支持矩阵；不据此写“所有本地 FS 都支持”或“仅 NTFS 支持”等未查明断言。目标环境需要单独验证。

## 8. 建议

- **不把 ProjFS 加成当前 `PlatformKind` 的无缝 Windows fallback。** 其 API 模型不是 UFS 的 full-filesystem mount model，尤其不满足逐请求 write、open/share/access evidence、namespace transaction、flush barrier 和 volume info。[U1][U2][U3][U4][P5][P9][P11][H]
- 若目标是给某个现有目录提供“从 provider store 按需投影、以本地 FS 缓存”为主的场景，可研究独立的 ProjFS provider 产品模式/trait；它需要明确承认本地 full/dirty files、backing view 更新与 reconciliation 是一等状态。**把能力先限制为只读**会贴近微软 RegFS sample 和 hydration 模型，但不是 ProjFS 的硬性只读限制。[P1][P9][P10][P14][S]
- 若仍要承载现有 `Filesystem` contract，先提出独立兼容提案，证明：UFS open/share/authorization 来源、修改本地 full file 后提交/冲突恢复、rename/delete 与 prepared unlink 的原子性、flush 对后端的 durability、volume geometry/space 对 OS 的投影、callback drain/cancellation。未证明这些路径前，不宣称支持 RW 或 `RequireStable`。[U1][U2][U3][U4][P7][P11][P13][H]
- 实际启用 optional component、编译 ProjFS native sample、或进行真机挂载均属于后续环境验收；本研究没有执行这些动作。

## 9. 来源

### Microsoft Learn / Windows API

- [P1] [Windows Projected File System overview](https://learn.microsoft.com/en-us/windows/win32/projfs/projected-file-system) — provider、backing store、high-speed 定位与 Cloud Files 提示。
- [P2] [Enabling Windows Projected File System](https://learn.microsoft.com/en-us/windows/win32/projfs/enabling-windows-projected-file-system) — Optional Component 与 elevated PowerShell 命令。
- [P3] [Virtualization Instance Lifecycle](https://learn.microsoft.com/en-us/windows/win32/projfs/virtualization-instance-lifecycle) — root 创建、标记、启停及 stop 的 callback 边界。
- [P4] [PrjStartVirtualizing](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/nf-projectedfslib-prjstartvirtualizing) — root 必须预先标记、context、API requirements。
- [P5] [PRJ_CALLBACKS](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/ns-projectedfslib-prj_callbacks) — 五个必需 callback 与三个可选 callback。
- [P6] [PRJ_STARTVIRTUALIZING_OPTIONS](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/ns-projectedfslib-prj_startvirtualizing_options) — pool/concurrent worker 与 notification mappings。
- [P7] [PRJ_CALLBACK_DATA](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/ns-projectedfslib-prj_callback_data) — callback 参数、相对路径、CommandId、triggering PID/image。
- [P8] [Enumerating Files and Directories](https://learn.microsoft.com/en-us/windows/win32/projfs/enumerating-files-and-directories) — enumeration ID、排序、pattern、续页及与本地 FS 合并。
- [P9] [Providing File Data](https://learn.microsoft.com/en-us/windows/win32/projfs/providing-file-data) — placeholder 信息、文件数据 hydration、range 与对齐要求。
- [P10] [Cache State in the Virtualization Root](https://learn.microsoft.com/en-us/windows/win32/projfs/cache-state) — virtual/placeholder/hydrated/dirty/full/tombstone 状态。
- [P11] [File System Operation Notifications](https://learn.microsoft.com/en-us/windows/win32/projfs/file-system-operation-notifications) — 可选 notification callback，pre/post operation 与 veto。
- [P12] [PRJ_NOTIFY_TYPES](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/ne-projectedfslib-prj_notify_types) — notification mask 和类型语义。
- [P13] [Asynchronous Callback Handling](https://learn.microsoft.com/en-us/windows/win32/projfs/asynchronous-callback-handling) — worker 数、IO_PENDING、完成及 cancellation race。
- [P14] [Handling View Changes](https://learn.microsoft.com/en-us/windows/win32/projfs/handling-view-changes) — ContentID、placeholder 更新/删除和 view consistency。
- [P16] [PrjMarkDirectoryAsPlaceholder](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/nf-projectedfslib-prjmarkdirectoryasplaceholder) — 将现有目录标为 root/placeholder。
- [P17] [PrjWriteFileData](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/nf-projectedfslib-prjwritefiledata) — 数据写入目标是 ProjFS local file，buffer 和 offset alignment。
- [P18] [PRJ_PLACEHOLDER_INFO](https://learn.microsoft.com/en-us/windows/win32/api/projectedfslib/ns-projectedfslib-prj_placeholder_info) — item 元数据以及可选 EA、安全描述符和 alternate stream 信息。

### Microsoft SDK / sample

- [H] Microsoft Windows SDK header [`projectedfslib.h`](https://github.com/microsoft/win32metadata/blob/b07213e28bcc48221c155024f9c5e0e1a92c6497/generation/WinSDK/RecompiledIdlHeaders/um/projectedfslib.h) — 固定 Microsoft `win32metadata` commit；核对桌面 API guard、结构和函数声明、callback 表、缺少 volume/write/flush callback、root 约束。
- [S] Microsoft [Windows-classic-samples RegFS README](https://github.com/microsoft/Windows-classic-samples/blob/434f6002bdf9cf9829406c3ff2b33387982d6168/Samples/ProjectedFileSystem/README.md) — 固定 sample commit；Client/Server/SDK requirements、optional component enablement、sample 只读行为。

### Heddle / fsk ProjFS 实现

- [R1] Heddle [`projfs.rs`](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/projfs.rs#L1-L45) — 固定 main commit；[启动/回调注册](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/projfs.rs#L129-L242)、[hydration](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/projfs.rs#L709-L835) 与[通知后的整文件写回/rename/delete 处理](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/projfs.rs#L1052-L1204)。该 ProjFS 文件 blob 与 [v0.31.3 tag](https://github.com/HeddleCo/heddle/blob/c100262300840a7878331958b117e7f7f110c2f6/crates/mount/src/projfs.rs#L1-L45) 相同。
- [R2] Heddle [`PlatformShell`](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/shell.rs#L103-L180) — 被 ProjFS adapter 调用的本地 shell 接口和 close lifecycle。
- [R3] Heddle [ProjFS smoke tests](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/tests/projfs_smoke.rs#L142-L202) — Windows + ProjFS opt-in ignored tests；其中 write test 只覆盖已有文件的同长度覆盖。该文件 blob 与 [v0.31.3 tag](https://github.com/HeddleCo/heddle/blob/c100262300840a7878331958b117e7f7f110c2f6/crates/mount/tests/projfs_smoke.rs#L142-L202) 相同。
- [R4] crates.io [`fsk 0.2.0` release](https://crates.io/api/v1/crates/fsk/0.2.0) 与[发布归档](https://static.crates.io/crates/fsk/fsk-0.2.0.crate) — 发布日期、checksum 和 crate metadata。已下载归档并对照 crates.io checksum；其中 `.cargo_vcs_info.json` 将源代码定位到 commit `22e6bcd702f6a5039f180fed08fbe15f3e56ea18`。
- [R5] fsk 0.2.0 pinned [`windows.rs` mount/callback wiring](https://github.com/specta-rs/fsk/blob/22e6bcd702f6a5039f180fed08fbe15f3e56ea18/fsk/src/windows.rs#L287-L432)、[hydration and notification handlers](https://github.com/specta-rs/fsk/blob/22e6bcd702f6a5039f180fed08fbe15f3e56ea18/fsk/src/windows.rs#L613-L773) — ProjFS hydration 走 `Filesystem::read`；通知通过 opt-in raw event 传给 backend。
- [R6] fsk 0.2.0 pinned [`Filesystem` trait](https://github.com/specta-rs/fsk/blob/22e6bcd702f6a5039f180fed08fbe15f3e56ea18/fsk/src/core.rs#L316-L455) 与 [`raw.rs`](https://github.com/specta-rs/fsk/blob/22e6bcd702f6a5039f180fed08fbe15f3e56ea18/fsk/src/raw.rs#L26-L95) — portable mutation methods 和 native-only notification raw event 是分开的接口。
- [R7] fsk 0.2.0 pinned [`lib.rs` cache/eviction documentation](https://github.com/specta-rs/fsk/blob/22e6bcd702f6a5039f180fed08fbe15f3e56ea18/fsk/src/lib.rs#L223-L240) — Windows cache/手动 eviction 和 native event 默认 opt-out 说明。

### ufs-shim checkout

- [U1] [filesystem-adapter-contracts.md](../design/filesystem-adapter-contracts.md) — adapter 阶段、配置、授权、生命周期及缓存约定。
- [U2] [filesystem-backend-interface.md](../design/filesystem-backend-interface.md) — `NativeOwner` 控制方法与完整 mount contract。
- [U3] [`Filesystem` trait](../../src/filesystem/contract.rs) — 下游 inspect/open/namespace/read/write/scan/sync/space contract。
- [U4] [`RequestContext`](../../src/filesystem/context.rs) 与 [`OpenIntent`](../../src/filesystem/open.rs) — identity/authorization 和 granted rights/share/disposition。
- [U5] [`NativeOwner`/PlatformKind](../../src/platform/control.rs)、[WinFsp owner](../../src/platform/winfsp/owner.rs)、[Dokan owner](../../src/platform/dokan/owner.rs) — 当前 Windows 两个候选和 target/lifecycle。
- [U6] [`Cargo.toml`](../../Cargo.toml)、[Windows module](../../src/platform/windows/mod.rs) — 当前 feature/binding 与 Windows 模块清单。
