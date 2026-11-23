# ufs-shim：下游 Rust 文件系统接口

> 设计提案，尚未实现。目标是**同一套文件系统语义**可挂到 WinFsp、Dokan 或 Linux fuser，而不是三套操作表的并集，也不承诺三个 OS 上同一个应用操作生成相同回调。另见[平台后端接口](filesystem-backend-interface.md)和[三端适配契约与验收](filesystem-adapter-contracts.md)。

## 1. API 树与流程图

~~~text
ufs-shim 公开 API 树
├── §3 下游调用：挂载主路（下游主动调用的函数）
│   ├── Mount<F>
│   │   ├── new(filesystem, options) -> Result<Mount<F>, MountError>
│   │   ├── bind(&mut self, mount_point) -> Result<(), MountError>
│   │   ├── mount(&mut self) -> Result<(), MountError>
│   │   └── config / unmount / wait
│   ├── VolumeOptions { mode, durability, dispatch }
│   └── DispatchPolicy { Auto, Serial }
├── §2 下游实现：trait 与函数（下游必须提供实现）
│   ├── trait Filesystem：type Node / type Handle / type DirScan + 12 个方法
│   │   ├── init / inspect / open / edit_namespace / prepare_unlink
│   │   ├── set_attrs / read / write / begin_scan
│   │   └── read_dir / sync / space
│   ├── trait PreparedUnlink（open 与 prepare_unlink 交给库，Adapter 调 publish）
│   └── Config { options(), limits, geometry, capabilities }
│       ├── VolumeGeometry { label, sector_bytes, allocation_unit_bytes, max_name_bytes }
│       ├── MountLimits { request_bytes, live_refs, view_items, view_bytes, native_scan_items, native_scan_bytes }
│       └── FilesystemCapabilities / WriteSupport
└── §4 辅助函数与辅助定义（方法的入参、返回值与构造辅助）
    ├── Name::parse、ClientLease::from_guard（辅助函数）
    ├── 地址、对象和句柄：NodeId、LinkId、DirCursor、NameAt、NodeAddress、Target、Entry、Opened、OpenIntent
    ├── 查找、命名和打开：OpenMode、NamespaceEdit、NamespaceResult
    └── 元数据、I/O、扫描与同步值：AttributePatch、SizeUpdate、TimeUpdate、WriteAt、Growth、WriteIntent、
        ReadOutcome、WriteOutcome、ScanBudget、StartedScan、DirItem、DirPage、SyncTarget、SyncLevel、SyncReceipt
~~~

~~~text
Time flows down.  ─ call/request;  ═ result/event.

┌───────────────────────────────────────────────────────────────────────────────────────────────┐
│  01  SETUP: NEW / BIND / MOUNT                                                                │
├───────────────────────┬───────────────────────┬───────────────────────┬───────────────────────┤
│       DEVELOPER       │       UFS-SHIM        │        SYSTEM         │      APPLICATION      │
│ mount code + FS impl  │   library / adapter   │      OS / driver      │ mounted volume client │
├───────────┬───────────┴───────────┬───────────┴───────────┬───────────┴───────────┬───────────┤
│           │Mount::new(fs, options)│                       │                       │           │
│           ├──────────────────────▶│                       │                       │           │
│           │ fs.init(&mut config)  │                       │                       │           │
│           │◀──────────────────────┤                       │                       │           │
│           │  Ok(()) [Config set]  │                       │                       │           │
│           ╞══════════════════════▶│                       │                       │           │
│           │                       │ create host (WinFsp)  │                       │           │
│           │                       ├──────────────────────▶│                       │           │
│           │                       │     host created      │                       │           │
│           │                       │◀══════════════════════╡                       │           │
│           │    Mount (unbound)    │                       │                       │           │
│           │◀══════════════════════╡                       │                       │           │
│           │                       │                       │                       │           │
│           │   host.bind(point)    │                       │                       │           │
│           ├──────────────────────▶│                       │                       │           │
│           │                       │  set mount point (W)  │                       │           │
│           │                       ├──────────────────────▶│                       │           │
│           │                       │    mount point set    │                       │           │
│           │                       │◀══════════════════════╡                       │           │
│           │    Ok(()) [bound]     │                       │                       │           │
│           │◀══════════════════════╡                       │                       │           │
│           │                       │                       │                       │           │
│           │     host.mount()      │                       │                       │           │
│           ├──────────────────────▶│                       │                       │           │
│           │                       │ native mount / start  │                       │           │
│           │                       ├──────────────────────▶│                       │           │
│           │                       │   ready / handshake   │                       │           │
│           │                       │◀══════════════════════╡                       │           │
│           │   Ok(()) [running]    │                       │                       │           │
│           │◀══════════════════════╡                       │                       │           │
│           │     host.config()     │                       │                       │           │
│           ├──────────────────────▶│                       │                       │           │
│           │        &Config        │                       │                       │           │
│           │◀══════════════════════╡                       │                       │           │
├───────────┴───────────────────────┴───────────────────────┴───────────────────────┴───────────┤
│  W = WinFsp. Dokan and fuser defer native attachment to mount().                              │
│  A stage may fail. No adapter switch once native binding or startup begins.                   │
└───────────────────────────────────────────────────────────────────────────────────────────────┘

┌───────────────────────────────────────────────────────────────────────────────────────────────┐
│  02  RUNTIME: READ (CACHE MISS)                                                               │
├───────────────────────┬───────────────────────┬───────────────────────┬───────────────────────┤
│       DEVELOPER       │       UFS-SHIM        │        SYSTEM         │      APPLICATION      │
│    Filesystem impl    │   library / adapter   │      OS / driver      │ mounted volume client │
├───────────┬───────────┴───────────┬───────────┴───────────┬───────────┴───────────┬───────────┤
│           │                       │                       │  read() / ReadFile()  │           │
│           │                       │                       │◀──────────────────────┤           │
│           │                       │  native read request  │                       │           │
│           │                       │◀──────────────────────┤                       │           │
│           │   fs.read(..., out)   │                       │                       │           │
│           │◀──────────────────────┤                       │                       │           │
│           │ ReadOutcome / FsError │                       │                       │           │
│           ╞══════════════════════▶│                       │                       │           │
│           │                       │    native response    │                       │           │
│           │                       ╞══════════════════════▶│                       │           │
│           │                       │                       │  read result / error  │           │
│           │                       │                       ╞══════════════════════▶│           │
├───────────┴───────────────────────┴───────────────────────┴───────────────────────┴───────────┤
│  A cache hit can return directly from the system without calling the library.                 │
└───────────────────────────────────────────────────────────────────────────────────────────────┘

