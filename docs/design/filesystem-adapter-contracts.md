# ufs-shim：WinFsp、Dokan、fuser 适配契约与验收

> 设计提案。框架描述针对指定调研的固定基线；这里的映射、配置和失败策略是项目约定而非上游承诺。WinFsp、Dokan、fuser 是 shim 的平台后端；接口定义见[下游文件系统](filesystem-downstream-interface.md)及[平台后端控制接口](filesystem-backend-interface.md)。

## 1. 挂载与能力检查

| Adapter | `new` | `bind` | `mount`（真正就绪） | `unmount` / `wait` |
| --- | --- | --- | --- | --- |
| WinFsp | 初始化 DLL，按已校验的 `Config.geometry` 和能力构造 `FileSystemHost::new*`；不设置目标。 | `FileSystemHost::mount(point)` → `FspFileSystemSetMountPoint`；这是绑点，不启动 dispatcher。 | `FileSystemHost::start` → `FspFileSystemStartDispatcher`；成功后才标记就绪。 | 在控制线程 stop dispatcher、移除挂载点，排空后释放。未启动就丢弃绑定时移除挂载点，不等未启动的线程。`dispatcher_stopped` 不等于已解绑。 |
| Dokan | 检查运行时与卷要求，准备 handler/配置，不调用原生挂载。 | 保存已验证的目标，仍无原生实例，不占用系统挂载点。 | 原生所有者取得进程级 `init` 引用，持有 handler、路径和配置，调用 `FileSystemMounter::mount`（`DokanCreateFileSystem`）。该调用合并原生绑点与启动。 | 请求卸载；实例关闭和 Drop 完成后再释放借用，最后一个实例退出才允许 `shutdown`。不在请求线程 Drop 待关闭的原生实例。 |
| fuser/Linux | 从调用者要求和协商结果派生原生 `fuser::Config`，不创建 `Session`。 | 保存已验证的目标，尚未对 OS 执行挂载。 | `Session::new` 执行原生挂载与 INIT；Adapter 用已协商的 `ufs::Config` 配置原生 `KernelConfig`，不再调用下游 `init`。启动后台请求循环后才标记就绪。[F-INIT][f-session] | 控制面卸载并等待 loop/destroy 和在途请求；关闭时释放仍记录的 lookup 和 fh，不期待逐一 forget/release，不在回调线程 join。 |

**v1 开关：**

- **WinFsp**：UserContext2、精确名称比较、卷几何、RO 和完整清理通知；禁用 `post_cleanup_when_modified_only`、`post_disposition_only_when_necessary`、POSIX unlink/rename、persistent ACL 与 next-offset marker。
- **Dokan**：`CASE_SENSITIVE`、私有权限档及实际 RW/RO；不用 `ALT_STREAM` 或 `FILELOCK_USER_MODE`，不假传原生锁。
- **fuser**：`SessionACL::Owner`、`DefaultPermissions`、非 writeback、真实 fh；不启用 passthrough、export、idmap、ACL、no-open 或 readdirplus。

RW Windows 须有可信授权与 share、真实分配量和无失败删除发布，少一项就拒绝。`RequireStable` 的作用域在准备时核验，需要 INIT 确认的条件到启动时再确认。适配 crate/feature 可分开编译。Dokan 的 `delete_pending`、fuser 的 `Owner`、请求身份类型与 `remaining_capacity` 在其他版本可能不同；按固定基线接线，差异留在 Adapter。v1 不依赖 `statx/tmpfile/syncfs`。[N1][n1] [N3][n3] [R0][r0] [版本基线][rbase] [W-Create][w-create] [W-Host][w-host] [D-Host][d-host] [F-Start][f-start]

### 配置投影

`VolumeOptions` 为调用者要求；`ufs::Config` 为 `init` 回写、校验后的结果。Adapter 由二者派生自己的原生配置。可预检的字段在原生绑点或启动前检查；只有内核握手才能确定的条件在 `mount` 完成前确认。失败不改写已冻结的 `Config`，也不降档。

