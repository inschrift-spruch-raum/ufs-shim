# WinFsp、Dokan 与 Linux FUSE/libfuse 3 的共有设计

> 调研日期：2026-11-15。目标是提炼共同架构与语义责任，不是列功能清单或作产品选型。
> **“共有”指设计目标相近，不表示同名 API、相同回调时序、相同默认值或无损的语义互换。** 文中的“设计推论”是据资料提出的统一建模建议，不是三家共同规定的接口。

## 0. 范围与证据基线

- Windows 侧只研究 **WinFsp 原生 `FSP_FILE_SYSTEM_INTERFACE`**、**Dokan 原生 `DOKAN_OPERATIONS`**，不借用它们的 FUSE 兼容层来证明原生 API 的性质。[W2][w-api] [D2][d-api]
- Linux 侧区分 **FUSE 内核接口/协议**与 **libfuse 用户态参考库**，同时覆盖 libfuse 3 high-level 与 low-level API。FUSE 不等于 libfuse；三者也都不是“完全没有内核组件的纯用户态实现”。[K1][k-overview] [F1][f-readme] [W1][w-design] [D1][d-readme]
- 源码链接固定到以下提交；它们用于复核事实，不代表“最新版”或全部历史版本。在线官方文档可能继续变化，涉及可选能力须结合实际驱动、内核和挂载配置核对。

| 对象 | 本文使用的源码基线 | 适用说明 |
|---|---|---|
| WinFsp | [`b0508fad28306b71d7eba340915ed64798229607`][w-api] | 原生公开头文件、卷参数及必要的内核实现观察。 |
| Dokan/dokany | [`49ae5ed3628806878408995916d772b60241e083`][d-api] | 头文件 `DOKAN_VERSION=231`；不把旧版本字段名套入当前接口。 |
| libfuse 3 | [`fuse-3.18.0` / `9157d99f17384f362c65b02cec065e0aec5f0b56`][f-build] | 使用稳定发布版的 high/low-level 契约；Linux 内核能力另行协商。 |

## 1. 共同骨架：内核桥、用户态派发与后端分离

下面是**设计推论：统一架构图**，不是某一家的实际模块名称：

~~~text
应用的文件 API / 系统调用
          ↓
内核文件系统接入：命名空间、打开对象、缓存/内存映射，与 OS 权限/共享机制对接
（具体检查责任依框架而异）
          ↕ 请求/响应通道（不要求每次系统调用都穿过）
用户态协议库与会话/派发器
          ↓ 操作回调 + 请求/打开上下文
文件系统实现：命名、对象、元数据、一致性策略
          ↓
后端：内存、数据库、本地文件、远端服务……
~~~

其事实依据是：WinFsp 由内核 FSD 与用户态 DLL 组成，FSD 预处理、排队并完成 IRP，缓存命中时可不联系用户态；Dokan 由内核驱动与 DLL 把 Windows 请求交给注册回调；Linux FUSE 由内核组件通过 `/dev/fuse` 等接口与用户进程通信，libfuse 提供挂载、读请求及发响应的库接口。[W1·Components/I/O Queues][w-design] [D1·How it works][d-readme] [K1·What is FUSE/Mount options][k-overview] [F1][f-readme]

| 共同设计目标 | WinFsp 的具体机制 | Dokan 的具体机制 | Linux FUSE + libfuse 3 的具体机制 | 不可直接等同之处 |
|---|---|---|---|---|
| 把文件系统实例接入 OS 命名空间 | `FspFileSystemCreate`、`SetMountPoint`，支持盘符或受限制的目录挂载。[W2][w-mount] | `DOKAN_OPTIONS.MountPoint`；`DokanInit` 后调用 `DokanMain` 或 `DokanCreateFileSystem`。[D2][d-options] [D2][d-mount] | `fuse_session_new`、`fuse_session_mount`；high-level 可用 `fuse_main` 包装流程。[F3][f-mount] [F2][f-high] | 盘符、Windows 目录挂载与 Linux mount 不是同一种命名空间机制。 |
| 管理会话、处理循环与退出 | `StartDispatcher` / `StopDispatcher`、移除挂载点、删除实例。[W2][w-mount] | `DokanMain` 阻塞到卸载；`DokanCreateFileSystem` 返回实例，可等待关闭并释放实例句柄。[D2][d-mount] | session loop、unmount、destroy；终止循环不必然等于卸载。[F3][f-loop] | “停止接单”“解绑挂载点”“连接断开”“资源释放”应分开建模。 |
| 用操作表隔离 OS 与实现 | `FSP_FILE_SYSTEM_INTERFACE`，并非全部操作必需。[W2][w-api] | `DOKAN_OPERATIONS`；缺少关键回调可能无法工作。[D2][d-contract] | `fuse_operations` 或 `fuse_lowlevel_ops`。[F2][f-contract] [F3][f-low-contract] | 回调可选不表示遗漏就有相同的默认行为。 |

**设计推论：**适合共享的是“后端对象与语义实现”；OS 适配层应负责参数翻译、能力配置、生命周期与错误映射。不要把统一层做成三组回调名称的简单并集，也不要假设一次应用调用恰好对应一次用户态回调。

## 2. 操作契约：high-level、low-level 与同步/异步不是同一维度