┌───────────────────────────────────────────────────────────────────────────────────────────────┐
│  03  UNMOUNT                                                                                  │
├───────────────────────┬───────────────────────┬───────────────────────┬───────────────────────┤
│       DEVELOPER       │       UFS-SHIM        │        SYSTEM         │      APPLICATION      │
│      mount code       │   library / adapter   │      OS / driver      │ mounted volume client │
├───────────┬───────────┴───────────┬───────────┴───────────┬───────────┴───────────┬───────────┤
│           │    host.unmount()     │                       │                       │           │
│           ├──────────────────────▶│                       │                       │           │
│           │                       │native unmount request │                       │           │
│           │                       ├──────────────────────▶│                       │           │
│           │                       │  accepted / rejected  │                       │           │
│           │                       │◀══════════════════════╡                       │           │
│           │ Ok(()) / UnmountError │                       │                       │           │
│           │◀══════════════════════╡                       │                       │           │
│           │      host.wait()      │                       │                       │           │
│           ├──────────────────────▶│                       │                       │           │
│           │                       │ native exit observed  │                       │           │
│           │                       │◀══════════════════════╡                       │           │
│           │                       │  [drain and release]  │                       │           │
│           │StopReport / WaitError │                       │                       │           │
│           │◀══════════════════════╡                       │                       │           │
├───────────┴───────────────────────┴───────────────────────┴───────────────────────┴───────────┤
│  On rejection, keep the same Mount and retry. Acceptance is not session exit.                 │
│  wait() returns after native exit and request draining on the normal path.                    │
└───────────────────────────────────────────────────────────────────────────────────────────────┘
~~~

- **下游提供 `Filesystem`，库选择平台后端。** 下游实现文件系统语义，用 `Mount::new` 创建一个挂载对象，再在该对象上依次 `bind`、`mount`。唯一挂载动作是 `Mount::mount`，不接收镜像、初始数据或存储构造参数。调用者也不指定 WinFsp、Dokan 或 fuser。
- **后端是 WinFsp、Dokan、fuser。** `platform` 持有原生参数、回调、引用计数与回复，并经 `session` 调用下游。路径解析、打开授权、共享检查、I/O、元数据和删除准备由传入的 `Filesystem` 实现；它使用的存储不属于 shim 的接口。
- **不选**多达几十个逐回调转发方法、`dispatch(Op) -> Reply` 大枚举、或只暴露 `String -> bytes` 的路径存储。前两种让调用者自己组合打开和回复的规则；最后一种在 rename/unlink 后无法指向同一个已打开对象。用少数类型化操作族统一机制，协议差异仍在 Adapter；不为每个方法再建一层 trait。原子打开、共享冲突、追加/截断和删除规则因此只由同一份 `Filesystem` 实现承担。[N1][n1] [N2][n2] [R0][r0]

### 拟定 v1 支持档

| 项目 | 合同 |
| --- | --- |
| 公共基线 | 普通文件、目录、路径/节点属性、原子创建/打开/截断、定位 I/O、删除/改名、有界目录流、容量与同步；只读卷拒绝变更。WinFsp 与 Dokan 目标为 Windows，fuser v1 目标为 Linux；不是对 macFUSE 的承诺。 |
| 名称与权限 | 先交付 `PortableNames` + 私有挂载档；精确大小写比较，保留名称。只选择能够按该规则启用的 Adapter；全部不合适才拒绝，不暗改比较规则。权限使用受信的 OS 检查与下游访问策略，不能把 SID、UID/GID、token 混为一类。 |
| 写入条件 | 可写 Windows 额外要求经过验证的 delete-on-cleanup、分配大小和 Windows 安全适配；不能用事后尽力 unlink 宣称支持。v1 不主动启用 FUSE writeback、passthrough、`READDIRPLUS` 或 WinFsp POSIX unlink/rename 能力。 |
| 刻意不承诺 | 全部 POSIX/NTFS 功能、可写外部修改、多挂载共享写入、原生 ACL 编辑、硬/软链接、命名数据流/重解析点、通用 xattr/EA、锁转发、通用取消或延迟回复。缺能力必须在挂载或该操作失败，不能用成功空实现替代。 |

以上是本项目范围；遇到不可无损转换的功能由[三端适配契约](filesystem-adapter-contracts.md)记录开关和失败回译。[N3][n3] [R0][r0]

## 2. 下游实现：trait 与函数

下面是 Rust 形状的伪代码；类型表中的数据不再逐字段生成访问器。函数注释的来源编号见文末。

### init 协商

~~~rust
/// 实现与库协商的卷属性、能力和限额；不包含原生驱动配置。
pub struct Config {
    /// 调用者的原始请求，含访问、持久化与派发策略；保持只读。
    options: VolumeOptions,
    /// 初值为库提供的上限，init 可逐项收紧。
    pub limits: MountLimits,
    /// 初始为空；由实现声明整个卷固定的几何与卷标。
    pub geometry: Option<VolumeGeometry>,
    /// 实现能提供的能力，不等于本次挂载启用的模式。
    pub capabilities: FilesystemCapabilities,
}

impl Config {
    /// 作用：读取调用者的挂载要求，不修改输入。
    /// 来源：R-F-INIT；对应 fuser 调用者选项和协商对象的分工。
    pub fn options(
        &self,
    ) -> &VolumeOptions;
}

/// 卷对外报告的固定属性。来源：R-W-CFG、R-D-CFG、R-F-CFG。
pub struct VolumeGeometry {
    /// 人类可读的卷标，可省略；不是文件系统类型名或挂载路径。
    pub label: Option<String>,
    /// 卷对外报告的逻辑扇区大小，以字节计。
    pub sector_bytes: NonZeroU32,
    /// 分配和容量计费单位，以字节计；必须是逻辑扇区的整倍数。
    pub allocation_unit_bytes: NonZeroU32,
    /// 单个可移植名称的上限，以 UTF-8 字节计，v1 不得大于 255。
    pub max_name_bytes: NonZeroU16,
}

/// 单个挂载的资源上限，按下文约定分配和计费。
pub struct MountLimits {
    /// Shim 接受的单次读或写的数据字节数；不是原生传输尺寸或队列长度。
    pub request_bytes: NonZeroUsize,
    /// 挂载持有的节点引用、原生打开和目录流等保活槽位总数。
    pub live_refs: NonZeroUsize,
    /// 下游活动目录视图共用的条目额度。
    pub view_items: NonZeroUsize,
    /// 下游活动目录视图共用的字节额度。
    pub view_bytes: NonZeroUsize,
    /// Adapter 暂存的目录条目与原生续读记录总数。
    pub native_scan_items: NonZeroUsize,
    /// Adapter 为目录页、名称、原生续读记录和编码计费的字节数。
    pub native_scan_bytes: NonZeroUsize,
}

/// 分配给一次下游目录扫描的额度。
pub struct ScanBudget {
    /// 此视图的条目额度。
    pub max_items: NonZeroUsize,
    /// 此视图的字节额度。
    pub max_bytes: NonZeroUsize,
}