| 公共输入或结果 | WinFsp | Dokan | fuser/Linux |
| --- | --- | --- | --- |
| `options.mode` | `VolumeParams::read_only_volume` 与 Shim 只读门控一致。 | `MountFlags::WRITE_PROTECT` 与 Shim 只读门控一致。 | `MountOption::RO/RW` 与 Shim 只读门控一致。 |
| `options.dispatch` | Adapter 选择 guard 和 dispatcher，可用 `CoarseGuard` 辅助 `Serial`。 | 可用 `single_thread` 辅助 `Serial`。 | 可用 `n_threads = Some(1)` 辅助 `Serial`，`clone_fd` 留在 Adapter。 |
| `geometry.sector_bytes`、`allocation_unit_bytes` | 受检填 `SectorSize`；分配单位除以扇区大小后受检填 `SectorsPerAllocationUnit`。 | 受检填 `MountOptions.sector_size` / `allocation_unit_size`，均以字节计。 | 不协商 Windows 扇区；v1 以分配单位填 `statfs.bsize/frsize`，容量按该单位换算，不向上取整。 |
| `geometry.label`、`max_name_bytes` | 卷标经 UTF-16 容量检查后由 `get_volume_info` 回复；名称上界按 `MaxComponentLength` 的原生单位投影。 | 卷标与原生名称上界由 `VolumeInfo.name/max_component_length` 回复。 | `statfs.namelen` 使用 UTF-8 字节上限；不把卷标填入 `FSName` 或 `Subtype`。 |
| `capabilities` | RW 要求 `AtomicWithPreparedUnlink`、可修改真实分配量、可信授权与 share。 | RW 要求同样的写入、删除、分配和授权语义；`fs_flags` 只报告实际启用的功能。 | RW 至少要求 `Atomic`；实现可写不等于开启 writeback、passthrough 或其他 INIT 位。 |
| `options.durability` | `RequireStable` 检查文件与卷 flush 所需的稳定作用域。 | `RequireStable` 检查 `flush_file_buffers` 所需的稳定作用域。 | `RequireStable` 检查 `fsync/fsyncdir` 所需的稳定作用域；`flush` 不是持久化屏障。 |
| `limits.request_bytes` | Shim 在调用实现前检查回调的数据长度；不映射到 IRP 队列容量。 | Shim 在调用实现前检查回调的数据长度；不映射到 `timeout` 或线程数。 | RW 在原生 INIT 中把 `max_write` 限在已协商上限内；原生最小值高于协商上限时拒绝。读写仍由 Shim 检查，不能把 `max_write` 当读上限或后台队列深度。 |
| `limits.live_refs`、`limits.native_scan_*` | Adapter 向 `session` 预留保活、目录页、原生续读记录和编码的额度。 | 同左，Dokan 原生请求缓冲参数独立配置。 | 同左，`max_background` / `congestion_threshold` 独立配置。 |
| `limits.view_*` | `session` 在开始扫描前给下游视图分配 `ScanBudget`。 | 同左。 | 同左。 |

- **名称与容量。** Windows 两端选择可覆盖公共名称集合的原生长度上界，按各自 UTF-16 单位编码；实际名称还要由 Shim 校验 UTF-8 字节上限。不可表示的几何或原生卷标不能用截断修补。卷标只在有该字段时报告。动态容量取自 `Filesystem::space`，不从几何或限额推算。
- **派发。** 每个平台的应用请求都经过 `session`。`Serial` 保证同一挂载同时最多有一个应用请求进入下游。线程数量与请求顺序由运行环境和调度决定。`Filesystem` 仍须满足 `Send + Sync`。
- **原生参数私有。** WinFsp 的 IRP 容量/缓存超时、Dokan 的请求超时/安全描述符、fuser 的 readahead/后台队列/能力位各有不同含义，留在各 Adapter；私有挂载、大小写规则及 v1 不支持的功能不因声明而放宽。

来源：[WinFsp 卷参数][w-params]、[原生卷字段][w-fsctl]、[WinFsp guard][w-guard]；[Dokan 挂载配置][d-mount-opts]、[Dokan 卷信息][d-volinfo]；[fuser 挂载选项][f-options]、[派发循环][f-loop]、[KernelConfig][f-kernel-config]、[statfs][f-statfs]。

### 库内选择与回退

`new` 创建 `Mount`，`bind` 与 `mount` 借用同一个对象并更新内部状态；Adapter 不把原生实例或新的控制句柄交给调用者。