| 接口 | 主要寻址/上下文 | 完成请求的契约 | 证据与边界 |
|---|---|---|---|
| WinFsp 原生 | 名称操作使用路径；多数已打开操作使用 `FileContext`。 | 通常返回 `NTSTATUS` 并填输出参数。文档明确允许 `Read`、`Write`、`ReadDirectory` 返回 `STATUS_PENDING`，之后 `FspFileSystemSendResponse`。 | 不能把这三项的延迟完成推广到全部回调。[W2][w-context] [W2][w-async] |
| Dokan 原生 | 回调通常同时接收路径与 `DOKAN_FILE_INFO`。 | 状态型操作返回 `NTSTATUS`，读写另填实际长度；Cleanup/CloseFile 为 void。 | 本文未找到可泛化为所有操作的公共“保留 request 后稍后 reply”契约。`DokanCreateFileSystem` 的非阻塞挂载不等于异步 I/O 回调。[D2][d-contract] [D2][d-cleanup] [D2][d-io] [D2][d-mount] |
| libfuse high-level | 多数操作使用路径，可结合 `fuse_file_info.fh`。 | 同步 API：回调返回即完成该次处理；错误通常直接返回 `-errno`，而不是只设置线程的 `errno`。 | 同步不等于单线程；`fuse_loop_mt` 可以并发进入回调。[F1][f-readme] [F2][f-contract] [F2][f-thread] |
| libfuse low-level | 名称查找是 `(parent inode, name)`，其他操作多使用 inode/nodeid，并接收 `fuse_req_t`。 | 显式 `fuse_reply_*`；可在回调内或返回后回复。`req` 保持有效直到 reply。 | `name`、`fi` 等其他指针不因此延寿，返回后使用必须复制；init/destroy 等有例外，forget 使用 `fuse_reply_none` 而非普通响应。[F3][f-low-contract] [F3][f-forget] |

**设计推论：**统一的请求完成模型可以区分“立即结果”“受支持的延迟完成”“无需普通响应”；但是否提供后两种能力必须由适配层声明，不能伪装成三者天然共有的异步 API。

## 3. 路径、对象身份与打开实例必须分离

| 共同设计目标 | 各家具体机制 | 只部分支持/不可直接等同 |
|---|---|---|
| 名称定位对象，但名称不充当全部资源的身份 | WinFsp 原生将路径与 `FileContext` 区分；Dokan 提供路径及 `Context`；FUSE low-level 将 lookup 与 inode 操作区分。[W2][w-context] [D2][d-context] [F3][f-forget] | rename/unlink 后仍可能持有对象或打开引用；不能每次只凭旧路径重新寻找同一对象。 |
| 同一对象可有多个打开实例 | WinFsp **默认 FileContext 是 file node**，同名文件仍在打开期间应给出同一 node；`UmFileContextIsUserContext2` 才切到每次打开的 descriptor；FullContext 可同时访问两者。[W2][w-context] | 不能统一写成“所有 FileContext 都是每次 open 唯一的句柄”。 |
| 打开上下文承载后端资源/状态 | Dokan `Context` 可存 HANDLE、结构或内部引用；libfuse `fh` 可存指针/索引，也可实现无状态 I/O。多个 fd 可共享一次打开的 file handle。[D2][d-context] [D2][d-contract] [F2][f-open] [F4][f-fh] | `fh` 不是 inode；Dokan `Context` 也不自动提供 inode/lookup 引用计数。 |
| 区分实现的对象 ID 与对应用报告的 ID | high-level 的 `st_ino/use_ino` 不替换 libfuse 与内核内部的 nodeid。[F2][f-contract] | 不能用 high-level 的 `st_ino` 配置来解释 low-level 的 nodeid 生命周期。 |

**设计推论：**共享模型至少区分“目录中的名称绑定”“稳定对象身份”“打开实例”“单次请求”。这些是语义角色，不要求后端必须建立四张表；回收条件必须依据仍存活的打开引用、缓存/lookup 引用、延迟 I/O 等实际机制确定。

## 4. 创建、打开、删除、清理与最终释放

### 4.1 创建/打开是带策略的操作，不只是分配一个后端句柄

WinFsp 原生区分 Create、Open、Overwrite：Create/Open 成功时返回上下文及文件信息，Overwrite 在既有上下文上执行覆盖并更新文件信息；Dokan 把 DesiredAccess、ShareAccess、CreateDisposition、CreateOptions 等交给 ZwCreateFile。Dokan 在 OPEN_ALWAYS/CREATE_ALWAYS 成功打开已存在对象时还要求返回 `STATUS_OBJECT_NAME_COLLISION` 以保留“打开还是新建”的结果。libfuse 则有 open/create/mknod 等 POSIX 风格入口，open 的创建类标志已被内核过滤或处理。[W2][w-create] [D2][d-contract] [F2][f-open] [F2·create][f-high]

**设计推论：**后端应表达创建条件、是否覆盖、访问模式与打开结果；Windows disposition/share mode 与 POSIX open flags 不宜仅按整数位机械互换。

### 4.2 生命周期对照