pub struct FilesystemCapabilities {
    /// 写入及延迟删除能力。
    pub write_support: WriteSupport,
    /// 能否修改真实分配量，不是修改 EOF。
    pub allocation_edit: bool,
    /// 能提供稳定持久化的同步作用域。
    pub stable_scopes: SyncScopes,
}

pub enum WriteSupport {
    /// 不提供变更能力。
    ReadOnly,
    /// 提供原子数据与名称变更；不提供 Windows 延迟删除预留。
    Atomic,
    /// 除原子变更外，也提供可无失败发布的延迟删除预留。
    AtomicWithPreparedUnlink,
}
~~~

| 配置项 | 协商规则 |
| --- | --- |
| `VolumeOptions` | 对应 fuser 的 `Config`，是调用者输入，不是握手结果。读写、持久化与派发策略只读。即使实现可写，RO 挂载仍由 Adapter 拒绝变更；v1 不放宽私有挂载。 |
| `Config.limits` | 这里的 `Config` 对应 fuser 的 `KernelConfig`。限额只在此处定义；库给出初始上限，`init` 可保留或逐项收紧，不能超过该上限。目录视图和原生投影分别使用 `view_*` 与 `native_scan_*`。 |
| `Config.geometry` | 必填。库检查计费单位与名称上限；候选 Adapter 再检查字段宽度、编码及其原生限制，不能靠截断或改单位得到一个看似可用的值。 |
| `Config.capabilities` | 只声明实现确实能提供的语义，初值为只读、无分配修改、无稳定同步。挂载须同时满足实现能力、调用者要求和原生约束；声明本身不开启任何驱动能力位。 |

卷标不含 NUL，仅在有原生卷标字段时投影；fuser 的挂载来源名不是卷标。`SpaceInfo` 提供总/空闲/本调用者可用字节以及 inode 计数（缺值由 Adapter 按协议处理，不当作无限）；Windows RO 的分配字段可按卷几何用明确的只读投影，不能称作 NTFS 真实占用或允许预留。`SyncScopes` 区分文件数据、文件数据与元数据、目录和卷；仅声明实际可达的档。[三端字段映射](filesystem-adapter-contracts.md#配置投影)

### Filesystem trait

~~~rust
pub trait Filesystem: Send + Sync + 'static {
    type Node: Clone + Send + Sync + 'static;
    type Handle: Send + Sync + 'static;
    type DirScan: Send + Sync + 'static;

    /// 作用：收紧限额并声明卷几何和能力；成功返回 ()，协商结果留在 config。
    /// 来源：R-F-INIT 的原地协商；R-W-CFG、R-D-CFG、R-F-CFG 的卷属性与能力映射。
    fn init(
        &mut self,
        config: &mut Config,
    ) -> FsResult<()>;

    /// 作用：解析根、路径/父子名或已知节点；可按打开实例读取脱链对象的属性。
    /// 来源：N2、R-W、R-D、R-F；对应路径安全探查、lookup 和 getattr 族。
    fn inspect(
        &self,
        context: &RequestContext,
        target: Target<'_, Self::Node, Self::Handle>,
    ) -> FsResult<Entry<Self::Node>>;

    /// 作用：授权并原子打开/创建/截断；返回同次提交的条目、打开许可及实际处分结果。
    /// 来源：N2、R-W、R-D、R-F；不把不同 create dispositions 简化成 bool。
    fn open(
        &self,
        context: &RequestContext,
        address: NodeAddress<'_, Self::Node>,
        intent: &OpenIntent,
    ) -> FsResult<Opened<Self::Node, Self::Handle>>;

    /// 作用：提交一次创建（不打开）、POSIX 解名或改名；名称前置条件随修改一起验证。
    /// 来源：N2、R0 的 unlink/rmdir、move_file、rename、mkdir/mknod。
    fn edit_namespace(
        &self,
        context: &RequestContext,
        edit: NamespaceEdit<'_, Self::Node>,
    ) -> FsResult<NamespaceResult<Self::Node>>;

    /// 作用：按已打开的名称绑定检查删除权限与可删除性，预留一次可发布的解名。
    /// 来源：N2、R-W、R-D；Windows 检查不是立即 unlink，Linux 不走此准备流程。
    fn prepare_unlink(
        &self,
        context: &RequestContext,
        opened: &Self::Handle,
    ) -> FsResult<Box<dyn PreparedUnlink>>;

    /// 作用：原子修改属性、EOF 或预留空间，回传本次提交后的属性。
    /// 来源：N3、R0；WinFsp/Dokan 逻辑大小与分配大小分别更新。
    fn set_attrs(
        &self,
        context: &RequestContext,
        target: Target<'_, Self::Node, Self::Handle>,
        patch: &AttributePatch,
    ) -> FsResult<Attributes>;

    /// 作用：从已打开文件指定偏移读到借用缓冲，不移动共享的 seek 位置。
    /// 来源：N3、R0 中三端的 offset read；缓存模式除 EOF 外要求足量。
    fn read(
        &self,
        context: &RequestContext,
        opened: &Self::Handle,
        offset: u64,
        out: &mut [u8],
    ) -> FsResult<ReadOutcome>;

    /// 作用：按位置/增长约束写入，回传有效写入量及同次数据更新后的属性。
    /// 来源：N3、R-W Write、R-D paging/append 和 R-F read/write。
    fn write(
        &self,
        context: &RequestContext,
        opened: &Self::Handle,
        intent: WriteIntent,
        data: &[u8],
    ) -> FsResult<WriteOutcome>;

    /// 作用：从已打开目录建立枚举视图，并在视图存活期间遵守给定额度。
    /// 来源：N5、R0。稳定视图是本项目策略，不是三个协议要求的事务快照。
    fn begin_scan(
        &self,
        context: &RequestContext,
        opened: &Self::Handle,
        budget: ScanBudget,
    ) -> FsResult<StartedScan<Self::Node, Self::DirScan>>;

    /// 作用：从该视图的续读位置取有界一页；为每项提供该项之后的续读位置。
    /// 来源：N5、R-F ReplyDirectory、R-W marker、R-D 填充闭包。
    fn read_dir(
        &self,
        context: &RequestContext,
        scan: &Self::DirScan,
        after: Option<DirCursor>,
        limit: NonZeroUsize,
    ) -> FsResult<DirPage<Self::Node>>;

    /// 作用：报告已知写入错误或执行指定作用域的同步，返回实际达成的保证。
    /// 来源：N4、R0；FUSE flush 不等价于 fsync 或 Windows cleanup。
    fn sync(
        &self,
        context: &RequestContext,
        target: SyncTarget<'_, Self::Handle>,
        level: SyncLevel,
    ) -> FsResult<SyncReceipt>;

    /// 作用：取得动态容量、已用/可用空间；报告与卷几何和权限档一致的统计。
    /// 来源：R0 的 get_volume_info、get_disk_free_space、statfs。
    fn space(
        &self,
        context: &RequestContext,
    ) -> FsResult<SpaceInfo>;
}
~~~