| 阶段 | 库内决策 |
| --- | --- |
| `new` | 读取 `VolumeOptions` 的要求，用库侧上限初始化 `Config.limits`，再调用一次下游 `Filesystem::init`。校验几何、能力及限额；失败时不创建原生卷。成功后冻结 `Config`，按 OS、构建、版本和能力筛选候选。Windows 优先 WinFsp，Linux 仅 fuser。仅可跳过确定不可用或不匹配的候选；无合适候选时附各项排除原因。 |
| `bind` | 以目标形状与候选支持的类型确定最终 Adapter。可在执行任何原生绑点/启动前因候选不支持目标而换用 Dokan；只保留选中者的资源，不改目标或降档。目标占用、拒绝访问或其他原生失败是本阶段错误，不是回退理由。WinFsp 可能已发布名称；Dokan/fuser 则到启动时才由 OS 判定该路径是否可挂载。首次原生绑点或启动后，该对象不再切换 Adapter。 |
| `mount` | 固定 Adapter，按冻结的 `Config` 准备回调与准入预算后启动。原生握手可用更严格的上限，不得放宽或改写协商结果。INIT、后台启动或其他原生失败时回收本次资源、撤销绑定；清理未完成则保留所有权并禁止重绑。原生就绪后把同一对象标记为运行中并返回 `Ok(())`。 |

**Windows 装载前提。** 缺少未选候选的 DLL 时必须仍能进入选择代码。WinFsp Rust 封装有 delay-load 构建辅助；Dokan 的 `dokan-sys` 构建脚本链接原生 DLL 的导入库。双候选构建需要从内部延迟装载或隔离，并验证能报告缺 DLL/版本不符；做不到不能宣称自动回退。构建包含哪些实现与运行时选中哪个实现分开。[W-Build][w-build] [D-Build][d-build]

`unmount` 直接撤销尚未启动的绑定；已运行时发起停机，`wait` 确认原生终止与排空后才允许同一对象重新 `bind`。停止接入、请求排空、原生终止和释放是不同事件。已接受的请求按实际协议回复；断开时继续清理引用，不伪造成功。没有原生确认的删除计划只撤销。WinFsp pending 仅限指定 I/O、Dokan 超时可能导致卸载、fuser 可延迟消费自有 `Reply`；都不意味着已派发给下游的操作可取消。v1 不延长 native buffer 借用、不启动通用异步 runtime。[N1][n1] [N4][n4] [R0][r0] [F-Reply][f-reply]

## 2. 身份、权限和打开

### 授权证据不能跨端伪造

- **WinFsp**：必须实现 `get_security_by_name`，即使没有可编辑 ACL。它是供 FSD 检查的名称安全探查：返回属性、按需填自相对 SD/长度；不能把探查带来的上下文当数据打开许可。私有档用挂载所属账户的受限描述符（按策略才给系统账户访问），不使用允许任意主体的 NULL DACL，也不盲信来宾自带安全字段。`Create/Open` 只把 FSD 的实际 `GrantedAccess` 当已审查权利，并利用 FSD 的共享检查，不捏造 `ShareAccess`。按名字和按打开的安全查询均从同一私有档按原生契约返回 SD（含大小探测）；所有对象用同档，不能通过两次独立回调去猜细粒度 ACL 已绑定到同一对象。拒绝写 ACL；细粒度 ACL 需要另证检查与对象身份不会在 rename/替换期间错配。[W-原生安全/打开][w-security] [W-Rust][w-rust]
- **Dokan**：`DesiredAccess` 是申请，不是授权。可获取的请求者 token 对照受限 SD 做 AccessCheck，并把成功证据绑定到打开；取 token 受实际回调和版本约束，拿不到可信证明就拒绝，不以服务进程账号代替。结构化 `ShareAccess` 单独交 `Filesystem`，由该实现与节点已有前台许可做双向 Read/Write/Delete share 检查。路径型操作若需授权而无可信身份或打开权利，一律拒绝，不为便利偷用服务身份。[D-Rust][d-rust] [D-Info][d-info] [D-Create][d-create]
- **fuser**：Owner 范围加内核 `DefaultPermissions` 是 v1 的启用条件，不把 allow_other 当权限检查。回复真实 mode/owner；拒绝 ACL、setuid/setgid/sticky 特殊 mode 位、设备节点与越权属性更改；有效 mode 按协商语义处理 umask，只应用一次。创建所有者（快照中专用 `Owner`）不等于请求身份；不协商 idmap，缺足够证据则拒绝。父目录搜索、写入/删除权限不可用“只要目标文件可写”代替。[F-内核权限][f-permissions] [F-Rust][f-rust] [F-Config][f-config]

Adapter 只把验证后的授权证据交给 `Filesystem`，不传递 raw token。普通 I/O 使用已允许的 `Handle` 权限；OS 的 paging/mapping 请求由 Adapter 按已验证上下文判定，不仅凭 PID、回调名字或 NoCache 位提升权限。Windows 私有档与 FUSE mode 不是等价 ACL；原生集成未通过不交付该模式。[N4][n4]

### 打开、更新与 I/O 对照