| 共同设计目标 | WinFsp | Dokan | FUSE/libfuse 3 | 不可等同 |
|---|---|---|---|---|
| 用户句柄不再持有一次打开时，进行清理 | Cleanup 对应某个 Windows FILE_OBJECT 的全部句柄关闭；此后直到 Close 前仍可能收到操作。启用 `PostCleanupWhenModifiedOnly` 时可省略未修改对象的 Cleanup。[W2][w-cleanup] | Cleanup 先于 CloseFile；映射文件的 ReadFile/WriteFile 仍可能在 Cleanup 后发生。[D2][d-cleanup] [D2][d-io] | flush 通常关联 fd 的 close，一次 open 可有多次 flush，也不应假设必达。[F2][f-flush] | **Cleanup 不等于 FUSE flush，也不是最终资源回收信号。** |
| 打开实例的最终释放 | Close 的 FileContext 依所选 node/descriptor 模式解释。[W2][w-context] [W2][w-cleanup] | CloseFile 是 context 生命周期终点，剩余 Context 必须清理。[D2][d-cleanup] | release 在该次打开的 fd 全关闭且映射全解除后发生；普通路径每 open 对应一次，强制卸载等有例外；release 的错误不回传给触发它的 close/munmap。[F3][f-low-release] | “一次打开释放”不等于“同一 inode 的全部打开实例都消失”。 |
| 回收内核持有的名称/对象引用 | 没有在此处暴露与 FUSE lookup count 同名同义的公共契约。 | 同左。 | low-level forget 按 `nlookup` 减少 lookup 引用；unlink 后仍可能收到 inode 请求。卸载不保证为每个 inode 发 forget。[F3][f-forget] | **forget 不是 close、release 或 Windows Cleanup。** high-level 不直接把该回调交给实现者。 |

Windows 内核文档也明确区分：IRP_MJ_CLEANUP 是 FILE_OBJECT 的 handle reference count 到零，此时 Cache/Memory Manager 可能仍读写；IRP_MJ_CLOSE 才表示对象 reference count 到零，且不保证紧随 Cleanup。[M1][m-cleanup] [M2][m-close]

**设计推论：**不要在 Cleanup 中无条件销毁所有后续 I/O 所需状态。Dokan 头文件中“Context 在 Cleanup 释放”的简短说明，应结合 CloseFile 与 paging-I/O 条款按资源类型理解：可关闭某类业务资源，但剩余对象状态须保留或能安全重建；最终统一清理发生在相应终止阶段。[D2·创建说明与 CloseFile/I/O][d-contract] [D2][d-cleanup] [D2][d-io]

### 4.3 Windows delete-on-close 与 POSIX unlink

- **WinFsp：**CanDelete 只检查，不删除；实际删除在带 `FspCleanupDelete` 的 Cleanup。CanDelete 不因 `FILE_DELETE_ON_CLOSE` 打开而调用；SetDelete 同时实现时优先。若启用 `SupportsPosixUnlinkRename`，删除 Cleanup 可发生在该 node 尚有其他打开句柄时，不能概括成“Windows 永远等所有打开都关闭才删”。[W2][w-delete] [W2][w-cleanup] [W3][w-params]
- **Dokan：**DeleteFile/DeleteDirectory 也是检查而非立即删除；当前基线字段为 `DeletePending`，符合条件的最后 context 在 Cleanup 删除，Cleanup 不能失败。该字段同时说明先前成功的 delete-on-close 打开也会导致后续删除；旧资料中的 DeleteOnClose 字段名不要直接照抄。[D2][d-context] [D2][d-delete] [D2][d-cleanup]
- **FUSE：**low-level 必须处理名称解除后仍存活的 inode/打开引用；high-level 默认可将仍打开的已删除文件改名为 `.fuse_hiddenXXX` 并在最终释放时移除，`hard_remove` 改变该策略。这个库级路径补偿策略不等于 Linux unlink 的全部语义，也不等于 Windows 的 delete-pending。[F3][f-forget] [F2][f-config]

## 5. offset I/O 与大小、属性的一致性

| 共同设计目标 | WinFsp 机制 | Dokan 机制 | FUSE/libfuse 3 机制 | 边界 |
|---|---|---|---|---|
| 对明确范围读写，报告实际结果 | Read/Write 带 Offset、Length、实际传输长度。[W2][w-io] | ReadFile/WriteFile 带 Offset、长度、实际读写字节数。[D2][d-io] | read/write 带 off/size；high-level 返回长度，low-level 用相应 reply。[F2][f-open] [F3][f-low] | 不宜用共享的后端 seek 游标隐式代替 offset；“短读/短写可随便返回”也不是共同契约。 |
| 正确处理追加与受约束写入 | WriteToEndOfFile；ConstrainedIo 为真时不可扩展文件。[W2][w-io] | `WriteToEndOfFile` 可要求忽略 Offset；paging write 不应扩展当前大小。[D2][d-context] [D2][d-io] | 非 writeback 模式实现者负责 O_APPEND；writeback 模式内核负责，但外部修改会使其不可靠。[F2][f-open] | 追加位置的确定与并发写入必须共同设计，不能先取长度再无保护地写入。 |
| 内容与可见长度/元数据一致 | Write、SetFileSize 返回 FileInfo；明确区分 FileSize 与 AllocationSize。[W2][w-io] [W2][w-size] | GetFileInformation、SetEndOfFile、SetAllocationSize、属性/时间回调。[D2][d-api] [D2][d-size] | lookup/getattr 的 stat、setattr/truncate 等参与内核的 I/O 决策。[F3][f-entry] [F2][f-high] | 元数据不是可随意滞后的“展示字段”。 |

FUSE 的额外约束尤其值得注意：缓存模式的 read 除 EOF/错误外应返回请求长度，否则剩余部分可能被补零；write 除错误外应返回完整长度，direct_io 才有相应例外。即使 attr_timeout 为零，lookup 的 st_size 也必须正确，因为内核会据此决定读多少。writeback 模式又可能让内核暂时比后端更了解最新大小，不能不分模式地强行覆盖。[F2][f-open] [F3·read/write/getattr][f-low] [F3][f-entry]