- `OpenIntent`：既有对象按预期种类和权限决定结果；对不存在项创建必须带初始元数据。`OpenOutcome` 为 `OpenedExisting`、`Created`、`TruncatedExisting`。`FILE_SUPERSEDE` 的对象替换不是 truncate，v1 拒绝。创建/打开/截断、所需空间和初始删除准备需要**一并通过**；先检查后另起一次不受保护的写入错。读写权限与 Windows 双向 share 许可是两种数据（WinFsp 由 FSD 执行，Dokan 对显式份额检查，fuser 无 Windows share）。不支持原子组合时在写前拒绝，不能“先创建，失败再尽力删除”。[N2][n2] [R-W][rw] [R-D][rd]
- `NamespaceEdit`：POSIX `Remove` 立即只解除该名，不销毁保活对象；不同类型/非空目录按错返回。`Rename` 要求原子移出及放入、可选目标替换（同项改名可为无操作）、验证目录类型、非空、循环、权限和 `expected_source`；Windows 由打开保存的 `LinkId` 校验源，无法证明不删错时失败。v1 只有 `Replace` 和 `NoReplace`，不把交换/whiteout 当普通 rename。[N2][n2] [R0][r0]
- 只读实现可集中提供变更方法的 `ReadOnly` 缺省；未声明预留能力的 `prepare_unlink` 返回 `Unsupported`。不能把缺省成功或 ENOSYS 当能力声明。[R-F][rf]

| 操作 | 实现者必须保证 |
| --- | --- |
| `read` | 不用共享游标；零长请求不假报 EOF。非零请求除 EOF 外正常成功必须填满，稀疏洞读零；短读必须能由同一观察点的 EOF 解释。`count <= out.len()`，只有初始化后的前 `count` 字节可回传。 |
| `write` | 在同一个对象串行化点取当前 EOF、选追加位置、验证/裁剪、写数据并更新长度/时间/分配。`KeepEof` 越界写得到零或有效前缀，绝不长大；`Append + KeepEof` 有效长度为零。v1 对有效范围执行完整写或返回无提交的错误，不在普通错误中隐瞒半写；不在 Adapter 重试有副作用的写。偏移、长度加法及返回类型均须检查。 |
| `Attributes` / `AttributePatch` | 最少为普通/目录类型、逻辑 EOF、分配字节（未知明确缺值）、链接数、访问/修改/变更/可选创建时间、POSIX mode/owner 及档可表示的 Windows 基本位。patch 区分不变、明确值、Now，尺寸有 EOF、Allocation、OverwriteReset（清空逻辑数据、可选初始分配及属性合并策略），单次 patch 原子；不可表达的时间更新策略不假装普通时间戳。Windows 分配量须可报且满足卷对齐与 EOF 约束，缩分配到 EOF 以下时按目标分配量截断。`EndOfFile` 不请求独立预分配；`OverwriteReset` 令 EOF 为零，`allocation: None` 表示不为新内容保留额外空间。Windows 属性 Replace/Merge 及 POSIX mode/owner 是分别校验的字段，不能用一个整数无损互转。 |
| `DirScan` / `DirCursor` | `DirCursor` 是可复制的数据；`scan` 在卷实例内唯一，`position` 非零且由视图解释。游标仅对创建它的扫描视图有效；`None` 从首项开始。目录变更不改变已发游标的意义；它固定名称/身份顺序，不冻结文件内容或保证后续 getattr 的属性不变。重扫显式创建新视图。按展示名的统一精确序比较（以 UTF-8 字节字典序为约定）；各页保持此顺序、每项后游标严格前进。空页只能是 EOF 或错误（非零页预算）；非法游标报错，不从头默默重扫。`StartedScan` 按同一视图保活本目录和父目录（根的父是自身），供 Adapter 投影 `.`/`..`，不让存储名混入特殊项。目录脱链后用该打开最后保留的父关系，不重新从旧路径查找。页不得超过 `read_dir` 的条数限制。视图与原生投影各自执行下文的目录预算。 |
| `sync` | `ReportWriteErrors` 可多次、不释放打开、不触发持久化，不假装回报尚未发生的错误。`Data` 至少含数据和重读它所需元数据；`DataAndMetadata` 含作用域内已提交的元数据。文件/目录由打开类型区分，卷作用域独立。`Stable` 表示截止该屏障的提交完成真实同步；易失卷只能返回 `Volatile`；不省略真实同步的失败。 |

**目录预算。** `session` 在调用 `begin_scan` 前从 `view_*` 预留一份 `ScanBudget`，活动预留之和不得超过本次挂载的上限。`session` 将预留与返回的视图一同保活，建视图失败或最后一份视图引用释放时归还。下游按视图额外保留的条目、名称、版本与游标状态计费，包括因视图继续保活的记录。能够复用现有索引时可直接使用。下游无法在额度内维持视图时返回 `ResourceLimit`。Adapter 从 `session` 的 `native_scan_*` 额度为其暂存页、原生目录记录与回复编码计费，超限报告资源错误。只有视图真正读完才报告 EOF。

### PreparedUnlink：删除准备

~~~rust
pub trait PreparedUnlink: Send + 'static {
    /// 作用：消费批准票据，只解除当初绑定的名称；已打开对象仍可读写。
    /// 来源：N2、R-W、R-D 的 void Cleanup。无失败发布是本项目对实现的额外要求。
    fn publish(
        self: Box<Self>,
    );
}
~~~

## 3. 下游调用：挂载主路

参考 WinFsp，`Mount::new` 创建一个挂载对象；后续操作只借用该对象。库在内部记录状态，只有 `mount` 成功才算就绪。

~~~rust
/// 调用者要求；不包括挂载点、卷属性、资源限额或原生驱动参数。
pub struct VolumeOptions {
    /// 只读或可读写，不由库自动降档。
    pub mode: AccessMode,
    /// 调用者是否要求稳定同步。
    pub durability: DurabilityRequirement,
    /// 请求派发策略；不指定原生工作线程数。
    pub dispatch: DispatchPolicy,
}

pub enum DispatchPolicy {
    /// 由库选原生调度策略，允许并发，不保证线程数量或一定并行。
    Auto,
    /// 同一挂载同时最多进入一个应用文件系统请求；不要求 OS 只用一个线程。
    Serial,
}

/// 管理绑点、启动和停机的同一个对象，状态由库维护。
pub struct Mount<F: Filesystem> {
    state: MountState<F>,
}