**副作用前预留可回复资源。** 对 open/create/mkdir 等可能提交修改且需要回传对象的操作，Adapter 先分配可恢复失败的 context、inode/fh 和记账槽位预算，校验名称/输出投影；`Filesystem` 再做授权和单次提交。获得结果后把这些槽位绑定到真实身份，按原生要求回填。回复丢失不同于事务失败：不可在发送不确定时回滚已提交的创建，也不可自动重试原生变更。进程 OOM、驱动断开等严重故障独立处理。

| 语义 | WinFsp | Dokan | fuser |
| --- | --- | --- | --- |
| 路径/属性查询 | `get_security_by_name`、按句柄的 `get_file_info` → `inspect`，校验输出长度。 | `get_file_information` 优先用 context；确属名称操作且授权后才用路径，无 context 的数据 I/O 不重新 open。 | `lookup(parent, name)`、`getattr(ino, fh?)` → `inspect`。既有 fh 优先；缺 fh 才走保活节点。 |
| 创建或打开 | `create/open` 分别构造 `OpenIntent`；`overwrite` 用现有打开作 `OverwriteReset` patch，不能再 open。Context 与 FileInfo 来自同次结果。 | `FILE_OPEN/CREATE/OPEN_IF/OVERWRITE/OVERWRITE_IF` 的五种处分映成 `OpenMode`；保留实际 `Created`/旧对象，由包装桥根据 `new_file_created` 处理 collision 成功特例。拒绝 `FILE_SUPERSEDE`，不当 truncate。 | `open/opendir` 用已知节点；`create` 用命名位置，回复节点和 fh；`mkdir/普通 mknod` 用 `NamespaceEdit::Create`，无隐式 open。未协商 atomic O_TRUNC 时使用内核属性路径，不按残留 flag 再次截断。 |
| 改名 / 改属性 | `rename` 按打开捕获的 `LinkId` 校验原件；`set_basic_info/set_file_size` → 原子属性 patch，填回 FileInfo。 | `move_file` 也需可靠源绑定，始终保活已打开对象。属性、时间、EOF、allocation 分离；未实现 `DisableUpdate/ResumeUpdate` 时明确拒绝，不当时间值。 | `rename` 保留默认 Replace、`NOREPLACE`；拒绝 EXCHANGE/WHITEOUT。`setattr` 用一个带可选字段的 patch，不分成可部分成功的多步。 |
| 偏移读/写 | `write_to_eof` → Append，`constrained_io` → KeepEof；FileInfo 取自本次 `WriteOutcome`。读区分 EOF/零长，按实际量回。 | 先识别合法追加哨兵/标志，再受检转换 signed offset。`paging_io` 写不扩 EOF，`no_cache` 不是 paging。 | 非 writeback 档按已接受的 `O_APPEND` 原子追加，其他使用 offset。缓存读除 EOF 足量，写完整有效范围或失败，仅回复实际初始化的字节/数量。 |
| 同步 | `flush(Some(ctx))/flush(None)` 对打开/卷执行 `DataAndMetadata`；原生需回填时，按打开对象补属性。 | `flush_file_buffers` 同步，不释放 Context。 | `flush` → `ReportWriteErrors`，可多次且不销毁；`fsync/fsyncdir` 按打开类型及 datasync 选级别；普通挂载不依赖 `syncfs`。 |
| 卷信息 | `get_volume_info` 报告卷标与动态容量。 | `VolumeInfo` 和 `DiskSpaceInfo` 分别报告卷属性与动态容量。 | `statfs` 根据分配单位、名称长度与动态容量构造。见[配置投影](#配置投影)。 |

依据：[N2][n2] [N3][n3] [N4][n4] [R0][r0] · [W-Rust][w-rust] [W-Write][w-io] [D-Rust][d-rust] [D context 填充与复用][d-open] [D 原生 I/O][d-io] [F-Rust][f-rust] [F-IO][f-io]。

## 3. 终止事件、删除许可及保活

| 原生事件 | 状态变化 |
| --- | --- |
| WinFsp `cleanup` / Dokan `cleanup` | 释放本次打开的 `ClientLease`（仅 Dokan 显式 share 或实现自己的前台许可）；只有原生删除信号才拿发布票据。共享许可释放与后续可接的 paging I/O 分开，继续保留对象和已授权 I/O 所用上下文。WinFsp 不主动省略未修改的 Cleanup。 |
| WinFsp `close` / Dokan `close_file` | 撤下 Context，不再收此打开的新请求；最后一个在途引用退出才 Drop `Handle`。Dokan 复用可能直接 Drop 旧 context，RAII 做同样的资源清理，**不**用 Drop 发布删除。遗漏的前台许可最终也释放。 |
| fuser `release/releasedir` | 撤下带代际的 fh，等待在途克隆耗尽，按协议消费 Reply。不减少 lookup，不做 fsync。 |
| fuser `forget(ino, nlookup)` | 只减 inode 的 lookup，不回复普通结果、不动 fh；默认批量路径调用 `forget`。无链接但有 lookup/pin 仍按 ino 使用；不认识的 inode 或下溢报告协议错误，不无符号回卷。 |

**Windows 删除是两段式**（v1 非 POSIX unlink 模式）。WinFsp `set_delete(true)`、Dokan `delete_file/delete_directory` 在可失败阶段准备；收到撤销只撤本意图。`FILE_DELETE_ON_CLOSE` 必须在 create/open 完成准备，因为不保证另有检查回调。按 `(LinkId, NodeId)` 跟踪当前有效的意图票据，`Filesystem` 对同一绑定维持唯一删除预留，并对新发起的按名打开返回 `DeletePending`。最终信号可能来自同绑定的其他既有打开。审批、撤销、最终信号由同一状态机串行；同一意图重复检查幂等，其他打开仍须单独审批。初始 delete-on-close 与后来可撤销的 disposition 分别记录，不能用一次撤销抹掉另一个有效理由。Dokan 读 `delete_pending()`，WinFsp 读 cleanup delete 标志。没有有效票据却收到删除信号，记录契约错误、退出或降级，不按当前 pathname 试删。[N2][n2] [W-Delete][w-delete] [W-Cleanup][w-clean] [D-Delete][d-delete] [D-Cleanup][d-clean]

~~~rust
/// 作用：释放 Windows 前台许可，只为确认的删除事件发布已获批的票据。
/// 来源：N2、W-Cleanup、D-Cleanup、D context 复用。消费一次是本项目策略。
fn on_windows_cleanup(
    state: &WindowsCleanupState,
    opened: &OpenRecord,
    native_delete: bool,
) {
    let event = state.take_cleanup_effects(
        opened,
        native_delete,
    );

    // 此时不再持有 Adapter 表锁；event 不含数据句柄。
    drop(event.client_lease);

    match event.removal {
        CleanupRemoval::None => {}
        CleanupRemoval::Approved(ticket) => {
            ticket.publish();
        }
        CleanupRemoval::MissingApproval => {
            state.mark_degraded(
                opened.link_id(),
            );
        }
    }
}
~~~

`WindowsCleanupState` 属于 Adapter。`take_cleanup_effects` 移交令牌并登记去重状态，随后在表锁之外发布票据。`Filesystem` 持续保护待删绑定直到票据发布或撤销。未带删除标志的 Cleanup 不发布；同绑定还有可接事件的 Context 时保留其他有效意图。明确撤销时仅 Drop 对应的票据；最后 Context 关闭仍未观察到发布信号才撤销剩余计划。成功发布后其余同绑票据只释放、不再发布；强制退出同理，不能把 Drop 当作虚构的原生批准。WinFsp 已有对象的 Open 和后续 Overwrite 可能是两个原生步骤：后段用原打开做原子 patch；若 Overwrite 失败，不留下成功打开/覆盖才有效的删除意图。不能为三端伪造同一个原生回调序列。

**fuser inode 与 fh 表**是 Adapter 的状态。根映射为 1；inode 不在活跃会话别名；fh 用世代或不复用的分配，核对 ino 与 kind。`lookup/create/mkdir` 等发正 entry reply 前预登记 lookup；发送前可确定失败则撤未发布登记。公开 `ReplyEntry/ReplyCreate` 消费回复但不给发送结果；可能未送达时保守保活到 forget 或断开，设预算，不猜测回滚已提交变更或重用编号。普通 `readdir` 不增 lookup，仅提供目录记录中的 inode；将来若做 readdirplus，只为实际装入回复的普通条目登记，遵守 dot/dotdot 例外。[F-Forget][f-forget] [F-Rust][f-rust] [F-Reply][f-reply] [F-entry][f-entry] [F-DirPlus][f-dirplus]

## 4. 把同一个目录视图投影到不同协议

| Adapter | 续读与缓冲协议 | 正确性要求 |
| --- | --- | --- |
| WinFsp | 本档使用**文件名 marker**，按扫描顺序找严格位于其后的项，用 WinFsp 填充助手装入原生 buffer。 | NULL marker 从首项开始；满缓冲不吃掉没装入的项，真正排完才写 EOF。v1 同一打开使用一个视图，重开看新视图。有效 marker 不要求是现存条目，按该视图排序找第一个大于它的项；已发位置可缓存，未知时扫描有界视图。格式错误的 marker 报错，不回首项。Pattern 交框架已验证的默认过滤。 |
| Dokan | 走 `find_files` 填充闭包，由 DLL 匹配/收集并分批交 Windows；无需伪造 off。一次 FindFiles 可逐页读下游视图。 | 仅用 pattern 入口有文档的 NOT_IMPLEMENTED fallback；不能掩盖真实 I/O 失败。`FillDataError` 按原生满载/错误处理，不把提前中止标完整。预算包括 DLL 收集所需的条目数。 |
| fuser | `opendir` 建立视图；cookie 0 是开始，其余为装入的条目之后的位置，只对相同 fh 有效。`ReplyDirectory::add` 返回 true 表示这条没装入。 | 不以活目录的数组下标/字节位置当 cookie。dot/dotdot 用 `StartedScan.directory/parent`；根的父为根，不传给普通 `Name` 验证，也不据此添加 lookup 计数。Windows 是否需要投影点项由对应原生约定决定。首项也装不下时明确预算/参数错误，不回空成功骗内核结束。 |

~~~rust
/// 作用：向 fuser 回复装入一页；只有装入记录的 cookie 才能续读。
/// 来源：N5、F-Dir；完整回调持有请求 lease，并且只消费一次 Reply。
fn append_fuse_directory_page<N>(
    reply: &mut ReplyDirectory,
    cursor_map: &mut CursorMap,
    page: &DirPage<N>,
) -> FsResult<DirectoryProgress> {
    for item in &page.items {
        let pending = cursor_map.reserve(
            item.after,
        )?;

        let full = reply.add(
            project_inode(item.entry.id),
            pending.cookie(),
            project_file_type(item.entry.attrs.kind),
            item.name.as_os_str(),
        );

        if full {
            // 未发布的保留 Drop；下一次仍应看到这一项。
            return Ok(DirectoryProgress::BufferFull);
        }

        pending.publish();
    }

    Ok(DirectoryProgress::PageConsumed)
}
~~~

完整回调循环到满、错误或 EOF；buffer 满且已有项时返回刚装入的前缀。真正错误可以消费 error reply；已装入但未发送的游标映射可保守保留到关目录，受同一预算约束。已有 cookie 可在该流内重读，与并发名称变更脱钩。可用稳定序号计算代替逐项哈希表，但仍要检查视图身份/范围。[N5][n5] [W-Dir][w-dir] [D-Dir][d-dir] [F-Dir][f-dir] [F-Cookie][f-cookie]

## 5. 错误与同步回译

这张表是默认起点，不替代每个操作的协议规则。目录缓冲、探测 SD 长度、EOF 与打开实际处分走各自结果通道，不从一张 `io::Error` 表猜全部含义。

| 领域结果 | Windows NTSTATUS | Linux fuser |
| --- | --- | --- |
| 缺叶子 / 缺父级 | `STATUS_OBJECT_NAME_NOT_FOUND` / `STATUS_OBJECT_PATH_NOT_FOUND` | `ENOENT`；中间存在但非目录另用 `ENOTDIR` |
| 存在冲突 | `STATUS_OBJECT_NAME_COLLISION`；Dokan 条件打开成功的同名状态由桥处理 | `EEXIST` |
| 目录非空 / 类型不符 | `STATUS_DIRECTORY_NOT_EMPTY` / `STATUS_NOT_A_DIRECTORY`、`STATUS_FILE_IS_A_DIRECTORY` | `ENOTEMPTY` / `ENOTDIR`、`EISDIR` |
| 权限、共享、待删除 | `STATUS_ACCESS_DENIED`、`STATUS_SHARING_VIOLATION`、`STATUS_DELETE_PENDING` | `EACCES`；后二者不属本 POSIX 档正常语义 |
| 失效对象 / 打开 | 绑定失效用对应路径错误；无效打开用 `STATUS_INVALID_HANDLE` | `ESTALE` / `EBADF` |
| 无效名称、参数、游标 | `STATUS_OBJECT_NAME_INVALID`、`STATUS_INVALID_PARAMETER` 等按操作判断 | `EINVAL` 或 `ENAMETOOLONG` 等具体错误 |
| 不可写 / 容量 / 引用预算 | `STATUS_MEDIA_WRITE_PROTECTED` / `STATUS_DISK_FULL` / `STATUS_INSUFFICIENT_RESOURCES` | `EROFS` / `ENOSPC` / 相应资源错误（如 `ENOMEM`） |
| 未实现 / I/O 失败 | 一般 `STATUS_NOT_SUPPORTED` / `STATUS_IO_DEVICE_ERROR`；规定回退时用专门状态 | 一般 `EOPNOTSUPP` / `EIO`；`Reply::error` 用正值 `Errno`；仅明确允许回退/默认时发 ENOSYS |

EOF 按 read 的 `count/at_eof`、请求长度与原生契约处理；不能丢已读前缀，零长度不错误化。FUSE 不回传未初始化的内容。同步只在 `AllowVolatile` 档能把 `Volatile` 回成原生成功，不能把明确失败降级为成功。void Cleanup/Close 可出诊断，但不能在无关请求中伪造结果。[N3][n3] [N4][n4] [R0][r0] [F-IO][f-io] [F-Flush][f-flush]

## 6. 缓存与 v1 不做的映射

- 不做“所有端同一 TTL”。fuser 分开配置 attr/entry（初始保守为零），采用 write-through，不设 keep-cache/passthrough；**零 TTL 不关页缓存**。WinFsp 非无限 FileInfoTimeout 会影响 FSD cached I/O 资格，不承诺这个档的 mmap 等同 Linux。Dokan 依自己的缓存/流状态收请求，不捏造同义 TTL。v1 所有数据变更来自这一挂载，不借用内核缓存证明支持带外写入。[N3][n3] [F-IO][f-io]
- 以后可独立协商名称、属性、数据失效；不发布一个通用 `notify_changed()` 成功即全缓存失效的方法。WinFsp 定时通知、Dokan change report、fuser inode/entry invalidation 的覆盖和回写约束不同。[N3][n3] [R0][r0]
- 不生硬转换 SD、NTFS stream/EA/reparse、POSIX ACL/xattr、O_TMPFILE、range copy 或锁 owner。不宣传未实现的扩展；需要扩展的请求在提交前拒绝。[N4][n4] [R0][r0]

## 7. 按接口验收

下表列出完整验收目标。提案阶段的常驻用例范围见[代码排布](code-layout.md#4-测试放在哪里)。

| 层次 | 测试从哪里发起 | 最小可判定结果 |
| --- | --- | --- |
| 公共合同（不挂载） | 对测试提供的 `Filesystem` 实现按对应能力档运行同一组用例 | 同名替换有新 ID，旧 open 仍读旧对象；CreateNew 竞争仅一个成功，拒绝的 share 不截断；视图不因插入/删除改变续读；并发 append 不覆盖，KeepEof × truncate 不扩长；下游视图额度或文件系统配额不足时报告相应错误；同步档如实反映。 |
| 配置协商 | 用同一入口传 `VolumeOptions`，由测试实现回写 `Config` 或拒绝 | 协商仅一次；`config()` 可见库提供或由实现收紧的限额，以及实际声明的能力。超过库给出的上限、缺几何或能力不能满足要求时拒绝；未经校验不建原生卷、不降档。候选回退、重绑以及 fuser 原生 INIT 均不重调下游 `init`。 |
| 配置投影 | 不装驱动测试三端的参数构造与原生 INIT 模拟 | 给定相同的卷属性，检查扇区/分配单位以及 `statfs` 换算；覆盖多字节名称、原生字段溢出、RW 的 FUSE 写入下界和 RO 标志。无效输入不静默截断、不启用无关功能。 |
| 三阶段挂载与回退 | 在同一个 `Mount` 上调用 `bind`、`mount`、`unmount` 和 `wait`，注入失败或提前 Drop | `new` 不绑点，`bind` 不启动应用 I/O；WinFsp 撤销未启动的绑定后不残留挂载点，Dokan/fuser 未启动就不占系统目标。乱序调用无原生副作用；只在原生绑点/启动前回退。失败不移走挂载对象、不降档；清理完成后可重绑，排空前不可重绑。 |
| 原生翻译（不装驱动） | 测试输入 Adapter 的真实翻译接口，接故障可控的 `Filesystem` | `create → cleanup → paging write → close`、重复 cleanup、context reuse、撤销删除和 delete-on-open；FUSE 重复 flush、release/forget 交换、batch forget、满 buffer 不前移、送达不确定时保活。 原生投影总额度用尽时报告资源错误。按 op 核对正 errno、Dokan collision 成功和 Windows EOF 行为。 |
| 驱动集成（各自真挂载） | Windows 分别 WinFsp、Dokan；Linux fuser；对同一个 `Filesystem` 实现跑应用场景 | 启停/重挂、命名和打开对象、普通并发 I/O、目录分页、只读、受限用户拒绝、缓存档；`Serial` 下以并发应用请求验证下游入口不重叠。映射 I/O 仅测启用且可验证的档。协商未知能力时明确拒绝，不能靠静态源码推断已通过。 |

先用测试用的下游 `Filesystem` 实现验证无驱动合同和请求派发，再用 fuser 接 inode/fh/目录；随后加入 WinFsp 与 Dokan 的授信、共享、预留删除和生命周期测试。对应平台未通过实际测试前，不称为已支持。

### 来源索引（注释中的编号）

- **N1 / N2 / N3 / N4 / N5**：[原生挂载与完成][n1]、[身份、打开、清理和删除][n2]、[I/O、缓存与通知][n3]、[权限、错误及持久化][n4]、[目录枚举][n5]。
- **R0**：[Rust 三端清册对照][r0]；版本见[基线说明][rbase]。
- **W**：[同步回调][w-rust]、[创建 Host][w-create]、[设置挂载点与启动][w-host]、[卷能力][w-params]、[原生安全][w-security]、[原生删除][w-delete]、[原生 Cleanup][w-clean]、[原生 I/O][w-io]、[原生枚举][w-dir]。
- **D**：[handler][d-rust]、[mounter 生命周期][d-host]、[打开桥][d-open]、[请求字段][d-info]、[原生 Create][d-create]、[原生 Cleanup][d-clean]、[原生 I/O][d-io]、[原生目录][d-dir]、[原生删除][d-delete]。
- **F**：[Filesystem][f-rust]、[Session 创建与启动][f-start]、[INIT][f-session]、[配置][f-config]、[回复状态与发送][f-reply]、[entry payload][f-entry]、[目录 buffer][f-dir]、[libfuse cookie][f-cookie]、[libfuse readdirplus][f-dirplus]、[libfuse forget][f-forget]、[libfuse flush/release/fsync][f-flush]、[Linux FUSE 权限][f-permissions]、[Linux I/O 模式][f-io]。

[n1]: ../research/user-mode-filesystem-common-designs.md#L18-L54
[n2]: ../research/user-mode-filesystem-common-designs.md#L56-L91
[n3]: ../research/user-mode-filesystem-common-designs.md#L93-L136
[n4]: ../research/user-mode-filesystem-common-designs.md#L138-L177
[n5]: ../research/user-mode-filesystem-common-designs.md#L107-L116
[r0]: ../research/rust-userspace-filesystem-api-inventory.md#L330-L362
[rbase]: ../research/rust-userspace-filesystem-api-inventory.md#L5-L15
[w-rust]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/context.rs#L52-L424
[w-create]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L240-L325
[w-host]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L350-L451
[w-build]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/build.rs#L20-L56
[w-params]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/volumeparams.rs#L9-L186
[w-fsctl]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/fsctl.h#L194-L276
[w-guard]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L73-L143
[w-security]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L224-L324
[w-delete]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L580-L608
[w-clean]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L348-L421
[w-io]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L423-L474
[w-dir]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L676-L705
[d-rust]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system_handler.rs#L13-L484
[d-host]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L193-L310
[d-mount-opts]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L27-L139
[d-volinfo]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/volume_info.rs#L7-L33
[d-build]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/build.rs#L132-L151
[d-open]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/operations.rs#L26-L88
[d-info]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/operation_info.rs#L15-L165
[d-create]: https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L243-L296
[d-clean]: https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L298-L338
[d-io]: https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L330-L394
[d-dir]: https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L410-L450
[d-delete]: https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L484-L537
[f-rust]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L632-L1394
[f-start]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L166-L259
[f-session]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L364-L513
[f-config]: ../research/rust-userspace-filesystem-api-inventory.md#L258-L260
[f-options]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/mount_options.rs#L7-L76
[f-loop]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L280-L330
[f-kernel-config]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L386-L623
[f-statfs]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L475-L506
[f-reply]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L104-L161
[f-entry]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L220-L278
[f-dir]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L722-L847
[f-cookie]: https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1610-L1639
[f-dirplus]: https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L1223-L1246
[f-forget]: https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L240-L289
[f-flush]: https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L616-L705
[f-permissions]: https://docs.kernel.org/filesystems/fuse/fuse.html
[f-io]: https://docs.kernel.org/filesystems/fuse/fuse-io.html