Windows 的 allocation size 不应直接当作 POSIX 的 st_size：WinFsp 要求分配大小对齐且不小于文件大小，缩小分配大小到 EOF 以下还会截断文件；Microsoft 规范也将 FileAllocationInformation 与 FileEndOfFileInformation 分别定义。[W2][w-size] [M3][m-allocation] [M4][m-eof]

**设计推论：**一次写入/截断的可见结果应同时考虑数据范围、EOF、分配量、时间戳、属性缓存及并发观察。此处要求的是一致的语义更新，不意味着三个框架替任意后端提供数据库事务。

## 6. 目录枚举是可续读协议，不是统一的“返回文件名数组”

| 共同设计目标 | 接口具体机制 | 只部分支持/不可直接等同 |
|---|---|---|
| WinFsp：在有限缓冲区中从某位置继续 | ReadDirectory 默认用文件名 Marker，按文件系统确定的顺序返回严格位于 Marker 之后的项；Pattern 可忽略，FSD 仍会过滤；AddDirInfo 辅助填缓冲及 EOF。[W2][w-dir] [W2][w-dirbuf] | 当前卷参数还可设 `DirectoryMarkerAsNextOffset`，把 marker 变为 next offset；不能说 WinFsp 永远只按名字续读。[W3][w-params] |
| Dokan：枚举结果交给库，由库对接 Windows 分批查询 | FindFiles/FindFilesWithPattern 调 FillFindData，无显式 offset 入参；未实现 pattern 版本时可由库过滤。[D2][d-dir] | **源码观察：**当前库先收集目录项，按 FileIndex 与剩余缓冲量分批交付，并按 restart/pattern 状态复用或重扫列表，不是把 Windows 每页请求原样暴露给用户回调。[D3][d-dir-collect] [D3][d-dir-reuse] |
| libfuse high-level：允许两种枚举策略 | 可以忽略 offset、给 filler 传零，一次产生整个目录；也可跟踪非零 offset 并在 filler 报满时停止。[F2][f-dir] | high-level 的“一次全枚举”是明确支持的策略，不应把 low-level 的分页责任原封不动套过来。 |
| libfuse low-level：明确处理目录流 cookie | readdir 受 size 限制，空缓冲表示结束；非零 off 是同一目录句柄先前返回的位置，add_direntry 的 off 表示下一项且不必是物理字节位置。[F3][f-low-dir] [F3][f-dir-cookie] | 在目录变化时，不得因此漏掉或重复无关项；简单使用会移动的数组下标并不满足该契约。普通 readdir 不增 lookup count，readdirplus 的普通子项则增加。[F3][f-low-dir] [F3][f-dirplus] |

**设计推论：**共享后端宜支持“枚举状态/稳定 continuation token + 有界填充 + EOF”，再由适配层决定是全量收集、名字 marker，还是 offset cookie。稳定视图是可选实现手段，不是三者共同要求的事务性目录快照。

## 7. 缓存必须按属性、名称/目录项与数据分别讨论

| 共同设计目标 | WinFsp | Dokan | Linux FUSE + libfuse 3 | 不可直接等同 |
|---|---|---|---|---|
| 属性/安全等信息可复用，同时规定新鲜度 | `FileInfoTimeout` 以毫秒配置 FileInfo/Security/VolumeInfo；DirInfo、Security 等有独立有效标志与 override timeout。[W3][w-params] | 本文核对的公开 DOKAN_OPTIONS/操作表未见与 FUSE attr/entry timeout 同构的通用 TTL 配置。[D2][d-options] [D2][d-api] | high-level 分 entry_timeout、negative_timeout、attr_timeout；low-level 的 entry reply 分别给 entry/attr timeout。[F2][f-config] [F3][f-entry] | 无法给三者编造一个单位、范围和语义都相同的 cache_ttl。 |
| 名称绑定/目录结果与数据分开 | 有目录信息缓存及其 timeout/失效路径。[W3][w-params] [W4][w-notify-impl] | 当前 DLL 的 DirList 缓冲用于续读及重扫决策。[D3][d-dir-reuse] | entry timeout 对名称绑定，negative timeout 对不存在结果；`cache_readdir` 又是目录流缓存相关标志。[F2][f-config] [F4][f-cache-flags] | dentry cache、目录流缓冲、目录属性缓存不是一个东西。 |
| 数据缓存兼顾性能与外部变化 | 接入 Windows Cache Manager、支持 cached I/O/mmap；数据缓存启用另有条件，见下文。[W1][w-design] [W4][w-cache-gate] | 请求含 PagingIo/Nocache 等标志，映射 I/O 会影响回调生命周期。[D2][d-context] [D2][d-io] | direct_io 绕过 page cache；cached I/O 又分默认 write-through 与可选 writeback-cache。[K2][k-io] | FUSE 的属性 TTL 为零，不等于禁用数据缓存；不能将这一配置关系推广到所有框架。direct I/O 也不等于绕过用户态文件系统服务。 |

**WinFsp 的配置耦合（源码观察）：**当前原生驱动只在 `FileInfoTimeout == FspTimeoutInfinity32`、打开时未指定 `FILE_NO_INTERMEDIATE_BUFFERING`，且用户态回复未设置 `DisableCache` 时，才给 FILE_OBJECT 设置 `FO_CACHE_SUPPORTED`。因此，按属性、目录与数据划分缓存状态域，不代表这些策略在实现中完全独立；不能假设把 WinFsp 的 FileInfoTimeout 调低仅改变属性新鲜度、而不影响 cached I/O 是否可用。[W4][w-cache-gate]