impl<F: Filesystem> Mount<F> {
    /// 作用：接管实现和调用者选项，完成 init 协商及验证；不绑点、不接应用 I/O。
    /// 来源：N1、WinFsp FileSystemHost::new、R-F-INIT；在准备阶段协商是本项目设计。
    pub fn new(
        filesystem: F,
        options: VolumeOptions,
    ) -> Result<Self, MountError>;

    /// 作用：固定本机目标及 Adapter；支持独立原生绑点时在此绑点，不启动请求循环。
    /// 来源：N1、WinFsp FileSystemHost::mount(&mut self, ...) / FspFileSystemSetMountPoint。
    pub fn bind(
        &mut self,
        mount_point: &Path,
    ) -> Result<(), MountError>;

    /// 作用：启动已绑定的对象，完成原生挂载和必要握手，就绪后返回成功。
    /// 来源：N1、WinFsp FileSystemHost::start(&mut self)；Dokan 和 fuser 的原生挂载也在此完成。
    pub fn mount(
        &mut self,
    ) -> Result<(), MountError>;

    /// 作用：只读查看 init 回写并经库校验的同一份 Config；不表示原生会话已就绪。
    /// 来源：R-F-INIT 的配置回写；保留结果供查询是本项目设计。
    pub fn config(
        &self,
    ) -> &Config;

    /// 作用：撤销尚未启动的绑定，或发起停机；原生拒绝时保留对象，可重试。
    /// 来源：N1、WinFsp stop/unmount；接受请求与最终退出分开处理。
    pub fn unmount(
        &mut self,
    ) -> Result<(), UnmountError>;

    /// 作用：在控制线程等待原生退出与资源排空，报告终止结果并更新当前对象的状态。
    /// 来源：N1、R0；不能把 Dokan mount、FUSE join 当成同一个动作。
    pub fn wait(
        &mut self,
    ) -> Result<StopReport, WaitError>;
}
~~~

| 选项 | 设计依据 |
| --- | --- |
| `mode` | fuser 的 `RO/RW`、WinFsp 的 `ReadOnlyVolume`；要求不能满足就失败。 |
| `dispatch` | fuser 的 `n_threads`、WinFsp 的 `FineGuard/CoarseGuard` 与 dispatcher；仅公开自动调度或请求串行，不移植线程数、guard 或 `clone_fd`。 |
| `durability` | 本项目的持久化要求，不等同于 fuser 的 `Sync/DirSync` 或 WinFsp 的 `FlushAndPurgeOnCleanup`。 |

来源：[fuser 挂载选项][rf-options] [WinFsp 卷参数][rw-volume] [WinFsp Host 调度][rw-guard] [同步语义][n4]。私有挂载仍是 v1 固定策略，不在 `VolumeOptions` 中暴露别名、共享策略或原生标志。