### 显式失效与变化通知：名称相似，作用不同

1. **FUSE：**low-level `notify_inval_inode` 可针对属性或数据区间失效，`notify_inval_entry` 针对父属性及 parent/name 对应 dentry；high-level 也有 `fuse_invalidate_path`，内部调用 inode invalidation。因此不能说“只有 low-level 才能显式失效”。前者在 writeback 模式下可能触发回写并阻塞；后者有避免关联操作/锁路径中调用的死锁约束，旧协议内核可返回 ENOSYS。[F3][f-inval-inode] [F3][f-inval-entry] [F2][f-inval-path]
2. **WinFsp：**公开 Notify 接口描述文件变化，要求遵守 NotifyBegin/NotifyEnd 及文件名规范。**本次源码观察：**通知处理会调用按名字失效的路径；找到 node 后尝试 flush，有成功状态才调用数据 cache purge，并使 FileInfo/Security/DirInfo 等失效，再报告变化。不能承诺任意通知下数据 purge 必成功，也不应把源码细节当永久公共保证。[W2][w-notify] [W4][w-notify-dispatch] [W4][w-notify-impl]
3. **Dokan：**DokanNotify* 用于外部文件/目录变化通知，官方要求独立于文件系统操作调用。**本次源码观察：**FSCTL_NOTIFY_PATH 的处理进入 change-report 路径，最终调用 FsRtlNotifyFullReportChange；该路径没有给出 FUSE 式 inode 数据区间失效或 Cc 数据缓存 purge 契约。不能把“Explorer 能看到变化”当作“所有数据缓存已经一致”。这不等于声称整个 Dokan 驱动没有缓存管理。[D2][d-notify] [D4][d-notify-dispatch] [D4][d-notify-impl]

FUSE 的 `kernel_cache` 是避免每次 open 丢弃已有数据缓存，**不是“是否开启数据缓存”的总开关**；auto_cache 是在 open 时依据大小/mtime 判断，不是持续监听。writeback-cache 在所核对 libfuse 版本中默认关闭，开启后可能为 O_WRONLY 文件发 READ；Linux 文档说明它假设变化经过 FUSE 内核路径，因此不能不加限制地用于有带外写入的后端。[F2][f-config] [F4][f-writeback] [K2][k-io]

**设计推论：**后端若允许远端/带外修改，必须明确“谁发现变化、哪些缓存失效、失效与脏页回写如何排序、失败如何处理”。TTL 是允许陈旧一段时间的策略，不是并发正确性或跨客户端一致性的证明。

## 8. 并发、异步、取消与锁：共同问题，不是统一机制

| 共同设计目标 | 各家机制与已核实事实 | 不可直接等同 |
|---|---|---|
| 控制并发，保护对象和命名空间 | WinFsp 提供细粒度/粗粒度 operation guard；细粒度下 namespace 锁与 FSD 的逐文件锁各有作用，并非所有 I/O 都全局串行。Dokan 有 SingleThread，读写条款明确同一文件可被不同线程并发访问。libfuse 多线程 loop 也并发进入操作表。[W2][w-guard] [D2][d-options] [D2][d-io] [F2][f-thread] | 框架内部有锁，不等于任意后端共享状态都已线程安全；同步回调不等于串行回调。 |
| 让慢操作有可管理的完成边界 | WinFsp 明确三项可 pending；libfuse low-level 可保留 req 后回复，high-level 为同步完成；Dokan 非阻塞挂载与回调完成是两回事。[W2][w-async] [F1][f-readme] [F3][f-low-contract] [D2][d-mount] | 应分别描述线程并发、内核异步 I/O、用户态延迟 reply，不能合称“都支持相同的 async API”。 |
| 对中断/超时/断连有策略 | FUSE 有 INTERRUPT、`fuse_req_interrupt_func` 与 interrupted 查询；用户态可忽略 INTERRUPT，也可把原请求以 EINTR 回复，并存在与原请求竞态。Dokan 有请求 Timeout 与 ResetTimeout，超时可导致卸载；WinFsp 有 IrpTimeout 卷参数。[K1][k-interrupt] [F3][f-interrupt] [D2][d-options] [D2][d-timeout] [W3][w-params] | 超时、取消、卸载不是同一种事件；未核实三者具有同等逐请求取消回调。取消更不自动撤销已发生的后端副作用。 |
| 支持 OS 的文件锁语义 | WinFsp 设计文档说明 file locking；Dokan 默认由框架处理，FILELOCK_USER_MODE 才启用 LockFile/UnlockFile；libfuse 的 POSIX lock 回调可缺省而仍有本地锁，其远端传播另议。[W1][w-design] [D2][d-options] [D2][d-lock] [F2][f-lock] | OS 文件锁、实现内部互斥、远端分布式锁不是同一个锁；更不能由此推导出事务或崩溃恢复。 |

**设计推论：**可共享的是对“请求仍在进行、终止已请求、结果已提交、回复已发送”等状态的显式管理，以及后端引用/缓冲区所有权规则；具体哪些状态和取消信号可观察，由适配层能力决定。本笔记不声称有一个三家通用的 cancel token 或 exactly-once 后端提交保证。

## 9. 错误、权限与持久化边界

### 9.1 错误码是可观察协议的一部分

WinFsp/Dokan 原生状态型回调使用 NTSTATUS，分别提供 Win32 错误转 NTSTATUS 的辅助函数；libfuse high-level 通常返回负 errno，low-level 的 `fuse_reply_err(req, err)` 却接收**正 errno**，其返回值另表示发送失败。ENOSYS 对某些 FUSE 操作会触发后续请求省略/默认成功，不只是普通“不支持”错误。[W2][w-status] [D2][d-contract] [D2][d-status] [F2][f-contract] [F3][f-status] [F3·flush/fsync][f-low-release]

**设计推论：**共享后端宜表达 NotFound、AlreadyExists、AccessDenied、DirectoryNotEmpty、I/O 失败及“已打开/已创建”等领域结果；适配层按具体操作翻译，保留 EOF、短读、pending、缓冲不足等协议差异。不要把所有失败都映射为 EIO，也不要只对三套整数状态做统一正负号判断。

### 9.2 共同目标是正确授权，不是共同的权限模型

| 共同设计目标 | 具体机制 | 必须保留的边界 |
|---|---|---|
| 根据请求者而非服务进程身份授权 | WinFsp 由实现返回 security descriptor；Create/Open 的 GrantedAccess 已是完成检查后的授权结果。[W2][w-security] | 这建立在正确提供 Windows 安全信息的前提上，不表示远端服务自身的授权自动完成。 |
| 向后端传递 Windows 的安全上下文与权限意图 | Dokan ZwCreateFile 含 SecurityContext/DesiredAccess/ShareAccess；另有 Get/SetFileSecurity 及在 ZwCreateFile 中获取 requestor token 的 API。[D2][d-contract] [D2][d-security] [D2][d-timeout] | 提供/展示安全描述符与真正执行后端权限检查应分别核实；不能凭存在 ACL 回调就声称所有后端天然安全。 |
| 允许 Linux 内核或实现者承担权限检查 | FUSE 默认不做通常的文件访问权限检查，可由实现/后端决定；default_permissions 启用内核相应的 mode 检查，若实现也执行检查，则两者都须通过。allow_other 扩大可访问挂载的用户范围，并不是授权检查的替代。[K1][k-permissions] [F3][f-low-contract] | POSIX ACL 是可选 capability，开启后内核执行 ACL 检查、隐含 default_permissions，而用户态仍负责 ACL 存储、mode 同步及继承。不能说 FUSE 永远不支持 ACL。[F4][f-acl] |

**设计推论：**身份、访问意图、后端凭据应分开传递；Windows security descriptor/共享模式与 POSIX uid/gid/mode/ACL 不存在无需策略的通用一一映射。

### 9.3 flush、fsync 与 close/release 必须拆开

| 操作/目标 | 已核实契约 | 不能据此承诺什么 |
|---|---|---|
| WinFsp Flush | 文件或整卷刷新；FSD 在调用前也会刷新文件/卷缓存，FileContext 为 NULL 表示卷。[W2][w-flush] | 不等于 Windows Cleanup/Close；不能只完成内存对象释放而忽略后端刷新责任。 |
| Dokan FlushFileBuffers | 清除此 context 的缓冲，使缓冲数据写入文件。[D2][d-io] | 不等于 Cleanup/CloseFile，后两者没有返回失败的状态通道。 |
| FUSE flush | 关联 fd 关闭，可多次或不来；明确**不是 fsync，也不是强制同步脏数据的请求**，可用于报告关闭时发现的写错误。[F2][f-flush] [F3][f-low-release] | 不能把每次 flush 当作唯一/最终关闭，更不能一看到名字就承诺持久化。 |
| FUSE fsync/fsyncdir | 同步内容；datasync 非零时有只同步用户数据而非全部元数据的区分。[F2][f-flush] [F2][f-dir] | 不等于 release/forget；成功能否达到远端稳定介质，仍取决于后端履行的同步契约。 |
| 最终释放 | Windows Close/CloseFile、FUSE release 用于相应生命周期末尾；forget 又是 lookup 引用释放。[W2][w-cleanup] [D2][d-cleanup] [F3][f-low-release] [F3][f-forget] | 释放引用、写入内核缓存、提交后端、稳定介质持久化是不同里程碑。 |

**设计推论：**统一抽象至少应区分“提交缓冲写/报告错误”“同步后端”“释放打开引用”“丢弃缓存引用”。框架不能凭一次回调成功替任意远端数据库、对象存储或本地缓冲后端证明断电持久性。

## 10. 不能抹平的 POSIX / Windows 语义边界

| 边界 | 已核实差异 | 统一设计中的处理方式（设计推论） |
|---|---|---|
| 名称/大小写 | Dokan 默认大小写不敏感，可设 CASE_SENSITIVE；WinFsp 卷有 CaseSensitiveSearch、通知名称另有规范化要求；libfuse 路径与 nodeid 分层。[D2][d-options] [W3][w-params] [W2][w-notify] [F2][f-contract] | 不把大小写折叠、路径文本形式或规范化规则写死进共享对象身份。 |
| 打开共享与删除 | Dokan 显式传 ShareAccess；WinFsp 承接 Windows 共享/删除语义并可选 POSIX unlink；FUSE 区分 unlink 后对象存活与 release/forget。[D2][d-contract] [W1][w-design] [W2][w-cleanup] [F3][f-forget] | 保留 share/disposition/delete intent，不把 unlink 简写成“直接销毁后端对象”。 |
| 元数据表达 | Windows 文件属性、安全描述符、分配量与 EOF；FUSE stat、mode/owner、xattr/可选 ACL。[W2][w-security] [W2][w-size] [F2][f-high] [F4][f-acl] | 明确定义可映射、需合成、只读或不支持的属性，别伪造无损转换。 |
| 枚举/缓存/锁 | 各家的 continuation、TTL、失效通知和锁的责任划分不同，详见第 6–8 节。 | 将其表示为独立能力和策略，不强迫所有适配器接受同一套默认值。 |