- **new：协商并冻结。** 库把 `VolumeOptions` 的要求保留为只读输入，用库侧上限初始化 `Config.limits`，在共享文件系统或创建原生卷前调用一次 `init`。拒绝或校验失败时丢弃草稿，不绑点、不发布会话；成功时保存同一份只读 `Config`，供候选筛选和 `config()` 查询。`ReadOnly` / `ReadWrite` 与 `AllowVolatile` / `RequireStable` 由调用者选定；后者须覆盖候选所需的同步作用域。收紧后的限额不是存储容量或原生请求大小保证；超限不得假报目录 EOF、静默短写或先提交再报资源不足。
- **bind：固定目标。** 只接受未绑定状态。Windows 接显式盘符根（如 `X:\`）或本机绝对目录；Linux 接本机绝对目录。WinFsp 此时可能已有系统挂载点，但尚未接应用 I/O；Dokan/fuser 只保存目标，实际挂载由 OS 检查。确定不适配时只在原生绑点/启动前回退（Windows WinFsp → Dokan；Linux 仅 fuser），不改目标或降档。首次尝试原生绑点或启动前锁定后端种类。此后同一个 `Mount` 始终使用该种后端。[三端映射](filesystem-adapter-contracts.md#1-挂载与能力检查)
- **mount：启动。** 只接受已绑定、未启动的状态。原生握手读取已协商的 `Config`，可施加更严格的原生上限，不能放宽、改写 `Config` 或降档；不能兑现要求则失败。选型、重绑和原生 INIT 不重复调用下游 `init`。成功表示就绪，不表示已同步。`MountError` 标明阶段与原因；`bind`、`mount` 乱序或重复调用返回 `InvalidState`，不触发原生操作。绑点或启动失败后，清理完才回到未绑定。原对象保留下游实现和冻结配置，重新 `bind` 使用新会话和已锁定的后端种类。清理未完成时报告失败并保留原生所有者，直到 `wait` 确认排空。
- **unmount / wait：释放。** 未启动时可直接撤销绑定；运行时 `unmount` 只发起停机，`wait` 确认原生退出与在途排空后才回到未绑定。没有会话或待清理任务时不等待。提前 Drop 撤销未启动的绑定或尽力发起停机，不在回调或 Drop 中 join。原生所有者保活实现至排空；v1 不允许同一可变存储被另一个写者修改，正常卸载不承诺持久化。[N1][n1] [N4][n4] [R0][r0]

## 4. 辅助函数与辅助定义

### 地址、对象和句柄

~~~rust
/// 用途：卷内稳定的对象编号；不等同于原生 inode 或打开句柄。
/// 来源：N2、R-F 的节点身份与引用；编号规则是本项目约定。
pub struct NodeId(pub NonZeroU64);

/// 用途：标识一次目录名称绑定；改名保留，同名重建则换新编号。
/// 来源：N2 的名称/对象分离与删除时序；绑定编号是本项目约定。
pub struct LinkId(pub NonZeroU64);

/// 用途：同一目录视图内的续读位置，不是原生 marker 或字节偏移。
/// 来源：N5、R0 的目录续读契约。
pub struct DirCursor {
    /// 创建此游标的视图，在卷内唯一。
    pub scan: NonZeroU64,
    /// 从该条目之后继续的非零位置，由视图解释。
    pub position: NonZeroU64,
}

/// 用途：指向一个名称位置，可用于查找尚未存在的绑定。
/// 来源：N2、R-W、R-D 的路径与 R-F 的父节点加名称寻址。
pub enum NameAt<'a, N> {
    /// 按保活父目录及单个名称分量定位。
    Child {
        /// 用于查找的父目录节点。
        parent: &'a N,
        /// 父目录内已经验证的名称。
        name: &'a Name,
    },
    /// 从卷根解析非空分量序列；根自身使用 NodeAddress::Root。
    FromRoot(&'a [Name]),
}

/// 用途：区分卷根、按名解析和直接使用保活节点三种寻址方式。
/// 来源：N2、R0 的路径和节点寻址；根是独立的本项目变体。
pub enum NodeAddress<'a, N> {
    /// 逻辑卷根，不使用空路径作为替代。
    Root,
    /// 解析当前命名空间中的绑定。
    Named(NameAt<'a, N>),
    /// 使用已有保活引用，不重新解析名称。
    Known(&'a N),
}

/// 用途：指定属性类操作是寻址节点，还是沿一次既有打开访问对象。
/// 来源：N2、R0 的路径/节点操作与已打开操作分离。
pub enum Target<'a, N, H> {
    /// 按节点地址定位，不借用某次打开的授权。
    Node(NodeAddress<'a, N>),
    /// 使用既有打开；即使原名解除也不回退为按名重找。
    Open(&'a H),
}

/// 用途：查询或变更得到的条目，包含保活引用、身份及属性。
/// 来源：N2、R-F 的 lookup/getattr 和 R0 的元数据回传。
pub struct Entry<N> {
    /// 由实现提供的对象保活引用；不是一次打开。
    pub node: N,
    /// 该对象在本卷中的稳定编号。
    pub id: NodeId,
    /// 已知的名称绑定；根或无可用名称信息时为 None。
    pub link: Option<LinkId>,
    /// 本次观察或提交所得的属性。
    pub attrs: Attributes,
}

/// 用途：一次成功打开的结果，分开返回条目、数据句柄和清理用资源。
/// 来源：N2、R-W、R-D、R-F 的打开结果及打开生命周期。
pub struct Opened<N, H> {
    /// 同次打开所得的条目；按名打开时保留该绑定。
    pub entry: Entry<N>,
    /// 一次打开的数据句柄，保活到最终关闭且在途操作结束。
    pub handle: H,
    /// 区分打开旧对象、创建新对象和截断旧对象。
    pub outcome: OpenOutcome,
    /// 按需持有前台许可；释放它不关闭数据句柄。
    pub admission: Option<ClientLease>,
    /// 若打开时已批准延迟删除，持有对应票据；不是立即删除。
    pub on_cleanup: Option<Box<dyn PreparedUnlink>>,
}

/// 用途：描述一次打开的处分、权限和必须一并满足的创建或删除条件。
/// 来源：N2、R-W、R-D、R-F 的创建及打开契约。
pub struct OpenIntent {
    /// 根据目标是否存在选择打开、创建或截断。
    pub mode: OpenMode,
    /// 限制可打开的对象种类，例如普通文件或目录。
    pub kind: KindConstraint,
    /// 请求的规范化权利，不等于已经获准的权利。
    pub access: AccessIntent,
    /// 描述共享检查由谁承担；与访问权利分开。
    pub share: SharePolicy,
    /// 需要新建对象时应用的初始属性。
    pub create: Option<CreateAttrs>,
    /// 本次处分请求的初始分配字节数，不等于逻辑 EOF。
    pub allocation: Option<u64>,
    /// 要求在打开时准备删除，等符合条件的原生 Cleanup 才发布。
    pub delete_on_cleanup: bool,
}

impl Name {
    /// 作用：从 Unicode 文本验证一个可跨三端的卷内名称，不做 lossy 转换。
    /// 来源：N2、N5 的名称寻址/排序差异；PortableNames 是项目约定。
    pub fn parse(
        value: &str,
    ) -> FsResult<Self>;
}

impl ClientLease {
    /// 作用：封装实现拥有的 Drop 守卫，释放前台许可而不是关闭数据句柄。
    /// 来源：N2 Windows Cleanup 与最终 Close 分开；Rust RAII 是本项目封装。
    pub fn from_guard(
        guard: impl Send + 'static,
    ) -> Self;
}
~~~

| 类型 / 事件 | 不变量 |
| --- | --- |
| `Name` | 验证后的单个 UTF-8 分量。v1 拒绝非 UTF-8/不可解码 UTF-16、空名、`.`/`..`、NUL、分隔符、Windows 保留字符/设备名及末尾点/空格；不使用 lossy 转换、隐式 NFC 或折叠。通用上限为 255 UTF-8 字节；挂载还执行 `Config.geometry.max_name_bytes` 和原生名称限制。`FromRoot` 要求非空，根用 `Root`；挂载时校验已有名字，不能静默藏掉不兼容项。 |
| `NodeId` / `Node` | `NodeId` 为卷实例内无碰撞、生命周期内不复用的非零整数；`Node` 是可克隆保活引用，克隆只保活，不创建 open，也不增加 FUSE `nlookup`。仅 Adapter 分配或映射 OS inode/file-index。跨卷引用、失效世代或 ID 枯竭不得别名。 |
| `LinkId` | 所在父目录/名称的一次绑定的身份。rename 成功后依旧标识原绑定；删除再同名创建得到新值；根和只凭节点/打开查询未必有路径，不能凭名字字符串替代身份。Windows 通过路径打开时 `Opened` 保存绑定；改名以后 I/O 仍走同一打开。 |
| `Handle` / `ClientLease` | 一次打开的权限与对象引用；即使同一节点也可能有多个独立打开。`ClientLease` 是单所有者 RAII 许可，持有共享检查等前台状态，释放它不释放打开对象。需要时实现可封装一个带 Drop 的自有令牌；不得复制。最终 `Handle` 在 Adapter 撤下映射且最后一个在途引用结束后 Drop，不能从 Drop 发布删除或报告持久化。 |
| `PreparedUnlink` | 绑定确定对象及目录项、持有发布所需资源。每个获批意图一个不可复制票据；同一绑定可以共享底层预留，最后一张未发布票据 Drop 才撤销预留，首次 publish 只解名一次。预留生效期间，`Filesystem` 对新的按名打开返回 `DeletePending`，拒绝改名、替换、解除或重新建立该绑定，也拒绝会改变绑定定位的祖先移动以及向待删目录插入或移入条目。原有 `Handle` 继续执行已授权的 I/O。发布不执行会失败的远端 I/O，也不保证断电持久化；做不到就不声明，Windows RW 挂载失败。 |
| `RequestContext` | 只含请求 ID、受 Adapter 验证的身份/授权证据、必要的请求分类；无原生指针、回复对象、宿主路径或访问凭据转交。身份可未知；PID 不是凭证。可信证据只由挂载运行时构造：已打开授权须带作用对象、必要时带绑定和可用权利；探查授权只可取安全/属性投影。实际作用范围包括父目录搜索、创建/删除权限与目标打开权限。[权限适配](filesystem-adapter-contracts.md#2-身份权限和打开)给出取证规则。 |

### 查找、命名和打开

`AccessIntent` 取规范化权利集：读/写/追加数据、列目录与搜索、读取/更新属性、创建子项、删除及源/目标重命名。只授权打开意图所需操作，不把 `ReadWrite` 挂载档当访问许可。`SharePolicy` 分 `NoWindowsSharing`、`CheckedByWinFsp`、Dokan 的 `CheckExplicit(ShareRights)`（Read/Write/Delete 三项）；后两类只由受信 Adapter 使用。`CreateAttrs` 含对象种类、初始化属性和被授权的所有者，创建权限与返回打开权利分别检查。下游实现可读取上下文并构造自己的节点/打开类型，但不得自造挂载请求的 OS 授权证据；不挂载的合同测试用本地模拟请求，不可经原生派发注入。

~~~rust
/// 用途：根据目标是否存在决定打开结果；截断不等于替换对象身份。
/// 来源：N2、R-W、R-D、R-F 的创建/打开处分。
pub enum OpenMode {
    /// 只打开既有对象；不存在则失败。
    Existing,
    /// 只创建新对象；已存在则失败。
    CreateNew,
    /// 存在就打开且保留内容，不存在就创建。
    OpenOrCreate,
    /// 打开并截断既有对象；不存在则失败。
    TruncateExisting,
    /// 存在就打开并截断，不存在就创建。
    TruncateOrCreate,
}

/// 用途：提交一次命名空间修改；不把解名当作销毁保活对象。
/// 来源：N2、R0 的 mkdir/mknod、unlink/rmdir 与 rename。
pub enum NamespaceEdit<'a, N> {
    /// 创建目录项及对象，不分配打开句柄。
    Create {
        /// 需要新建的名称位置。
        at: NameAt<'a, N>,
        /// 新对象的种类、初始属性及获准的所有者。
        attrs: CreateAttrs,
    },
    /// 立即解除匹配的名称绑定；不执行 Windows 的删除准备。
    Remove {
        /// 需要解除的名称位置。
        at: NameAt<'a, N>,
        /// 约束被移除的对象种类，区分 unlink 与 rmdir。
        expected_kind: NodeKind,
    },
    /// 原子移动原绑定；已打开对象的身份保持不变。
    Rename {
        /// 改名前的名称位置。
        from: NameAt<'a, N>,
        /// 若提供，提交时核对原绑定仍匹配，防止误改同名新对象。
        expected_source: Option<LinkId>,
        /// 改名后的名称位置。
        to: NameAt<'a, N>,
        /// 明确目标已存在时是否允许替换。
        replace: ReplacePolicy,
    },
}

/// 用途：返回命名空间提交结果；不包含打开句柄。
/// 来源：N2、R0；本项目将条目结果与解名结果区分。
pub enum NamespaceResult<N> {
    /// 创建或改名后的条目。
    Entry(Entry<N>),
    /// 已解除名称绑定，不表示对象已回收。
    Removed,
}
~~~

### 元数据、I/O、扫描与同步值

~~~rust
/// 用途：一批原子提交的属性更新；不把未指定字段清零。
/// 来源：N3、R0 的尺寸、时间及属性更新。
pub struct AttributePatch {
    /// 指定一种尺寸操作；None 表示不请求尺寸修改。
    pub size: Option<SizeUpdate>,
    /// 各时间字段分别指定保留、赋值或取当前时间。
    pub times: TimesPatch,
    /// POSIX mode/owner 改动，独立校验。
    pub posix: Option<PosixAttrsPatch>,
    /// Windows 基本属性改动；合并与替换由该 patch 表达。
    pub windows: Option<WindowsAttrsPatch>,
}

/// 用途：分别表达逻辑 EOF、分配大小与覆盖重置。
/// 来源：N3、R-W、R-D 的 EOF/分配量区别及覆盖回调。
pub enum SizeUpdate {
    /// 修改逻辑长度，不额外请求独立预分配。
    EndOfFile(u64),
    /// 修改分配量；若目标低于 EOF，按目标截断文件。
    Allocation(u64),
    /// 清空原内容，把 EOF 重置为零，不替换对象身份。
    OverwriteReset {
        /// 新内容的初始分配请求；None 不为新内容额外预留空间。
        allocation: Option<u64>,
    },
}

/// 用途：描述单个时间字段的更新意图，不使用特殊时间戳作为哨兵。
/// 来源：R-D 的 FileTimeOperation 与 R-F 的 TimeOrNow；不覆盖原生全部变体。
pub enum TimeUpdate {
    /// 保留现有时间值。
    Keep,
    /// 使用显式提供的时间值。
    Set(SystemTime),
    /// 在执行更新时取当前时间。
    Now,
}

/// 用途：定位按明确偏移写还是按当前 EOF 追加。
/// 来源：N3、R0 的 offset/append 写入。
pub enum WriteAt {
    /// 从指定文件字节偏移写入，不改共享 seek 位置。
    Offset(u64),
    /// 与本次写入一起确定当前 EOF，不能先无保护地读长度。
    Append,
}

/// 用途：说明本次写入是否允许扩展逻辑 EOF。
/// 来源：N3、R-W 的 constrained I/O 与 R-D 的 paging write。
pub enum Growth {
    /// 允许写入扩展逻辑 EOF。
    Allow,
    /// 只写原 EOF 以内的有效前缀；越界部分不扩长。
    KeepEof,
}

/// 用途：一次写入的定位与增长约束，须共同解释。
/// 来源：N3、R0 的显式偏移、追加和受约束写。
pub struct WriteIntent {
    /// 显式偏移或原子追加。
    pub at: WriteAt,
    /// 是否允许长大；与 Append 同用时也不能忽略 KeepEof。
    pub growth: Growth,
}

/// 用途：返回实际读取量及该次观察到的 EOF 状态。
/// 来源：N3、R0 的短读与 EOF 契约。
pub struct ReadOutcome {
    /// 输出缓冲区内可回传的已初始化前缀字节数。
    pub count: usize,
    /// 本次读取是否遇到 EOF；零长请求不因读零字节而判定 EOF。
    pub at_eof: bool,
}

/// 用途：返回本次实际写入量及与该提交一致的属性。
/// 来源：N3、R-W 的写后 FileInfo 和 R0 的实际写入量。
pub struct WriteOutcome {
    /// 实际提交的字节数；受增长限制时可为有效前缀。
    pub count: usize,
    /// 本次写入后的属性，不另取可能不同版本的快照。
    pub attrs: Attributes,
}

/// 用途：保活目录扫描视图及其对 . 和 .. 的投影对象。
/// 来源：N5、R-F 的目录流；父关系快照是本项目约定。
pub struct StartedScan<N, S> {
    /// 供后续 read_dir 调用使用的目录视图。
    pub scan: S,
    /// 视图中的目录自身，用于投影当前目录项。
    pub directory: Entry<N>,
    /// 视图中的父目录；根的父项是根自身。
    pub parent: Entry<N>,
}

/// 用途：目录扫描返回的一项及其后续读位置。
/// 来源：N5、R0 的 marker/cookie 转换。
pub struct DirItem<N> {
    /// 目录中保留的展示名称。
    pub name: Name,
    /// 该名称在视图下对应的条目与对象。
    pub entry: Entry<N>,
    /// 成功交付本项后才可发布的续读位置。
    pub after: DirCursor,
}

/// 用途：有界的一批目录项，真实结束与缓冲满相区分。
/// 来源：N5、R0 的分页与原生缓冲契约。
pub struct DirPage<N> {
    /// 按扫描视图顺序返回，不超过请求的条数。
    pub items: Vec<DirItem<N>>,
    /// 该页后已没有条目；预算不足不能假报 EOF。
    pub eof: bool,
}

/// 用途：选择同步作用域，不隐含清理、关闭或释放引用。
/// 来源：N4、R0 的文件、目录和整卷刷新区别。
pub enum SyncTarget<'a, H> {
    /// 按打开类型同步文件或目录。
    Open(&'a H),
    /// 作用于整个挂载卷。
    Volume,
}

/// 用途：区分报告已知写入错误与实际执行持久化屏障。
/// 来源：N4、R0 的 flush、fsync 与 datasync 区别。
pub enum SyncLevel {
    /// 只报告已知写入错误，不触发持久化。
    ReportWriteErrors,
    /// 同步数据及重新读取数据所需的元数据。
    Data,
    /// 还同步作用域内已经提交的其他元数据。
    DataAndMetadata,
}

/// 用途：说明同步请求成功时实际达到的保证，不用一个 OK 掩盖差别。
/// 来源：N4 的同步与持久化区别；三种结果是本项目设计。
pub enum SyncReceipt {
    /// 已检查是否有已知错误，不表示做过持久化。
    ErrorsChecked,
    /// 仅达到易失档保证，不能用来满足 RequireStable。
    Volatile,
    /// 截止该屏障的提交已经完成真实稳定介质同步。
    Stable,
}
~~~

## 5. 并发、失败和扩展

- 公共操作是同步的 `Result`，不是挂起的 OS 回复。`Auto` 允许并发；`Serial` 只限制该挂载进入实现的应用文件系统请求，`Filesystem` 仍须满足 `Send + Sync`。buffer、context、名称借用只活到请求完成；Adapter 对有能力的延迟完成若将来实现，先拥有必要数据和在途引用，再恰好消费一次回复。v1 不保证每请求随时可取消、超时即回滚或崩溃下的 exactly-once。[N4][n4] [R0][r0]
- `FsError` 有结构化原因，例如 `NotFound` / `ParentMissing`、`Exists`、`NotDirectory` / `IsDirectory`、`BadHandle`、`StaleBinding`、`InvalidName` / `InvalidArgument` / `InvalidCursor`、`AccessDenied` / `SharingViolation` / `DeletePending`、`NotEmpty`、`ReadOnly`、`Unsupported`、`NoSpace` / `ResourceLimit`、`Io`、`Degraded`。原生错误只在 Adapter 回译和诊断，成功的短量、EOF 和打开结果不是错误。下游实现若不能判定变更是否已提交，则应降级并停止接收新变更，不能当作能安全重试的普通 I/O 失败。[N3][n3] [N4][n4]
- 扩展（ACL、链接、通知、分布式锁等）添加独立的语义能力与明确的新调用条件，不为未知上游回调提供 `fn platform_ioctl(any)` 之类的通用逃生口。没有第二个实际需求前不再抽象 I/O 执行器或存储协议。[R0][r0]

### 来源索引（注释中的编号）

这些来源解释设计动机，不规定本提案的 Rust 类型和 v1 策略。

- **N1**：[原生骨架、挂载与完成契约][n1]；[WinFsp Host 创建][uw-new]、[WinFsp 绑定与启动][uw-host]、[Dokan mounter][ud-host]、[fuser Session][uf-host]。
- **N2**：[原生身份、打开、删除与生命周期][n2]；[WinFsp 原生 Cleanup][uw-clean]、[Dokan 原生 Cleanup][ud-clean]、[libfuse low-level lookup/forget][uf-forget]。
- **N3 / N5**：[原生 offset/缓存][n3]、[原生枚举][n5]；[WinFsp 原生 Write][uw-io]、[Linux FUSE I/O 模式][uf-io]、[libfuse low-level readdir][uf-dir]。
- **N4**：[并发、错误、权限及同步][n4]；[libfuse flush/release/fsync][uf-flush]。
- **R-W-CFG / R-D-CFG / R-F-CFG**：[WinFsp 卷参数][rw-volume]、[原生卷字段与名称长度单位][rw-volume-native]；[Dokan 挂载配置][rd-mount-opts]、[Dokan VolumeInfo][rd-volume]；[fuser KernelConfig][rf-init]、[statfs 字段][rf-statfs]。
- **R-F-INIT**：[fuser 的挂载 Config][rf-options]、[KernelConfig 与 init][rf-init]、[采用回写值的原生握手][rf-handshake]。
- **R0 / R-W / R-D / R-F**：[Rust 三端映射][r0]、[WinFsp Rust trait][rw]、[Dokan Rust trait][rd]、[fuser Rust trait][rf]。版本差异以[清册基线][rbase]为准。

[n1]: ../research/user-mode-filesystem-common-designs.md#L18-L54
[n2]: ../research/user-mode-filesystem-common-designs.md#L56-L91
[n3]: ../research/user-mode-filesystem-common-designs.md#L93-L136
[n4]: ../research/user-mode-filesystem-common-designs.md#L138-L177
[n5]: ../research/user-mode-filesystem-common-designs.md#L107-L116
[rbase]: ../research/rust-userspace-filesystem-api-inventory.md#L5-L15
[r0]: ../research/rust-userspace-filesystem-api-inventory.md#L330-L362
[rw]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/context.rs#L52-L424
[rd]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system_handler.rs#L13-L484
[rf]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L632-L1394
[rf-options]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/mount_options.rs#L7-L196
[rf-init]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L386-L638
[rf-handshake]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L444-L490
[rf-statfs]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L475-L506
[uw-new]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L240-L325
[uw-host]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L350-L451
[rw-volume]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/volumeparams.rs#L76-L185
[rw-volume-native]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/fsctl.h#L194-L276
[rw-guard]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L73-L143
[ud-host]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L193-L310
[rd-mount-opts]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L27-L139
[rd-volume]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/volume_info.rs#L7-L33
[uf-host]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L166-L259
[uw-clean]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L348-L421
[ud-clean]: https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L298-L338
[uf-forget]: https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L240-L289
[uw-io]: https://github.com/winfsp/winfsp/blob/b0508fad28306b71d7eba340915ed64798229607/inc/winfsp/winfsp.h#L423-L474
[uf-io]: https://docs.kernel.org/filesystems/fuse/fuse-io.html
[uf-dir]: https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L740-L783
[uf-flush]: https://github.com/libfuse/libfuse/blob/9157d99f17384f362c65b02cec065e0aec5f0b56/include/fuse_lowlevel.h#L616-L705