### 证据不足与版本敏感之处

- 本文未证明三者有等价的逐请求取消通知、任意操作异步完成接口、通用缓存 TTL、跨机锁、事务或崩溃原子性；不将“未在所查公共接口发现”改写成“整个实现绝不支持”。
- WinFsp 的 POSIX unlink、DirectoryMarkerAsNextOffset、各类 timeout override，Dokan 的 DeletePending 字段、目录缓冲及 Notify 调用链均按固定源码基线描述；部署旧版本或后续版本时须重查。[W3][w-params] [D2][d-context] [D3][d-dir-reuse] [D4][d-notify-impl]
- libfuse 以稳定 3.18.0 为基线；协议支持、协商能力、挂载选项与 FUSE_USE_VERSION 会改变可用特性，不能仅凭“使用 libfuse 3”确定默认语义。特别是 writeback、ACL、显式通知及省略 open 等均有条件。[F4][f-common] [F3][f-low]
- 源码观察用于解释当前机制，不替代公共 API 的长期承诺；Linux 内核在线文档不是对所有历史内核的保证。本文不评价性能高低，也未运行各平台挂载实验。

## 11. 七条核心结论

1. **共有骨架是“内核接入 + 用户态请求库/派发 + 文件系统后端”**，不是“所有逻辑与所有 I/O 都在用户态”；缓存和内核生命周期仍决定可见行为。[W1][w-design] [D1][d-readme] [K1][k-overview]
2. **共享抽象应围绕名称、对象、打开实例与请求四种角色建立**；特别不能把 WinFsp 默认 node、Dokan Context、FUSE fh/nodeid 当成同一种句柄。[W2][w-context] [D2][d-context] [F4][f-fh] [F3][f-forget]
3. **创建/打开、删除检查、名称解除、清理、最终释放是不同事件**。Cleanup 后仍可能 I/O，FUSE flush/release/forget 也互不替代。[W2][w-cleanup] [D2][d-io] [F3][f-low-release] [F3][f-forget]
4. **数据正确性包含 offset、追加、EOF、分配量与元数据一致性**，不是只让 read/write 返回成功；目录枚举也必须满足各自的 continuation/缓冲契约。[W2][w-io] [W2][w-size] [D2][d-io] [F3][f-entry] [F3][f-low-dir]
5. **缓存有多个状态域：属性、名称/目录项、目录流与数据应分别分析，也不能假设配置完全独立**；TTL、失效、变化通知与脏页回写各有边界，Notify 不能跨框架按同名推断。[W3][w-params] [W4][w-cache-gate] [D4][d-notify-impl] [W4][w-notify-impl] [F3][f-inval-inode] [F2][f-config]
6. **共同需求是并发安全与可管理的失败，不是统一的 async/cancel/lock API**；libfuse high-level 同步仍可并发，low-level 才有显式延迟 reply 的核心契约，取消也不代表后端回滚。[F1][f-readme] [F2][f-thread] [W2][w-async] [K1][k-interrupt]
7. **统一层应保留平台语义与能力边界**：权限、共享/删除、错误码、刷新和释放必须分别适配；框架的存在本身不提供任意后端的授权、事务或持久性保证。此条是综合以上证据的设计推论，而非三家共同 API。

## 附录：官方来源与适用范围

| 编号 | 官方一手来源 | 本文用来证明的范围 |
|---|---|---|
| W1 | [WinFsp Design][w-design] | FSD/DLL、IRP/请求通道、缓存接入、Windows 共享/锁等整体分工。在线设计文档，不用于推断未写明的回调细节。 |
| W2 | [WinFsp 原生接口头文件][w-api] | FileContext、Create/Open、Cleanup/Close、I/O、目录、Flush、安全、派发及明确列出的异步操作。 |
| W3 | [WinFsp 卷/协议结构头文件][w-fsctl] | timeout 单位/覆盖字段、目录 marker 模式、POSIX unlink 等能力位。 |
| W4 | [WinFsp 通知派发实现][w-notify-dispatch]、[缓存失效实现][w-notify-impl]、[cached I/O 门控][w-cache-gate] | 固定提交下 Notify 的内核调用链及缓存启用条件；属于源码观察，不承诺无条件 purge 成功。 |
| D1 | [Dokan 官方项目架构说明][d-readme] | DLL/驱动与应用请求/回调的关系。 |
| D2 | [Dokan 原生接口头文件][d-api] | 操作表、Context/DeletePending、Cleanup/CloseFile、paging I/O、配置、安全和通知 API。 |
| D3 | [Dokan 目录结果填充实现][d-dir-collect]、[续读/重扫实现][d-dir-reuse] | 固定提交下 DLL 收集目录项、缓冲并交付 Windows 查询的机制。 |
| D4 | [Dokan 通知 FSCTL 处理][d-notify-dispatch]、[变化报告实现][d-notify-impl] | 所查 Notify 路径只证明 change notification，不证明 FUSE 式数据失效保证。 |
| F1 | [libfuse 官方 API 分层说明][f-readme]、[3.18.0 版本声明][f-build] | FUSE 与 libfuse 的边界，high/low-level 的路径/inode、同步/显式回复区别，版本基线。 |
| F2 | [libfuse 3.18.0 high-level 接口][f-high] | 路径、fh、回调返回值、缓存配置、hidden file、枚举两模式、flush/release/fsync、多线程、path invalidation。 |
| F3 | [libfuse 3.18.0 low-level 接口][f-low] | req 所有权、lookup/forget、inode/fh、cookie、readdirplus、reply、显式 invalidation 和 interrupt。 |
| F4 | [libfuse 3.18.0 公共结构/能力定义][f-common] | file handle 标志、writeback 默认值、POSIX ACL 与连接能力协商。 |
| K1 | [Linux 内核 FUSE Overview][k-overview] | 内核/用户态组成、/dev/fuse、挂载/权限、连接与 INTERRUPT 竞态。在线内核文档。 |
| K2 | [Linux 内核 FUSE I/O Modes][k-io] | direct/cached、write-through/writeback、page cache/mmap、O_WRONLY 产生 READ 与外部修改假设。 |
| M1/M2 | [Microsoft IRP_MJ_CLEANUP][m-cleanup]、[IRP_MJ_CLOSE][m-close] | Windows handle 引用与 FILE_OBJECT 引用终点的差别；不直接规定某个库的优化配置。 |
| M3/M4 | [Microsoft FileAllocationInformation][m-allocation]、[FileEndOfFileInformation][m-eof] | Windows allocation size 与逻辑 EOF 的不同信息类。 |

[w-design]: <https://winfsp.dev/doc/WinFsp-Design/>
[w-api]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h>
[w-context]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L167-L193>
[w-create]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L254-L345>
[w-cleanup]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L348-L421>
[w-delete]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L580-L608>
[w-io]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L423-L474>
[w-flush]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L475-L507>
[w-size]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L546-L578>
[w-dir]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L676-L705>
[w-dirbuf]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L1537-L1566>
[w-mount]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L1141-L1219>
[w-async]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L1220-L1241>
[w-guard]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L119-L148>
[w-security]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L224-L324>
[w-notify]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L1242-L1307>
[w-params]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/fsctl.h#L196-L254>
[w-fsctl]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/fsctl.h>
[w-notify-dispatch]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/src/sys/volume.c#L1517-L1577>
[w-notify-impl]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/src/sys/file.c#L2374-L2410>
[w-cache-gate]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/src/sys/create.c#L1152-L1156>
[w-status]: <https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L2151-L2161>
[d-readme]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/README.md#L82-L106>
[d-api]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h>
[d-options]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L110-L175>
[d-context]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L177-L223>
[d-contract]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L243-L296>
[d-cleanup]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L298-L338>
[d-io]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L330-L394>
[d-dir]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L410-L450>
[d-delete]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L484-L537>
[d-size]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L555-L583>
[d-lock]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L585-L620>
[d-security]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L715-L762>
[d-mount]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L823-L924>
[d-timeout]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L977-L996>
[d-notify]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L1041-L1117>
[d-dir-collect]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/directory.c#L374-L437>
[d-dir-reuse]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/directory.c#L668-L739>
[d-notify-dispatch]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/sys/fscontrol.c#L342-L379>
[d-notify-impl]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/sys/dokan.c#L462-L544>
[d-status]: <https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L1121-L1129>
[f-readme]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/README.md#L7-L24>
[f-build]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/meson.build#L1-L9>
[f-high]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h>
[f-low]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h>
[f-common]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_common.h>
[f-contract]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L333-L367>
[f-low-contract]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L180-L205>
[f-open]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L446-L516>
[f-fh]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_common.h#L37-L119>
[f-entry]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L62-L105>
[f-forget]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L240-L289>
[f-flush]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L524-L573>
[f-low-release]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L616-L705>
[f-dir]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L587-L637>
[f-low-dir]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L740-L783>
[f-dir-cookie]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1610-L1639>
[f-dirplus]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1223-L1246>
[f-config]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L129-L279>
[f-cache-flags]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_common.h#L51-L101>
[f-inval-inode]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1751-L1775>
[f-inval-entry]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1791-L1816>
[f-inval-path]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L1215-L1226>
[f-thread]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L1140-L1166>
[f-interrupt]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1986-L2014>
[f-status]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1353-L1367>
[f-mount]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L2102-L2147>
[f-loop]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L2198-L2322>
[f-lock]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse.h#L680-L711>
[f-acl]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_common.h#L362-L379>
[f-writeback]: <https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_common.h#L330-L337>
[k-overview]: <https://docs.kernel.org/filesystems/fuse/fuse.html>
[k-permissions]: <https://docs.kernel.org/filesystems/fuse/fuse.html#mount-options>
[k-interrupt]: <https://docs.kernel.org/filesystems/fuse/fuse.html#interrupting-filesystem-operations>
[k-io]: <https://docs.kernel.org/filesystems/fuse/fuse-io.html>
[m-cleanup]: <https://learn.microsoft.com/en-us/windows-hardware/drivers/ifs/irp-mj-cleanup>
[m-close]: <https://learn.microsoft.com/en-us/windows-hardware/drivers/ifs/irp-mj-close>
[m-allocation]: <https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fscc/0201c69b-50db-412d-bab3-dd97aeede13b>
[m-eof]: <https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fscc/75241cca-3167-472f-8058-a52d77c6bb17>
