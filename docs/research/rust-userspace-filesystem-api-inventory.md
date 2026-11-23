# WinFsp、Dokan 与 FUSE 的 Rust 用户态文件系统 API 清册

本清册查的是 **Rust 调用者或文件系统实现者实际可达的接口**，不是三套原生 API 的合集。快速定位：[WinFsp](#1-winfsp) · [Dokan](#2-dokan) · [fuser](#3-fuser) · [跨库速查](#4-跨库速查)。[原生共性笔记](user-mode-filesystem-common-designs.md) 只作背景。

## 0. 基线与范围

| 项目 | 默认分支与固定提交 | 快照中的 Cargo 版本 | 正式发布 / rustdoc |
| --- | --- | --- | --- |
| WinFsp | `master` · [`0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f`][w-commit] | `winfsp 0.13.2+winfsp-2.1`；`winfsp-sys 0.12.1+winfsp-2.1` | `winfsp` 发布源码与快照一致；`winfsp-sys` 同版本不同提交，见第 1 节。 |
| Dokan | `master` · [`ce2ec8565591d21ed5b58f8233e9d81a730823ad`][d-commit] | `dokan`、`dokan-sys` 均 `0.3.1+dokan230` | 两包发布均为 `0.3.1+dokan206`，不同源码，见第 2 节。 |
| fuser | `master` · [`c0420fc49d3f1ce09603beb127f392eb2726c2a1`][f-commit] | `fuser 0.18.0` | 同版本正式发布指向另一提交，见第 3 节。 |

- 从 crate root 顺公开模块和 `pub use` 追到定义，覆盖所有可达库自有公开项，包括有实际意义的自有转换/迭代接口、声明了的 feature/cfg 和可达的 `#[doc(hidden)]` 项。文件里写了 `pub` 但不可达的不算。第三方类型只记入口或签名，不递归展开；不列编译器的 auto trait、通用 blanket impl 或每种派生的机械方法。
- 回调计数按 Rust trait 自身声明的方法；关联类型、请求辅助方法、执行器、服务与通知注册另标，不把同一回调的 ABI 槽、默认回退或同名异步替代叠算为额外文件操作。宏生成的旗标和公共 flag 操作按族列出。
- `sys`、FFI 与纯 wire bindings 独立列索引；不逐项抄录第三方 C 头、generated bindings 的全部宏或偏移。矩阵中的“无”仅指本基线所查的 Rust surface；也不承诺声明过的操作在所有驱动、内核或挂载配置下都会触发。

## 1. WinFsp

### 1.1 平台、features 与发布

`winfsp` 的 Windows 公开模块是 `constants`、`filesystem`、`host`、`service`、`util`；`notify` 仅在 `notify` feature 对外开放。`build` 的模块实际只查 `delayload`，不查 `windows`；仅开 `build` 不够，rustdoc 的 cfg 标签在这里与实际门控有别。根另有初始化入口、`FspError` / `Result`、第三方 `U16CStr` / `U16CString` 重导出。[根导出][w-exports]

默认 `full + handle-util`，`full = notify + delayload + async-io`，`delayload` 又启用 `build`。独立开关还有 `debug`（Host 调试输出接线）、`system`（查系统 WinFsp，并透传 sys 的 system）、`docsrs`（透传 sys，doc_cfg）、`windows-56` / `windows-60` / `windows-62`（加对应句柄适配），以及空 feature `windows-61`（`windows 0.61` 系列本就是依赖）。docs.rs 目标 `x86_64-pc-windows-msvc`，附加 features `full, docsrs`。 [winfsp manifest][w-manifest] · [sys manifest][w-sys-manifest]

[高层发布包 VCS][w-hi-vcs] 指向本报告的 SHA，发布归档的全部高层库源码与原始 manifest 相同，[同源码 rustdoc][w-hi-docs] 可交叉核对。[sys 发布包 VCS][w-raw-vcs] 指向 `5ae65f6ae65837bf368887672c5baca7542c3cc7`，版本同为 `0.12.1+winfsp-2.1`；库源码（含 `bindings.rs`）、原始 manifest、vendored WinFsp 的 `.gitrev` 相同，`build.rs` 不同，不能用已发布 sys 的构建行为补 master。 [固定提交对照][w-raw-diff]

### 1.2 文件操作、异步和通知回调

[`winfsp::filesystem::FileSystemContext: Sized`][w-sync]（Windows，不依赖其他 feature）必选关联类型 `FileContext: Sized`：`open` / `create` 产生打开句柄上下文，一般回调共享借用，`close` 按值消费。**29 个回调：3 个必写、24 个默认 `Err(STATUS_INVALID_DEVICE_REQUEST.into())`、2 个默认空操作**。均接收 `&self`；下表简写 `ctx = &Self::FileContext`，`Result` 指 `winfsp::Result`。[接线表][w-interface] 中 `CreateEx` / `OverwriteEx`、`GetEa` / `SetEa` 对应高层 create/overwrite/EA；`get_reparse_point_by_name` 由重解析路径间接调用，不是同名 C 槽。旧 `Create` / `Overwrite`、`CanDelete`、`Obsolete0`、`Reserved` 不接线，Rust 没有独立 `can_delete`。

| 回调 | 用途、区分参数和结果 | 实现要求 |
| --- | --- | --- |
| `get_security_by_name` | 路径、可选 descriptor 输出切片、`FnOnce(&U16CStr) -> Option<FileSecurity>` 重解析检查 → `Result<FileSecurity>`（属性、所需大小、是否重解析）。即使不实现 ACL，签名也无默认。 | 必写 |
| `open` | 路径、create options、`FILE_ACCESS_RIGHTS`、可变 `OpenFileInfo` → `Result<FileContext>`。 | 必写 |
| `close` | 关闭并消费 `FileContext`，无结果。 | 必写 |
| `create` | 路径、options、access、attributes、可选 security descriptor、initial allocation size、可选 EA/reparse buffer（由 bool 区分）、可变 `OpenFileInfo` → `Result<FileContext>`。 | 默认错误 |
| `cleanup` | ctx、可选路径、`u32` cleanup flags；按标记执行清理/实际删除，不消费上下文。 | 默认空 |
| `flush` | `Option<ctx>`（None 表示全卷）、可变 `FileInfo` → `Result<()>`。 | 默认错误 |
| `get_file_info` | ctx、可变 `FileInfo` 输出 → `Result<()>`。 | 默认错误 |
| `get_security` | ctx、可选 descriptor 输出切片 → `Result<u64>`（descriptor 字节数）。 | 默认错误 |
| `set_security` | ctx、security information 掩码、`ModificationDescriptor` → `Result<()>`。 | 默认错误 |
| `overwrite` | ctx、attributes、是否替换 attributes、allocation size、可选额外字节（EA）、可变 `FileInfo` → `Result<()>`。 | 默认错误 |
| `read_directory` | ctx、可选 UTF-16 pattern、`DirMarker`、输出字节缓冲 → `Result<u32>`。 | 默认错误 |
| `rename` | ctx、旧/新 UTF-16 路径、`replace_if_exists` → `Result<()>`。 | 默认错误 |
| `set_basic_info` | ctx、attributes、创建/访问/写入/变更时间（`u64`）、可变 `FileInfo` → `Result<()>`。 | 默认错误 |
| `set_delete` | ctx、路径、删除标志 bool → `Result<()>`；设置/取消意图，**不可直接删**。 | 默认错误 |
| `set_file_size` | ctx、`new_size: u64`、`set_allocation_size` 分配大小/逻辑大小切换、可变 `FileInfo` → `Result<()>`。 | 默认错误 |
| `read` | ctx、可变字节缓冲、`offset: u64` → `Result<u32>` 实读量。 | 默认错误 |
| `write` | ctx、输入切片、offset、`write_to_eof`、`constrained_io`、可变 `FileInfo` → `Result<u32>` 实写量。 | 默认错误 |
| `get_dir_info_by_name` | 父目录 ctx、子名、可变 `DirInfo` 输出 → `Result<()>`；`use_dir_info_by_name` 才接线，另需 `pass_query_directory_filename`。 | 默认错误 |
| `get_volume_info` | 可变 `VolumeInfo` 输出 → `Result<()>`（空间/卷标）。 | 默认错误 |
| `set_volume_label` | UTF-16 卷标、可变 `VolumeInfo` → `Result<()>`。 | 默认错误 |
| `get_stream_info` | ctx、流记录输出缓冲 → `Result<u32>`。 | 默认错误 |
| `get_reparse_point_by_name` | UTF-16 路径、`is_directory`、输出缓冲 → `Result<u64>`；供自动重解析。 | 默认错误 |
| `get_reparse_point` | ctx、路径、输出缓冲 → `Result<u64>`。 | 默认错误 |
| `set_reparse_point` | ctx、路径、输入缓冲 → `Result<()>`。 | 默认错误 |
| `delete_reparse_point` | ctx、路径、输入缓冲 → `Result<()>`；删重解析数据，不是删文件。 | 默认错误 |
| `get_extended_attributes` | ctx、EA 输出缓冲 → `Result<u32>`。 | 默认错误 |
| `set_extended_attributes` | ctx、EA 输入缓冲、可变 `FileInfo` → `Result<()>`。 | 默认错误 |
| `control` | ctx、`u32` 控制码、输入/输出字节片 → `Result<u32>`。 | 默认错误 |
| `dispatcher_stopped` | `normally: bool` 区分正常停止与异常（如驱动卸载）；用户态清理，不负责再次停止服务。 | 默认空 |

[同步 trait 签名及默认][w-sync] · [cleanup 标志][w-constants] · [Host 接线][w-interface]

- **异步 `AsyncFileSystemContext`（`async-io`）。** 继承同步 trait，无新增关联类型，要求 `Self: 'static + Sync` 和 `FileContext: Sync`。6 个新方法：`read_async`、`write_async`、`read_directory_async` 各保留同步版的参数，返回 `impl Future<Output = Result<u32>> + Send`，默认调用同步对应项；`spawn_task` 必写，接收 `Future<Output = ()> + Send + 'static` 交应用选择的执行器。另有两个带默认的 unsafe 请求辅助（见下），非操作回调。只有异步 Host 的三条 I/O 槽替换为异步桥，其余仍同步；异步桥返回 `STATUS_PENDING`，完成后调用 `FspFileSystemSendResponse`。[异步 trait][w-async] · [Host 构造][w-host-wiring] · [异步分派与回复][w-async-bridge]
- **请求/响应辅助，非 C 回调槽。** 同步默认的 `unsafe with_operation_request` / `with_operation_response` 从当前调度线程 TLS 取 `&FSP_FSCTL_TRANSACT_REQ` / `&mut FSP_FSCTL_TRANSACT_RSP`；闭包返回结果包装为 `Option<T>`。异步默认的 `with_operation_request_async` / `with_operation_response_async` 先查 TLS，再查 Future 每次 poll 注入的快照，回复时框架仍覆盖 `Size`、`Kind`、`Hint`、`IoStatus` 和写入返回的 `FileInfo`。只在对应操作中使用，不可递归调用。[同步访问][w-sync-request] · [异步访问][w-async-request] · [异步桥][w-async-bridge]
- **通知 `NotifyingFileSystemContext<R>`（`notify`）。** 继承同步 trait；`R` 是泛型，不是关联类型。2 个必写：`should_notify() -> Option<R>` 选择是否推送，`notify(context: R, notifier: &Notifier)` 产生实际记录。仅 Host 定时器构造接线，周期为毫秒；有值后调用原生 NotifyBegin，成功才执行用户 notify，最后 NotifyEnd。异步 Host 版要求同时启用 `async-io`，通知签名不因此变 async。[通知 trait][w-notify-trait] · [定时器][w-notify-timer]

### 1.3 Host、卷配置与服务

- **`winfsp::host`。** `FileSystemHost<T, S = FineGuard>` 的构造有 `new(VolumeParams, T)`、`new_with_options(FileSystemParams, T)`、`new_with_timer<R, const INTERVAL: u32>(FileSystemParams, T)`（`notify`）；`new_async`、`new_with_options_async`（`async-io`）及 `new_with_timer_async`（两个 feature）。异步构造没有另加 `T: Send`；计时器版还要求 `NotifyingFileSystemContext<R>`。生命周期 `mount`、`unmount`、`start`、`start_with_threads`、`stop`，不把 dispatcher 停止当成自动解绑接口（Host Drop 执行清理）。`start` 把线程数 0 交给 WinFsp。Host 可失败方法返回 `windows::core::Result`。`MountPoint<'a>` 两变体为 `MountPoint(&'a OsStr)`（盘符或目录）及 `NextFreeDrive`（从 Z: 向下找）；自有 `From<&S>`（`S: AsRef<OsStr>`）和 `From<&MountPoint>`。[导出][w-host-mod] · [构造][w-host-wiring] · [生命周期][w-host-lifecycle] · [挂载类型][w-host-mount]
- **并发/预设。** 封闭 trait `OperationGuardStrategy` 有两个无变体标记类型 `FineGuard`（默认，命名空间共享/独占锁，接口 I/O 可并发；`start*` 要求 T/ctx 均 Sync）和 `CoarseGuard`（全局互斥；`start*` 要求 T/ctx 均 Send）。关联常量 `RAW: i32` 虽 `#[doc(hidden)]` 仍可达；封闭基 trait `Sealed` 无外部路径。`FileSystemParams` 公开 `use_dir_info_by_name`、`volume_params`、`debug_mode`，方法 `default_params` / `default_params_debug`（均默认不启用按名查询）。`DebugMode` 有 `none`、`all`、`enable_kind`、`disable_kind`、`From<DebugMode> for u32`；类型无 feature 门，只有 `debug` 开启才由构造器接 stderr、应用 mask。[策略/预设][w-host-guard] · [调试][w-host-debug] · [接线][w-host-native]
- **`VolumeParams`。** `new`；`prefix`、`filesystem_name` 写 UTF-16（prefix 非空选 `WinFsp.Net`，否则 `WinFsp.Disk`）；setter 返回 `&mut Self`，无公开 raw 字段。几何与卷身份：`sectors_per_allocation_unit`、`sector_size`、`max_component_length`、`volume_creation_time`、`volume_serial_number`。请求与缓存：`irp_timeout`、`irp_capacity`、`file_info_timeout`、`dir_info_timeout`、`volume_info_timeout`、`security_timeout`、`stream_info_timeout`、`extended_attribute_timeout`；`fsext_control_code` 为用户态须置零的控制码。能力：`case_sensitive_search`、`case_preserved_names`、`unicode_on_disk`、`persistent_acls`、`reparse_points`、`reparse_points_access_check`、`named_streams`、`extended_attributes`、`read_only_volume`、`device_control`、`allow_open_in_kernel_mode`、`no_reparse_points_dir_check`、`case_preseve_extended_attributes`（源码拼写）、`wsl_features`、`supports_posix_unlink_rename`。清理及分派：`post_cleanup_when_modified_only`、`flush_and_purge_on_cleanup`、`pass_query_directory_pattern`、`pass_query_directory_filename`、`directory_marker_as_next_offset`、`post_disposition_only_when_necessary`。构造固定启用 UserContext2 / 双缓冲、禁用 hard links，无对应 setter。[卷参数][w-volume-params]
- **`winfsp::service`。** `FileSystemServiceBuilder<'a, T>::new`；三个可选自定义 handler：`with_start(Fn() -> Result<T>)`（产生服务上下文）、`with_stop(Fn(Option<&mut T>) -> Result<()>)`、`with_control(Fn(Option<&mut T>, u32, u32, *mut c_void) -> i32)`（服务控制码/事件类型/事件数据，不是文件系统 `control`）；均 `Send + Sync`，前二者 `'a`，第三个 `'static`。`build(service_name, FspInit)` 注册并返回 `FileSystemService<T>`，`start` 启动服务循环线程、`stop` 发停机信号、`join` 等待并返回结果，Drop 执行 stop/join 后删除服务对象。三个 handler 可省，未提供时原生桥回 `STATUS_INVALID_PARAMETER`。内部 callback alias 不导出。[服务与 builder][w-service] · [服务桥][w-service-cb]

### 1.4 元数据、目录及实用类型

| 类型/模块 | 公开字段、方法和职责 |
| --- | --- |
| `filesystem::FileInfo` / `OpenFileInfo` | `FileInfo` 字段 `file_attributes`、`reparse_tag`、`allocation_size`、`file_size`、`creation_time`、`last_access_time`、`last_write_time`、`change_time`、`index_number`、`hard_links`（WinFsp 未实现，填 0）、`ea_size`（字节数）。`OpenFileInfo` 用 `AsRef<FileInfo>` / `AsMut<FileInfo>` 访问内嵌值；`set_normalized_name(&[u16], Option<u16>)` 写规范化名称，可加首码元；`normalized_name_size` 给字节长度。[元数据][w-file-meta] |
| `VolumeInfo` / `FileSecurity` / `ModificationDescriptor` | 卷数据字段 `total_size`、`free_size`；`set_volume_label`（至多 32 个 UTF-16 码元）。安全查询结果字段 `reparse`、`sz_security_descriptor`、`attributes`；`ModificationDescriptor::as_mut_ptr` 给 `PSECURITY_DESCRIPTOR`，无公开字段。属性与权限用 raw 整数位/别名，EA 走缓冲区，无独立高层 EA 编解码器。[卷信息][w-volume-info] · [安全类型][w-security] · [模块导出][w-fs-mod] |
| `DirBuffer` / `DirBufferLock` / `DirMarker` | `DirBuffer::new`；`acquire(reset, capacity_hint)` 得借用 guard，`DirBufferLock::write` 追加 `DirInfo`，Drop 解锁；`DirBuffer::read` 按 marker 写输出切片并返回字节量。marker 无公开构造；`reset`、`is_none`、`is_parent`（`..`）、`is_current`（`.`）、`inner` → `Option<&[u16]>`、`inner_as_cstr` → `Option<&U16CStr>`。[目录缓冲][w-dir-buf] |
| `DirInfo<N=255>` / `StreamInfo<N=255>` / `WideNameInfo<N=255>` | `DirInfo::new`、`file_info_mut`；`StreamInfo::new` 及字段 `stream_size`、`stream_alloc_size`。封闭的 `WideNameInfo` 也适用于 `NotifyInfo`；`reset` 无默认，`set_name_raw` / `set_name` / `set_name_cstr` 写 UTF-16，`append_to_buffer` 复用游标搬记录、`finalize_buffer` 写终止；后五项有默认。其隐藏 supertrait `WideNameInfoInternal` 无可导入外部路径，`name_buffer` / `set_size` / `add_to_buffer_internal` 非正常入口。[目录记录][w-dir-info] · [流记录][w-stream] · [命名 trait][w-wide-info] |
| `notify::Notifier` / `NotifyInfo<N=255>`（`notify`） | `Notifier::notify(&NotifyInfo<N>)` 发送单条变化；`NotifyInfo::new`，公开字段 `filter: u32`、`action: u32`，名字和缓冲接口复用 `WideNameInfo`，无专用 action/filter 枚举。`Timer` 及 `Timer::create` 不可从外部访问。[通知导出][w-notify-mod] · [发送][w-notifier] · [记录][w-notify-info] |
| `util::VariableSizedBox<T>` | `new(size)` 按字节零初始化；`as_mut_ptr` 给 FFI 指针（零长为 null）；`unsafe as_ref` 提取已有效初始化的固定前缀；`len` 给字节数。无 `handle-util` 依赖。[util 导出][w-util-mod] · [变长分配][w-vsb] |
| `util` 句柄族（`handle-util`） | `HandleCloseHandler::close(HANDLE)` 必写；`Win32HandleDrop` 用 CloseHandle，`NtHandleDrop` 用 NtClose；别名 `Win32SafeHandle` / `NtSafeHandle` 专门化 `SafeDropHandle<T>`。它与 `AtomicHandle<T>` 均有 `handle`、`invalidate`（后者原子交换），均 Drop 关闭有效句柄；`From<SafeDropHandle<T>> for AtomicHandle<T>` 移交所有权。`HandleInnerMut<T>::handle_mut` 必写，库仅为 `SafeDropHandle` 实现。不同 windows crate 版本 HANDLE 的 `From` 和借用适配见各 feature，AtomicHandle 没有可变借用，SafeDropHandle 没有注释声称的 Deref。[句柄接口与适配][w-handles] |

### 1.5 常量、错误、初始化与构建辅助

- **`winfsp::constants`。** `FspCleanupFlags::is_flagged(u32)` 检查单个枚举位：`FspCleanupDelete=0x01`、`FspCleanupSetAllocationSize=0x02`、`FspCleanupSetArchiveBit=0x10`、`FspCleanupSetLastAccessTime=0x20`、`FspCleanupSetLastWriteTime=0x40`、`FspCleanupSetChangeTime=0x80`。`FspTransactKind`（调试掩码）共有 23 值：按 `FspFsctlTransact<Suffix>Kind` 拼接的 22 个后缀 `Reserved`、`Create`、`Overwrite`、`Cleanup`、`Close`、`Read`、`Write`、`QueryInformation`、`SetInformation`、`QueryEa`、`SetEa`、`FlushBuffers`、`QueryVolumeInformation`、`SetVolumeInformation`、`QueryDirectory`、`FileSystemControl`、`DeviceControl`、`Shutdown`、`LockControl`、`QuerySecurity`、`SetSecurity`、`QueryStreamInformation`，另有 `FspFsctlTransactKindCount`。常量 `FSP_FSCTL_` 前缀下的 `TRANSACT_PATH_SIZEMAX`、`TRANSACT_REQ_BUFFER_SIZEMAX`、`TRANSACT_RSP_BUFFER_SIZEMAX`、`DEFAULT_ALIGNMENT`、`DEVICECONTROL_SIZEMAX`、`TRANSACT_BUFFER_SIZEMIN`、`TRANSACT_REQ_SIZEMAX`、`TRANSACT_RSP_SIZEMAX`，以及 `MAX_PATH=260`，给出路径、事务及 payload 限额、设备控制限额与对齐。[常量与枚举][w-constants]
- **`winfsp::{FspError, Result}`。** `FspError` 非穷尽：`HRESULT(i32)`、`WIN32(u32)`、`NTSTATUS(i32)`、`IO(std::io::ErrorKind)`，用于 `Result<T> = std::result::Result<T, FspError>`。`to_ntstatus` 映射 Win32/HRESULT 和常用 Rust I/O 错误，未匹配的 ErrorKind 返回 `STATUS_UNEXPECTED_IO_ERROR`。自有 `From<std::io::Error>` 优先 OS 码；windows 0.61 总是有 `From<WIN32_ERROR>`、`From<NTSTATUS>`、`From<HRESULT>`、`From<windows::core::Error>`；`windows-56` / `windows-62` 各加四种，`windows-60` 只加前两种（0.60/0.61 的 core 错误类型共用）。[错误和转换][w-error]
- **初始化。** `winfsp_init() -> Result<FspInit>` 先按架构 DLL 文件名加载，失败且启用 `system` 才从注册表回退；`winfsp_init_or_die() -> FspInit` 失败则退出进程。`FspInit` 是不可直接构造、无公开成员的非穷尽初始化令牌，交给 service builder。[初始化][w-init]
- **构建。** `winfsp::build::winfsp_link_delayload()`（模块门控 `delayload`）是唯一高层 build helper，读取 Cargo 目标 OS/arch/env/ABI；匹配 Windows x86/x86_64/AArch64 的 MSVC 或 GNU LLVM（`target_env=gnu, target_abi=llvm`），发相应 delayimp/DELAYLOAD 或 delayload 参数。[构建 helper][w-build]
- **公共项索引补充。** [同源码高层 rustdoc 全索引][w-high-all] 有 54 个顶层 item（含两种外部字符串重导出，不含模块、成员），其中 7 个自有 trait：上述 3 个操作/异步/通知 trait 和 `WideNameInfo`、`OperationGuardStrategy`、`HandleCloseHandler`、`HandleInnerMut`。rustdoc 默认不显示隐藏项或未启用的 Windows 适配。自有 `Default`：`VolumeParams`、`FileSystemServiceBuilder`、`DirBuffer`、`DirInfo`、`StreamInfo`、`NotifyInfo` 委托 `new`，`DebugMode` 委托 `none`，`VariableSizedBox` 为零长。trait 注释提到的 `FileContextMode` 不是此提交的公开项；内部 `Interface`、异步桥和 examples 不计。[根导出][w-exports] · [文件系统导出][w-fs-mod] · [工作区][w-workspace]

### 1.6 `winfsp-sys`（独立 raw FFI）

同工作区的独立 Cargo 包，Rust 路径 `winfsp_sys`，高层在 Windows 依赖它但没有 `winfsp::sys`/整包重导出。默认包含 `OUT_DIR/bindings.rs`；`docsrs` 跳过运行时生成/链接，改在 crate 根重导出预生成文件（内部 `bindings` 模块自身不公开）。唯一手写公开项是两个 `u32` 别名 `FILE_ACCESS_RIGHTS`、`FILE_FLAGS_AND_ATTRIBUTES`，其余包括位域访问器均属 raw 绑定。[raw 根入口][w-raw-lib] · [高层根][w-exports]

| ABI 功能 | 第一层入口与索引 |
| --- | --- |
| 文件系统/卷 | `FSP_FILE_SYSTEM_INTERFACE`、`FSP_FILE_SYSTEM`、`FSP_FSCTL_*`：操作表、对象、卷和请求/响应结构；`FspFsctl*`、`FspMount*`、`FspFileSystem*`：卷、挂载、分派、请求、通知。[原始操作表][w-raw-vtable] · [卷/挂载][w-raw-volume] · [FS API][w-raw-fs] |
| 扩展数据与安全 | `FspFileSystemAddEa` / `FspFileSystemEnumerateEa`、目录/流/重解析 helper、`Fsp*Security*` / `FspPosix*` / `FspPath*`：缓冲、权限、路径。[EA 等][w-raw-fs] · [安全/路径][w-raw-sec] |
| 服务与诊断 | `FspService*`、日志/状态、`FspLaunch*`。[服务/launcher][w-raw-services] |

[固定 SHA 的完整 bindgen 快照][w-raw-bindings] 可直接搜函数签名、常量、字段、嵌套结构与位域。[相同绑定快照的发布 rustdoc 全索引][w-raw-all] 逐项链接 **359 个顶层 item**：74 struct、7 union、134 extern 函数、65 type alias（含手写两项）、77 常量、2 static。这个数字不计结构成员，不代表所有构建的结果。master 的构建以 bindgen 0.72 从 `winfsp.h`、`fsctl.h` 和 `launch.h` 生成，按 `Fsp.*` 函数、`FSP.*` / `Fsp.*` 类型、`FSP_.*` / `Fsp.*` / `CTL_CODE` 变量及依赖类型筛选。默认用 vendored 头/导入库（[vendored revision][w-raw-vendor] `5251dcbce93a334cc2b69565eb43de42eeaa2a64`），可设 `WINFSP_DLL_OUTPUT_PATH` 复制 DLL；`system` 使用本机注册表定位头/库，要求 Windows 构建宿主。master 支持上述三架构的 MSVC/GNU LLVM，查 WOW6432Node 和 SOFTWARE 两处 WinFsp 键；[同版发布 sys 构建脚本][w-sys-old-build] 仅识别 MSVC 和旧 WOW6432Node 路径。实际生成与链接取决于目标、SDK 和头文件。 [输入选择][w-sys-input] · [生成/目标][w-sys-build]

## 2. Dokan

### 2.1 平台、版本与公开路径

`dokan` 与 `dokan-sys` 均为 `#![cfg(windows)]`，Cargo 都未定义 feature（依赖的 feature 不是本包 feature）；docs.rs 配置目标 `x86_64-pc-windows-msvc`。`dokan-sys` 构建脚本只接受 `x86`、`x86_64`。高层 crate 的 `data`、`file_system`、`file_system_handler`、`notify` 是**私有模块**，各公开项都在 `dokan::…` 根路径；`operations`、`operations_helpers`、`to_file_time` 没有公开路径，所以那些 C 桥接函数和 `ToFileTime` 不是应用 API。[高层 manifest][d-manifest] · [sys manifest][d-sys-manifest] · [根导出][d-root] · [数据重导出][d-data] · [构建脚本][d-build]

`0.3.1+dokan230` 对应 Git 子模块固定的 **Dokany 2.3.0**，并非旧笔记采用的原生版本。[gitlink][d-native-tree] · [同版 C 头][d-native-version]。crates.io 正式发布的两包仍是 `0.3.1+dokan206`，包内 VCS 元数据均为 [`d88cbf15d681b37b4cb5cd5e79f0f90d877219b5`][d-release-commit]；两包的 docs.rs 发布构建均未生成可用的 rustdoc。从发布源码到本基线，可见差异包括 `OperationInfo::delete_on_close` / `DOKAN_FILE_INFO.DeleteOnClose` → `delete_pending` / `DeletePending`、移除 `MountPointList::len`、`FillDataError` 的显式 `Into<NTSTATUS>` 改为 `From<FillDataError> for NTSTATUS`、`MountFlags` 换用 bitflags 2，以及 raw close-wait 的注册、注销与 `PDOKAN_HANDLE`。不把旧页上的方法算入下表。[高层发布][d-release] · [sys 发布][d-sys-release] · [高层构建记录][d-docs-build] · [sys 构建记录][d-sys-docs-build] · [两个固定提交差异][d-compare] · [未发布变更说明][d-changelog]

### 2.2 `FileSystemHandler` 全部回调

`FileSystemHandler<'c, 'h: 'c>: Sync + Sized + 'h` 必须指定 `type Context: Sync + 'c`，存每次打开文件对象的上下文；**25 个回调均有默认实现**，没有额外的 Cargo feature/目标 cfg。`cleanup`、`close_file` 返回 `()` 且默认空操作；其余 **23** 个默认返回 `Err(STATUS_NOT_IMPLEMENTED)`，实际可用的文件系统通常要实现 `create_file` 等。`OperationResult<T> = Result<T, NTSTATUS>`。每项都有 `&'h self` 和 `&OperationInfo<'c, 'h, Self>`（仅 `create_file` 接 `&mut`）；除了带「仅卷/实例」标记的行和 `create_file`，还都接收 `file_name: &U16CStr` 与 `context: &'c Self::Context`。25 项均在构造器注册给原生操作表。[trait][d-handler] · [注册][d-register]

| 回调 | 用途、区分参数和成功结果 |
| --- | --- |
| `create_file` | 打开或创建对象。路径、`&IO_SECURITY_CONTEXT`（原生别名）、desired access、attributes、share access、create disposition / options、可变请求信息 → `CreateFileInfo<Context>`；桥保存 context/目录位，若有条件 create disposition 命中旧对象会按 `new_file_created` 转为 `STATUS_OBJECT_NAME_COLLISION`。 |
| `cleanup` | 此文件对象最后一个句柄关闭；`delete_pending()` 为真时在这里实际删。映射文件还可继续 I/O；不释放对象的最终上下文，不可通过此回调返回错误。 |
| `close_file` | 对象最终释放；清理资源，桥在返回后销毁 context。若对象复用而没有此回调，下一次 `create_file` 前先销毁旧 context。 |
| `read_file` | `offset: i64`、`&mut [u8]` 读到缓冲区 → 实读字节数 `u32`。 |
| `write_file` | `offset: i64`、`&[u8]` → 实写字节数 `u32`；`write_to_eof()` 为真时忽略 offset 作追加。 |
| `flush_file_buffers` | 将缓冲数据写入文件 → `()`；不是每次关闭的另一个名称。 |
| `get_file_information` | 取文件属性、时间、大小、链接数、文件索引 → `FileInfo`。 |
| `find_files` | 目录全量枚举；逐项调用 `FnMut(&FindData) -> FillDataResult`，成功 `()`。本 trait 约定从 pattern 版本返回 not implemented 时回退到这里。 |
| `find_files_with_pattern` | 多一个 `pattern: &U16CStr`，只填入匹配项；`STATUS_NOT_IMPLEMENTED` 时 Dokan 自行做匹配。 |
| `set_file_attributes` | 设 `file_attributes: u32` 的 Win32 位 → `()`。 |
| `set_file_time` | 分别传创建、访问、写入 3 个 `FileTimeOperation` → `()`。 |
| `delete_file` | 检查文件是否允许删除 → `()`，**不在此删除**；`delete_pending() == false` 可通知撤销。 |
| `delete_directory` | 对目录作同样的可删检查/撤销，实际删除也在 `cleanup` → `()`。 |
| `move_file` | 移动或改名；`new_file_name: &U16CStr`、`replace_if_existing: bool` → `()`。 |
| `set_end_of_file` | `offset: i64` 设逻辑 EOF（最后有效字节之后）→ `()`。 |
| `set_allocation_size` | `alloc_size: i64` 设已分配大小，不等同 EOF → `()`。 |
| `lock_file` | `offset/length: i64` 独占锁区间 → `()`。只在挂载时指定 `FILELOCK_USER_MODE` 才由实现处理。 |
| `unlock_file` | 同样的区间参数，解除已有锁 → `()`。同上门控；否则 Dokan 处理。 |
| `get_disk_free_space` | 仅卷/实例：取总量、空闲量及调用人可用空间 → `DiskSpaceInfo`。 |
| `get_volume_information` | 仅卷/实例：取卷与文件系统的名字、序号等信息 → `VolumeInfo`。 |
| `mounted` | 仅卷/实例：成功挂载时报告实际 `mount_point: &U16CStr` → `()`。 |
| `unmounted` | 仅卷/实例：卸载回调，仅请求信息 → `()`。 |
| `get_file_security` | `security_information: u32` 掩码、`PSECURITY_DESCRIPTOR` 输出、`buffer_length: u32` → 所需字节数 `u32`。空间不够仍返回所需长度，桥会报告 `STATUS_BUFFER_OVERFLOW`。 |
| `set_file_security` | 同样的掩码、描述符指针和长度，描述符为输入 → `()`。 |
| `find_streams` | `ALT_STREAM` 启用时枚举备用流（含 `::$DATA`）；逐项调用 `FnMut(&FindStreamData) -> FillDataResult` → `()`。 |

[打开、上下文管理桥][d-ops-open] · [目录/锁及删除语义][d-handler-path] · [卷与 descriptor 桥][d-ops-vol] · [原生 FindStreams 门控][d-native-streams]

### 2.3 挂载与通知

- **运行时。** `init()` 一次，先于其他操作；`FileSystemMounter::new(handler: &FSH, mount_point: &U16CStr, options: &MountOptions)` 配置借用的 handler、盘符或 NTFS 上的目录，`mount(&mut self) -> Result<FileSystem<…>, FileSystemMountError>` 获取实例。**这里不是阻塞到卸载的 API**：尽管 `mount` 注释如此写，实现调用的是在挂载完成或失败后返回的 `DokanCreateFileSystem`，不是 `DokanMain`；阻塞等关闭（`INFINITE`）再释放原生句柄的是 `FileSystem::drop`。用 `unmount(mount_point) -> bool` 请求解绑。`FileSystem::instance() -> FileSystemHandle` 取得可复制、可发送到其他线程的句柄，不拥有实例，也不携带其生命周期，勿在卸载之后使用。`FileSystem` 的 `PartialEq` 比较原生实例句柄。所有实例卸载后调用 `shutdown()`。[根生命周期][d-life] · [解绑][d-unmount] · [mounter/Drop][d-mounter] · [handle][d-handle] · [原生挂载契约][d-native-mount]
- **挂载选项。** `MountOptions<'a>` 的 7 个公开字段：`single_thread: bool`（仅一个事件处理线程）；`flags: MountFlags`；`unc_name: Option<&'a U16CStr>`（网络重定向 UNC）；`timeout: Duration`（请求超时，转成毫秒；0 交由 Dokan 采用文档默认 15 秒，可临时延长）；`allocation_unit_size`、`sector_size: u32`（几何参数）；`volume_security_descriptor: Option<[SCHAR; 16 * 1024]>`。有 `Default`（false、空 flags、两个 None、其余 0）；原生版本和挂载路径由 mounter 写入，不是字段。[选项定义与默认][d-options] · [原生参数构造][d-mounter]
- **`MountFlags: u32` 13 位。** `DEBUG`/`STDERR`（调试输出/标准错误）、`ALT_STREAM`（启用 `:stream`，未启用才拒绝含冒号的流路径）、`WRITE_PROTECT`（只读）、`NETWORK`/`REMOVABLE`（网络/可移除卷）、`MOUNT_MANAGER`（交给 Mount Manager）、`CURRENT_SESSION`（仅当前 session）、`FILELOCK_USER_MODE`（用户态锁）、`CASE_SENSITIVE`（路径区分大小写）、`ENABLE_UNMOUNT_NETWORK_DRIVE`（允许 Explorer 卸载网络驱动器）、`DISPATCH_DRIVER_LOGS`（向用户态转发驱动日志）、`ALLOW_IPC_BATCHING`（成批取内核事件并并行执行）。宏生成 `empty`、`all`、`bits`、`from_bits` / `from_bits_truncate` / `from_bits_retain`、`from_name`、`iter` / `iter_names`、`is_empty` / `is_all`、`intersects` / `contains`、`insert` / `remove` / `toggle` / `set`、`intersection` / `union` / `difference` / `symmetric_difference` / `complement` 和位运算。 [Rust 旗标声明][d-flags] · [同版本原生位定义][d-native-flags]
- **挂载错误和枚举。** `FileSystemMountError`：`General`（一般）、`DriveLetter`（坏盘符）、`DriverInstall`（驱动安装）、`Start`（驱动启动）、`Mount`（分配盘符/挂载点）、`MountPoint`（无效挂载点）、`Version`（版本不兼容），实现 `Error` / `Display` / `From<i32>`；后者按原生错误码转换，不是任意 `i32` 的受检解析。`list_mount_points(unc_only: bool) -> Option<MountPointList>` 列活动挂载，失败为 None；`&MountPointList` 实现 `IntoIterator<Item=MountPointInfo<'_>>`，list drop 释放原生列表（基线无 `len`）。`MountPointInfo<'a>` 字段 `device_type: DeviceType`、`mount_point` / `unc_name: Option<&'a U16CStr>`、`device_name: &'a U16CStr`、`session_id: u32`（全局是无符号全 1）；可从 `&DOKAN_MOUNT_POINT_INFO` 转换。`DeviceType`：`Disk`、`Network`，`From<u32>` 预期原生判别值。[错误][d-mount-error] · [挂载清单][d-mount-list]
- **主动通知。** 根路径 `notify_create(instance, path, is_dir)`、`notify_delete(instance, path, is_dir)`、`notify_update(instance, path)`、`notify_xattr_update(instance, path)`、`notify_rename(instance, old_path, new_path, is_dir, is_same_dir)`：分别为创建、已删除、属性改动、扩展属性改动、改名通知；首参 `FileSystemHandle`，路径均 `impl AsRef<U16CStr>`（原生要求**包含挂载点的绝对路径**），返回 `bool`。不触发删除动作；`notify_xattr_update` 不意味着存在高层 xattr 读写回调。[Rust 通知][d-notify] · [原生路径契约][d-native-notify]

### 2.4 请求信息、输出数据和根辅助函数

| 项 | 公开字段 / 方法 / 用途 |
| --- | --- |
| [`OperationInfo<'c, 'h, FSH>`][d-op-info]（字段私有） | Raw 入口 `new(PDOKAN_FILE_INFO)`，读取 `file_info() -> &DOKAN_FILE_INFO`、`mount_options() -> &DOKAN_OPTIONS`，恢复 `handler()`、`context()` 和 `drop_context(&mut self)`（清除并释放现有 context）；不因 `new` 签名未标 `unsafe` 就可传无效指针。请求属性 `pid`、`is_dir`、`delete_pending`、`paging_io`、`synchronous_io`、`no_cache`、`write_to_eof`；配置读回 `single_thread`、`mount_flags`、`mount_point`、`unc_name`、`timeout`、`allocation_unit_size`、`sector_size`；`reset_timeout(Duration) -> bool` 延长本次请求，`requester_token() -> Option<OwnedHandle>` 取调用进程令牌。 |
| [`CreateFileInfo<T>`][d-create-info] · [`FileInfo`][d-file-info] | 打开返回 `context: T`、`is_dir`、`new_file_created: bool`。属性返回 `attributes: u32`、`creation_time` / `last_access_time` / `last_write_time: SystemTime`、`file_size: u64`、`number_of_links: u32`、`file_index: u64`；`to_raw_struct(&self) -> BY_HANDLE_FILE_INFORMATION`。 |
| [`FindData` / `FindStreamData`][d-find-data] | 目录项字段 `attributes: u32`、`creation_time` / `last_access_time` / `last_write_time: SystemTime`、`file_size: u64`、`file_name: U16CString`；流字段 `size: i64`、`name: U16CString`（`:streamname:$streamtype`）。其 `ToRawStruct` 转换是 crate 私有。 |
| [`DiskSpaceInfo`][d-space-info] · [`VolumeInfo`][d-vol-info] | `byte_count`（调用者总量）、`free_byte_count`（全盘空闲）、`available_byte_count`（调用者可用量），均 `u64`。卷字段 `name` / `fs_name: U16CString`、`serial_number` / `max_component_length` / `fs_flags: u32`。 |
| [`FileTimeOperation`][d-file-time] · [`FillDataError` / `FillDataResult`][d-fill-data] | 时间操作 `SetTime(SystemTime)`、`DontChange`、`DisableUpdate`、`ResumeUpdate`，有 `From<*const FILETIME>`（输入有效 FILETIME 指针，0/-1/-2 为哨兵）。填充返回 `Result<(), FillDataError>`，变体 `NameTooLong`（超原生名称上限）、`BufferFull`（原生缓冲满）；转 `NTSTATUS` 分别为 `STATUS_INTERNAL_ERROR`、`STATUS_BUFFER_OVERFLOW`，也实现 `Display` / `Error`。 |

其余高层根辅助：

- [版本与常量][d-life]：`get_lib_version() -> u32`、`get_driver_version() -> u32` 分别查询已加载 DLL / 已安装驱动；`WRAPPER_VERSION`、`MAJOR_API_VERSION`、`DRIVER_NAME`、`NP_NAME` 来自同版 raw 的生成常量，`IO_SECURITY_CONTEXT` 是 `DOKAN_IO_SECURITY_CONTEXT` 的重导出。
- [文件名匹配][d-pattern]：`is_name_in_expression(expression, name, ignore_case) -> bool`，前两参 `impl AsRef<U16CStr>`。[打开旗标转换][d-create-flags]：`map_kernel_to_user_create_file_flags(desired_access, file_attributes, create_options, create_disposition) -> UserCreateFileFlags`，输出字段 `desired_access: ACCESS_MASK`、`flags_and_attributes: u32`、`creation_disposition: u32`，转成 Win32 CreateFile 用的形式。
- [错误辅助][d-win32-err]：`map_win32_error_to_ntstatus(DWORD) -> NTSTATUS`、`win32_ensure(bool) -> Result<(), NTSTATUS>`（false 读取 `GetLastError`；不用于 false 仍可表示 I/O pending 的场合）。
- [调试][d-debug]：`DebugStream::{Stdout, Stderr}`，`set_debug_stream(DebugStream)`、`set_lib_debug_mode(bool)`、`set_driver_debug_mode(bool) -> bool`；这个快照 `set_debug_stream` 对 `Stdout` 传 TRUE，`Stderr` 传 FALSE，而原生以 TRUE 设置 `g_UseStdErr`。勿根据变体名称推定实际流向。[原生布尔值设置][d-native-debug]

### 2.5 `dokan-sys` 和构建边界

这是**单独的 C ABI surface**，大部分是仓库内手写绑定，只有版本常量从 C 头生成。第一层索引如下；字段/参数型别可逐项进入固定源码，不把这些名字并入 Rust 回调计数。

| 类别 | 第一层索引 |
| --- | --- |
| [类型、指针和配置][d-raw-data] | `DOKAN_HANDLE`、`PDOKAN_HANDLE`；`DOKAN_OPTIONS`、`DOKAN_FILE_INFO`、`DOKAN_ACCESS_STATE`、`DOKAN_IO_SECURITY_CONTEXT` 及对应 `P…` 指针别名；目录注入 `PFillFindData`、`PFillFindStreamData`；`VOLUME_SECURITY_DESCRIPTOR_MAX_SIZE` 和 `DOKAN_OPTION_*` 13 位，与高层 flags 同名后缀。 |
| [操作表][d-raw-ops] · [状态和挂载点][d-raw-codes] | `DOKAN_OPERATIONS` 是含 25 个 `Option<extern "stdcall" fn…>` 的结构，字段与上表对应（实际一一绑定见 [mounter][d-register]），另有 `PDOKAN_OPERATIONS`。`DOKAN_MOUNT_POINT_INFO`、`PDOKAN_MOUNT_POINT_INFO`；`DOKAN_SUCCESS` 与 7 个 `DOKAN_*_ERROR` 型/总错误码（含 `DOKAN_ERROR`）。 |
| [extern 函数（1）][d-raw-fns] | `DokanInit`、`DokanShutdown`、`DokanMain`、`DokanCreateFileSystem`、`DokanIsFileSystemRunning`、`DokanWaitForFileSystemClosed`、`DokanRegisterWaitForFileSystemClosed`（callback/context/timeout）、`DokanUnregisterWaitForFileSystemClosed`、`DokanCloseHandle`、`DokanUnmount`、`DokanRemoveMountPoint`；`DokanIsNameInExpression`、`DokanVersion`、`DokanDriverVersion`、`DokanResetTimeout`、`DokanOpenRequestorToken`、`DokanGetMountPointList`、`DokanReleaseMountPointList`。 |
| [extern 函数（2）][d-raw-fns] | `DokanMapKernelToUserCreateFileFlags`、`DokanNotifyCreate`、`DokanNotifyDelete`、`DokanNotifyUpdate`、`DokanNotifyXAttrUpdate`、`DokanNotifyRename`、`DokanNtStatusFromWin32`、`DokanUseStdErr`、`DokanDebugMode`、`DokanSetDebugMode`。 |
| [`dokan_sys::win32`][d-raw-win32] | 仓库独有公开辅助模块：`WIN32_FIND_STREAM_DATA { StreamSize, cStreamName }` / `PWIN32_FIND_STREAM_DATA`，两个 `FILE_DEVICE_*_FILE_SYSTEM`；`FILE_*` 族涵盖创建处分/选项/结果及写位置哨兵（完整常量及值在索引链接）。 |
| [生成的 `version.rs`][d-version-gen] | `DOKAN_VERSION = 230`、`DOKAN_MINIMUM_COMPATIBLE_VERSION = 200`、`DOKAN_DRIVER_NAME = "dokan2.sys"`、`DOKAN_NP_NAME = "Dokan2"`、`DOKAN_MAJOR_API_VERSION = "2"`。从 gitlink 固定的 [`dokan.h`][d-native-version]、[`sys/public.h`][d-native-major] 读取宏，原样包括到 crate root。 |

`dokan-sys` 的构建脚本编译、执行 C 版本生成器，校验 Cargo `+dokan230` 后缀并链接 `dokan2`。查找 `DokanLibrary2_LibraryPath_x86` / `DokanLibrary2_LibraryPath_x64`；缺失时从 gitlink 编译原生 DLL 与 import library；设 `DOKAN_DLL_OUTPUT_PATH` 时强制构建并复制 DLL。MSVC 与非 MSVC 编译参数分支不同。这里是链接配置（不是高层 Rust build helper），也不负责安装运行期内核驱动。[构建脚本][d-build] · [构建说明][d-readme]

## 3. fuser

### 3.1 平台、features 与发布

本节是 [master 固定提交][f-commit] 的 `fuser 0.18.0`，edition 2024，MSRV 1.85。公开模块只有 `consts`（选取的协议常量）及 feature `experimental` 下的 `experimental`，其余高层类型/函数在根路径。`default = []`；`experimental` 启用 `async-trait` 和 `tokio`，`libfuse2` / `libfuse3` 均启用 `libfuse`；`serializable` 开启相应类型的 serde 派生；`macos-no-mount` 仅供 macOS 编译检查；没有 `abi-*` feature；Cargo 还有隐式依赖 feature `async-trait`、`tokio`、`serde`，单独启用它们并不启用本包 `experimental` / `serializable` 的 cfg。`fuser-tests` 及 examples 不属库 API。[manifest][f-manifest] · [根导出][f-export] · [平台构建][f-build]

同版本 [crates.io 发布包][f-archive] 的 VCS 是 [`9c957f74efe715112049298cdf1d601781829c8d`][f-release]，**不是 master**。已核对的代表差异：master 新增 `statx` / `tmpfile` / `syncfs` 和相关 `Statx*` / `ReplyStatx` 类型；创建类回调新增 `Owner`，`open` 参数变化，请求身份 `Request::{uid,gid}` / `experimental::RequestContext::{user_id,group_id}` 改为可选；另新增 `FileAttr: TryFrom<&Metadata>`、`Notifier::{expire_entry,inc_epoch}`、目录回复 `remaining_capacity`，`BackgroundSession.guard` 不再公开；发布版有 `macfuse-4-compat`，master 已无；非 macOS 自报的 ABI 由 7.40 增至 7.44。[发布元数据][f-vcs] · [固定提交对照][f-compare]。因此 [发布版 Linux rustdoc][f-release-docs] 的 41 个方法并不是这里的 44 个；macOS 独有 3 项在 Linux docs.rs 视图不可见，不能把其缺项算作版本删除。

### 3.2 `Filesystem` 回调全表

[`Filesystem: Send + Sync + 'static`][f-trait] 无关联类型；声明 **47 个具名方法，全部默认**（非 macOS 编译 44；macOS 47）。只有 `batch_forget` 的元素类型 `ForgetOne` 没有可导入公有路径，虽然它在公开 trait 签名中出现且有 `nodeid()`、`nlookup()`；普通下游无法直接书写该 override 签名，正常通过默认路径覆写 `forget`。因此 47 是**声明计数**（46 个可直接从公开路径书写；非 macOS 为 43 个），不是说每个签名都可正常覆写。下表省略接收器和 `&Request`（`destroy` 无请求参数）；`init` / `destroy` 用 `&mut self`，其他用 `&self`。`ino` / `parent` 为 `INodeNo`，`fh` 为 `FileHandle`；默认错误指调用对应 Reply 的 `error`。[根导出][f-export] · [ForgetOne][f-forget] · [默认/定义][f-trait]

| 回调 | 用途与区分参数 | 回复、默认及门控 |
| --- | --- | --- |
| `init` | 握手，`&mut KernelConfig`。 | `io::Result<()>`，默认 `Ok(())`；可拒绝握手。 |
| `destroy` | 连接退出时清理。 | 无 Reply，默认空；由 Session 的 DESTROY 与退出路径组织。 |
| `lookup` | 父 inode、`&OsStr` 名称，查目录项。 | `ReplyEntry`；ENOSYS。 |
| `forget` | `ino, nlookup: u64`，减少 lookup 引用。 | 无 Reply、空；卸载不保证逐个收到。 |
| `batch_forget` | `nodes: &[ForgetOne]`，批量减引用。 | 无 Reply；默认遍历调用 `forget`。 |
| `getattr` | inode、可选 fh 查属性。 | `ReplyAttr`；ENOSYS。 |
| `statx` | inode、可选 fh、`flags: u32` / `StatxMask`，查扩展属性/创建时间。 | `ReplyStatx`；ENOSYS 后内核本连接退回 getattr。方法无 OS cfg；Linux 请求需 ABI 7.38 起。 |
| `setattr` | inode；可选 mode/uid/gid/size、atime/mtime（`TimeOrNow`）、ctime/crtime/chgtime/bkuptime（`SystemTime`）、fh、`BsdFileFlags`；另有 `kill_suid_gid`。 | `ReplyAttr`；ENOSYS，线格式缺少的平台字段传 None。 |
| `readlink` | inode，取符号链接目标。 | `ReplyData`；ENOSYS。 |
| `mknod` | parent/name/mode/umask/rdev/`Owner`，建普通、设备、FIFO 或 socket 节点。 | `ReplyEntry`；ENOSYS。 |
| `mkdir` | parent/name/mode/umask/`Owner`，建目录。 | `ReplyEntry`；ENOSYS。 |
| `unlink` | parent/name，删除非目录的目录项。 | `ReplyEmpty`；ENOSYS。 |
| `rmdir` | parent/name，删除目录。 | `ReplyEmpty`；ENOSYS。 |
| `symlink` | parent/link_name/`target: &Path` / `Owner`，建符号链接。 | `ReplyEntry`；**EPERM**。 |
| `rename` | 旧/新 parent 和名称、`RenameFlags`、`Option<Owner>`。 | `ReplyEmpty`；ENOSYS。Linux 扩展 flag 来自 RENAME2，只有 WHITEOUT 且 ID 有效才带 Owner；macFUSE 普通 RENAME 可带 flags。 |
| `link` | 源 inode、新 parent/name，建硬链接。 | `ReplyEntry`；**EPERM**。 |
| `open` | inode、`OpenFlags`、`kill_suid_gid`。 | `ReplyOpen`；默认成功 `opened(FileHandle(0), FopenFlags::empty())`。 |
| `read` | inode/fh/offset:u64/size:u32/`OpenFlags` / 可选 `LockOwner`。 | `ReplyData`；ENOSYS。通常足量（EOF/错误除外），direct I/O 反映短读；flags/owner 从 ABI 7.9。 |
| `write` | inode/fh/offset:u64/`&[u8]` / `WriteFlags` / `OpenFlags` / 可选 `LockOwner`。 | `ReplyWrite`；ENOSYS；页缓存写入时调用者/句柄不一定与原请求一致；OpenFlags/owner 从 ABI 7.9。 |
| `flush` | inode/fh/`LockOwner`，每个描述符 close 可能触发，同一 open 可多次。 | `ReplyEmpty`；ENOSYS。可回报写错误、处理 owner 锁；非 fsync，也不保证调用。 |
| `release` | inode/fh/`OpenFlags` / 可选 `LockOwner` / `flush: bool`，打开句柄最后引用释放。 | `ReplyEmpty`；默认 `ok()`；不把错误送回触发 close/munmap 的调用者。 |
| `fsync` | inode/fh/`datasync: bool`，文件同步。 | `ReplyEmpty`；ENOSYS；datasync 只要求数据。 |
| `opendir` | inode/`OpenFlags`，打开目录流。 | `ReplyOpen`；默认成功 `opened(FileHandle(0), FopenFlags::empty())`。 |
| `readdir` | inode/fh/`offset: u64`，枚举目录。 | `ReplyDirectory`；ENOSYS；缓冲上限在 Reply 中，EOF 空列表。 |
| `readdirplus` | inode/fh/`offset: u64`，枚举时附属性。 | `ReplyDirectoryPlus`；ENOSYS；收到请求取决于 `FUSE_DO_READDIRPLUS` 等能力。 |
| `releasedir` | inode/fh/`OpenFlags`，释放目录流。 | `ReplyEmpty`；默认 `ok()`。 |
| `fsyncdir` | inode/fh/datasync，目录同步。 | `ReplyEmpty`；ENOSYS。 |
| `statfs` | inode，文件系统容量/统计。 | `ReplyStatfs`；默认 `statfs(0,0,0,0,0,512,255,0)`。 |
| `setxattr` | inode/name/value、`flags: i32`、`position: u32`（macOS wire 扩展）。 | `ReplyEmpty`；ENOSYS；扩展 `setxattr_flags` 非零在分发前拒绝 ENOTSUP。 |
| `getxattr` | inode/name/size:u32，读取 xattr。 | `ReplyXattr`；ENOSYS；size=0 探长度，否则给数据，放不下 ERANGE。 |
| `listxattr` | inode/size:u32，枚举 xattr 名称。 | `ReplyXattr`；ENOSYS；同样的长度探测/ERANGE 约定。 |
| `removexattr` | inode/name，移除 xattr。 | `ReplyEmpty`；ENOSYS。 |
| `access` | inode/`AccessFlags`，检查权限。 | `ReplyEmpty`；ENOSYS；`DefaultPermissions` 时由内核检查。 |
| `create` | parent/name/mode/umask/`flags: i32` / `kill_suid_gid` / `Owner`，创建并打开。 | `ReplyCreate`；ENOSYS 时内核可回退 `mknod + open`。 |
| `getlk` | inode/fh/`LockOwner` / start/end:u64 / typ:i32 / pid:u32，查 POSIX 锁。 | `ReplyLock`；ENOSYS；未实现仍可用内核本地锁。 |
| `setlk` | 同 `getlk` 参数，另有 `sleep: bool`；更新 POSIX 锁。 | `ReplyEmpty`；ENOSYS；SETLK/SETLKW 共用，后者 sleep=true；owner 区别于 PID。 |
| `bmap` | inode/blocksize:u32/idx:u64，文件块到设备块。 | `ReplyBmap`；ENOSYS，面向块设备连接。 |
| `ioctl` | inode/fh/`IoctlFlags` / cmd:u32 / in_data:&[u8] / out_size:u32。 | `ReplyIoctl`；ENOSYS；unrestricted ioctl 分发前拒绝。 |
| `poll` | inode/fh/`PollNotifier` / `PollEvents` / `PollFlags`。 | `ReplyPoll`；ENOSYS；可留 notifier 稍后唤醒。 |
| `fallocate` | inode/fh/offset:u64/length:u64/mode:i32，预分配或打洞。 | `ReplyEmpty`；ENOSYS。 |
| `lseek` | inode/fh/offset:i64/whence:i32，定位。 | `ReplyLseek`；ENOSYS。 |
| `copy_file_range` | 源/目的 inode、fh、offset:u64，len:u64 和 `CopyFileRangeFlags`。 | `ReplyWrite`；ENOSYS。 |
| `tmpfile` | parent/mode/umask/flags:i32/`kill_suid_gid` / `Owner`，创建 O_TMPFILE 匿名文件。 | `ReplyCreate`；ENOSYS 令内核本连接禁用此请求，并向调用者回 EOPNOTSUPP。 |
| `syncfs` | 根 inode，整个文件系统持久化。 | `ReplyEmpty`；ENOSYS 令内核本连接停发该请求。本提交注释说明仅 fuseblk/virtiofs 转发；fuser 的普通挂载不属两者，经 `Session::from_fd` 接入这类连接才可能触发。 |
| `setvolname` | **macOS cfg**，新卷名 `&OsStr`。 | `ReplyEmpty`；ENOSYS；协商 `FUSE_VOL_RENAME`。 |
| `exchange` | **macOS cfg**，两组 parent/name、options:u64，macFUSE exchange。 | `ReplyEmpty`；ENOSYS，上游未文档化 OS 契约。 |
| `getxtimes` | **macOS cfg**，inode，取 bkuptime/crtime。 | `ReplyXTimes`；ENOSYS；协商 `FUSE_XTIMES`。 |

[节点/属性][f-cb-node] · [读写/目录][f-cb-io] · [xattr/锁][f-cb-meta] · [扩展及 macOS][f-cb-extra]。idmapped mount 的创建所有者 `Owner` 不等于请求调用者 UID/GID；`kill_suid_gid` 与 `FUSE_HANDLE_KILLPRIV_V2` 协商有关，不能替代清理 `security.capability` 的责任。[Owner/whiteout 分发][f-owner-dispatch] · [调用者 ID 屏蔽][f-mask]

常规 `Filesystem` 方法是同步 `fn`；按值 Reply 可交给别的线程稍后完成，发送消耗实例，未回复即 Drop 则向内核回 EIO。`init`、`destroy` 由 Session 处理，`SETLK/SETLKW`、`RENAME/RENAME2` 分别汇合，私有的 opcode 列中 `FUSE_INTERRUPT`、`FUSE_NOTIFY_REPLY`、`CUSE_INIT` 在分发器仍是 TODO → ENOSYS（没有 trait 回调）。不在私有 opcode 表中的请求不进入 trait。[请求生命周期][f-life] · [DESTROY 分派][f-destroy-wire] · [Reply 内部][f-reply-raw] · [opcode][f-opcode] · [解析器][f-parser] · [分发器][f-dispatch]

### 3.3 会话、挂载与主动通知

- **挂载入口。** `mount(filesystem, mountpoint, &Config)` 阻塞运行；`spawn_mount` 在同步握手后进入后台。`Session<FS>` 方法为 `new`（挂载 + INIT）、`from_fd`（已有连接的 `OwnedFd`，显式 `SessionACL` + `Config`，自行握手、不挂载）、`run`、`spawn`、`unmount`、`unmount_callable`、`notifier`，另有 `AsFd::as_fd`。`SessionUnmounter::unmount` 可留到另一个线程调用。`BackgroundSession` 的公开方法 `umount_and_join`（源拼写）、`join`（不先卸载）、`notifier`；无公开字段。后台句柄 Drop 通常卸载后等 destroy，不应在自己的回调里 Drop；已有 fd、卸载失败或卸载后连接仍过久则 detach。[根函数][f-mount] · [Session 构造][f-session] · [线程][f-workers] · [卸载][f-unmount] · [背景句柄][f-bg]
- **`Config` / `MountOption` / `SessionACL`。** non-exhaustive 的 `Config` 有 `Default`：`mount_options: Vec<MountOption>` 空、`acl: SessionACL` 为 Owner、`n_threads: Option<usize>` 为 None（1）、`clone_fd: bool` 为 false。Linux 才允许多个 worker；0 非法；`clone_fd` 对多 worker 在 Linux ≥4.5 可克隆 fd（否则共享 channel）。`MountOption` 的 18 个变体：`FSName(String)`、`Subtype(String)`、`CUSTOM(String)`、`AutoUnmount`、`DefaultPermissions`、`Dev`/`NoDev`、`Suid`/`NoSuid`、`RO`/`RW`、`Exec`/`NoExec`、`Atime`/`NoAtime`、`DirSync`、`Sync`/`Async`。相反选项冲突；公共类型无 `from_str`；Linux FSName 只禁 NUL，其他平台的 FSName 与所有平台的 Subtype/CUSTOM 还禁逗号、反斜线。`SessionACL` 变体 `Owner`（挂载者 EUID）、`RootAndOwner`、`All`，后两者映射为 `allow_other`，`RootAndOwner` 在 Rust 分发再过滤。`AutoUnmount` 需要非 Owner ACL，仍受系统策略；`DefaultPermissions` 是内核权限检查，不是 ACL 的别名。[选项与校验][f-opts] · [ACL][f-acl] · [请求过滤][f-acl-dispatch]
- **构建与协议。** Linux、FreeBSD、DragonFly、OpenBSD、NetBSD 在未选 `libfuse` 时使用 pure Rust；macOS 默认经 pkg-config 走 fuse ≥2.6，`macos-no-mount` 分支不能真挂载。其余 libfuse 构建分支优先显式 `libfuse3`（≥3.0）再 `libfuse2`（≥2.6）；只开 `libfuse` 则自动先探 3 再探 2。本库面向 Unix；构建脚本有 fallback 不代表全部 Unix 可用。纯 Rust Linux 先尝试 `mount(2)`，权限不足或要求 AutoUnmount 时走 helper；BSD 路径经 helper（候选 `fusermount3`、`fusermount`、`mount_fusefs`，`FUSERMOUNT_PATH` 可指定）。**不是简单 libfuse wrapper**：libfuse2/3 可负责挂载、解绑和取得 fd，`read`/请求解码、Rust 回调分发、`writev` 回复仍在 Rust，不把 Filesystem 交给 libfuse 事件循环。握手最低 7.6，宣称非 macOS 7.44 / macOS 7.19，按位协商；`kernel_abi()` 是内核 INIT 提供的版本，不等于库宣称版本或支持全 ABI。[build][f-build] · [后端][f-mnt-internal] · [pure Rust][f-pure] [mount/helper][f-pure-sys] · [libfuse2][f-lib2] · [libfuse3][f-lib3] · [通道][f-channel] · [ABI][f-wire-abi] [INIT][f-init]
- **通知。** `Session` / `BackgroundSession` 的 `notifier()` 返回可 clone 的 `Notifier`。7 个方法均返 `io::Result<()>`：`poll(PollHandle)` 唤醒轮询；`inval_entry(parent, name)` 失效目录项；`expire_entry(parent, name)` 标记下次重验证、保留子挂载（需内核广告 `FUSE_HAS_EXPIRE_ONLY`）；`inc_epoch()` 懒失效整连接的 dentry/readdir 缓存（实际 ABI ≥7.44）；`inval_inode(ino, offset: i64, len: i64)` 失效 inode 属性/数据范围；`store(ino, offset: u64, data)` 更新页缓存；`delete(parent, child, name)` 失效缓存并通知 inotify，非后端删除动作。部分操作经 `send_inval` 忽略 ENOENT；无公开 retrieve/resend。`PollHandle(pub u64)`；`PollNotifier` 由 `poll` 回调获得，公开 `handle`、`notify(self)`，有手写 `Debug`，不可自行构造。[通知][f-notify] · [协议码][f-notify-codes]

### 3.4 显式回复与实验异步

以下具名 Reply 均无公开字段或构造器；每种均有 `error(self, Errno)`。提交最终回复消费实例，目录填充、直通准备操作除外。[发送/Drop 约束][f-reply-raw]

| 类型 | 其余公开方法 | 载荷与区分 |
| --- | --- | --- |
| `ReplyEmpty` / `ReplyData` | `ok` / `data` | 空成功/借用字节切片。[源码][f-r-simple] |
| `ReplyEntry` | `entry`、`entry_with_ttls` | `FileAttr`、`Generation`；共享 TTL 或分开 attr_ttl / entry_ttl。[源码][f-r-entry] |
| `ReplyAttr` / `ReplyStatx` | `attr` / `statx` | TTL + `FileAttr` / `StatxAttr`。[源码][f-r-stat] |
| `ReplyXTimes` | `xtimes` | macOS；bkuptime + crtime。[源码][f-r-times] |
| `ReplyOpen` | `opened`、`open_backing`、`unsafe wrap_backing`、`opened_passthrough` | fh + `FopenFlags`；直通还要 `BackingId`。[源码][f-r-open] |
| `ReplyCreate` | `created`、`open_backing`、`unsafe wrap_backing`、`created_passthrough` | TTL、attr、generation、fh、`FopenFlags`；直通同上。[源码][f-r-create] |
| `ReplyWrite` / `ReplyStatfs` | `written` / `statfs` | u32 实写量，或 blocks/bfree/bavail/files/ffree/bsize/namelen/frsize。[源码][f-r-write] |
| `ReplyLock` / `ReplyBmap` | `locked` / `bmap` | POSIX start/end/typ/pid；块号。[源码][f-r-lock] |
| `ReplyIoctl` / `ReplyPoll` | `ioctl` / `poll` | i32 result + 字节 slice；`PollEvents`。[源码][f-r-poll] |
| `ReplyDirectory` | `remaining_capacity`、`add`、`ok` | 字节预算、填充 `(ino, offset, kind, name)`，add 返回 true 表示放不下；游标由实现提供。[源码][f-r-dir] |
| `ReplyDirectoryPlus` | `remaining_capacity`、`add`、`ok` | 填充 `(ino, offset, name, ttl, attr, generation)`，同样预算与返回语义。[源码][f-r-dir] |
| `ReplyXattr` / `ReplyLseek` | `size`、`data` / `offset` | 长度探测或字节；i64 位置。[源码][f-r-xattr] |

**实验 `experimental::AsyncFilesystem`（`experimental`）** 是独立的 `Send + Sync + 'static` trait，经 `async_trait`，无关联类型，**4 个方法均必写**（下列均带 `&self` 及 `&RequestContext`）：

| 必写方法 | 区分参数 → `experimental::Result<T>` |
| --- | --- |
| `lookup` | parent + name → `LookupResponse`。 |
| `getattr` | ino + `Option<FileHandle>` → `GetAttrResponse`。 |
| `read` | ino、fh、offset、size、`OpenFlags`、可选 `LockOwner`，填 `&mut Vec<u8>` → `()`。 |
| `readdir` | ino、fh、offset、`DirEntListBuilder`，填目录项 → `()`。 |

`experimental::Result<T> = std::result::Result<T, Errno>`。`RequestContext` 提供 `user_id`、`group_id`（`Option<u32>`）、`process_id`、`request_id` 和 `From<&Request>`；`DirEntListBuilder::{add,remaining_capacity}`；`LookupResponse::new(ttl,attr,generation)`、`GetAttrResponse::new(ttl,attr)`；`TokioAdapter::new(inner)`。这些类型无公开字段；adapter 实现 `Filesystem`，将这四项投递给自建多线程 Tokio runtime，其他回调走同步默认。 [门控][f-experiment-export] · [trait][f-experiment-trait] · [类型][f-experiment-types] · [adapter][f-experiment-adapter]

### 3.5 请求、基本类型、错误与协商旗标

- **`Request` / `Owner`。** `Request::{unique,uid,gid,pid}` 分别返回 `RequestId`、`Option<u32>`、`Option<u32>`、`u32`；是请求头视图，无公开构造、opcode 或 `nodeid()`（inode 由 trait 参数传入）。idmapped mount 下请求头 UID/GID 可屏蔽；创建用独立 `Owner { uid: u32, gid: u32 }`。[Request][f-req] · [Owner][f-owner] · [分发][f-mask]
- **标识。** `RequestId`、`INodeNo`、`FileHandle`、`LockOwner`、`Generation` 的 `.0: u64` 公开，分别标识请求、inode、打开句柄、锁所有者及 inode 世代（如 NFS）。`INodeNo::ROOT = INodeNo(1)`。除 `LockOwner` 外均显式提供 `From<…> for u64`；`INodeNo`、`FileHandle`、`LockOwner` 有 `Display`。`Version` 的 `.0` / `.1` 为 `u32` 大/小版本，有 `Display`。[ID 类型][f-ids] · [Generation][f-gen] · [Version][f-ver]
- **属性。** `FileType` 的 `NamedPipe`、`CharDevice`、`BlockDevice`、`Directory`、`RegularFile`、`Symlink`、`Socket`，及 `from_std(std::fs::FileType) -> Option<Self>`。`FileAttr` 字段 `ino`、`size`、`blocks`、`atime`、`mtime`、`ctime`、`crtime`、`kind`、`perm`、`nlink`、`uid`、`gid`、`rdev`、`blksize`、`flags`；`TryFrom<&std::fs::Metadata, Error=io::Error>` 读真实 inode、仅设备取 rdev，不能表示时 `InvalidData`。Rust 字段不门控，普通 `fuse_attr` 的 `crtime` / `flags` 在 macOS wire 才发。`StatxAttr { attr: FileAttr, btime: Option<SystemTime>, attributes: StatxAttributes, attributes_mask: StatxAttributes }`；直接 `From<FileAttr>` 时无 btime、两组位为空；编码 `BASIC_STATS`，有 birth time 才加 `BTIME`。`TimeOrNow` 两变体 `SpecificTime(SystemTime)`、`Now`。 [文件属性定义][f-attrs] · [协议编码][f-statx-wire] · [时间参数][f-time-or-now]
- **`Errno`。** 私有表示的正值 newtype，`from_i32`（非正退 EIO）、`code() -> i32`；自有 `From<io::Error>`、`From<io::ErrorKind>`、`From<Errno> for i32`。Linux 有 `ENODATA`，其他平台 `ENOATTR`，`NO_XATTR` 分别映射；`EFTYPE` 在 FreeBSD/macOS。其余 85 个具名常量：[固定源码与转换][f-errno]。
  - `EPERM`、`ENOENT`、`ESRCH`、`EINTR`、`EIO`、`ENXIO`、`E2BIG`、`ENOEXEC`、`EBADF`、`ECHILD`、`EAGAIN`、`ENOMEM`、`EACCES`、`EFAULT`、`ENOTBLK`、`EBUSY`、`EEXIST`、`EXDEV`、`ENODEV`、`ENOTDIR`、`EISDIR`、`EINVAL`、`ENFILE`、`EMFILE`、`ENOTTY`、`ETXTBSY`、`EFBIG`、`ENOSPC`、`ESPIPE`、`EROFS`、`EMLINK`、`EPIPE`、`EDOM`、`ERANGE`、`EDEADLK`、`ENAMETOOLONG`、`ENOLCK`、`ENOSYS`、`ENOTEMPTY`、`ELOOP`、`EWOULDBLOCK`、`ENOMSG`、`EIDRM`、`EREMOTE`、`ENOLINK`、`EPROTO`、`EMULTIHOP`、`EBADMSG`、`EOVERFLOW`、`EILSEQ`、`EUSERS`、`ENOTSOCK`、`EDESTADDRREQ`、`EMSGSIZE`、`EPROTOTYPE`、`ENOPROTOOPT`、`EPROTONOSUPPORT`、`ESOCKTNOSUPPORT`、`EOPNOTSUPP`、`EPFNOSUPPORT`、`EAFNOSUPPORT`、`EADDRINUSE`、`EADDRNOTAVAIL`、`ENETDOWN`、`ENETUNREACH`、`ENETRESET`、`ECONNABORTED`、`ECONNRESET`、`ENOBUFS`、`EISCONN`、`ENOTCONN`、`ESHUTDOWN`、`ETOOMANYREFS`、`ETIMEDOUT`、`ECONNREFUSED`、`EHOSTDOWN`、`EHOSTUNREACH`、`EALREADY`、`EINPROGRESS`、`ESTALE`、`EDQUOT`、`ECANCELED`、`EOWNERDEAD`、`ENOTRECOVERABLE`、`ENOTSUP`。
- **`KernelConfig`。** 在 `init` 中调整，字段不公开。`capabilities` 报内核广告位（隐藏 `FUSE_INIT_EXT`），`kernel_abi` 给版本；`add_capabilities` 批量添加，不满足时返回被拒绝的位，不部分提交。六个 setter 中，`set_max_stack_depth` 默认 0、上限 2（passthrough ≥1）；`set_time_granularity` 默认 1ns、接受 1ns–1s 的 10 次幂；`set_max_write` 4 KiB–16 MiB（默认 16 MiB）；`set_max_readahead` 1 到内核上限（默认上限）；`set_max_background` 非零、默认 16；`set_congestion_threshold` 非零、默认后台上限的 3/4（实际送内核前裁切）。这些数值 setter 成功返回旧值，非法给建议值。[配置方法][f-kcfg] · [线协议出参][f-init-wire]
- **INIT 协商策略。** 非 macOS 默认请求 `FUSE_ASYNC_READ`、`FUSE_BIG_WRITES`；macOS 默认 `FUSE_ASYNC_READ`、`FUSE_CASE_INSENSITIVE`、`FUSE_VOL_RENAME`、`FUSE_XTIMES`、`FUSE_RENAME_SWAP`、`FUSE_RENAME_EXCL`（仍与广告能力取交集）。若内核广告 `FUSE_MAX_PAGES` 才请求；`FUSE_ALLOW_IDMAP` 额外要求 `SessionACL::All` 和内核权限检查（`DefaultPermissions` 或请求 `FUSE_POSIX_ACL`）。目前拒绝 `FUSE_SECURITY_CTX`、`FUSE_CREATE_SUPP_GROUP`、`FUSE_HAS_INODE_DAX`、`FUSE_OVER_IO_URING`、`FUSE_HAS_RESEND`、`FUSE_REQUEST_TIMEOUT`；非 macOS 也拒绝 `FUSE_SUBMOUNTS` / `FUSE_MAP_ALIGNMENT`。`FUSE_INIT_EXT` 是 Linux wire 扩展标记，由发送端另处理。[默认与拒绝集][f-init-supported] · [配置校验][f-kcfg] · [INIT][f-init]

| 根路径 bitflags | 位型和语义 | 全部具名位 |
| --- | --- | --- |
| [`AccessFlags`][f-access-flags] | i32；`F_OK=0` 表示存在性检查 | `F_OK`、`R_OK`、`W_OK`、`X_OK` |
| [`BsdFileFlags`][f-bsd-flags] | u32；8 个具名位仅 macOS | `UF_NODUMP`、`UF_IMMUTABLE`、`UF_APPEND`、`UF_OPAQUE`、`UF_HIDDEN`、`SF_ARCHIVED`、`SF_IMMUTABLE`、`SF_APPEND` |
| [`RenameFlags`][f-rename-flags] | u32；前三 Linux，后两 macOS | `RENAME_NOREPLACE`、`RENAME_EXCHANGE`、`RENAME_WHITEOUT`、`RENAME_SWAP`、`RENAME_EXCL` |
| [`PollEvents`][f-poll-events] | u32；请求和返回的 poll 事件 | `POLLIN`、`POLLPRI`、`POLLOUT`、`POLLERR`、`POLLHUP`、`POLLNVAL`、`POLLRDNORM`、`POLLRDBAND`、`POLLWRNORM`、`POLLWRBAND` |
| [`FopenFlags`][f-fopen-flags] | u32；打开回复，后两仅 macOS | `FOPEN_DIRECT_IO`、`FOPEN_KEEP_CACHE`、`FOPEN_NONSEEKABLE`、`FOPEN_CACHE_DIR`、`FOPEN_STREAM`、`FOPEN_NOFLUSH`、`FOPEN_PARALLEL_DIRECT_WRITES`、`FOPEN_PASSTHROUGH`、`FOPEN_PURGE_ATTR`、`FOPEN_PURGE_UBC` |
| [`WriteFlags`][f-write-flags] | u32；FUSE 写请求 | `FUSE_WRITE_CACHE`、`FUSE_WRITE_LOCKOWNER`、`FUSE_WRITE_KILL_SUIDGID` |
| [`IoctlFlags`][f-ioctl-flags] | u32；FUSE ioctl 请求 | `FUSE_IOCTL_COMPAT`、`FUSE_IOCTL_UNRESTRICTED`、`FUSE_IOCTL_RETRY`、`FUSE_IOCTL_32BIT`、`FUSE_IOCTL_DIR`、`FUSE_IOCTL_COMPAT_X32` |
| [`PollFlags`][f-poll-flags] | u32；调度唤醒 | `FUSE_POLL_SCHEDULE_NOTIFY` |
| [`CopyFileRangeFlags`][f-copy-flags] | u64 | 无 |
| [`StatxMask`][f-statx-mask] | u32；STATX 请求掩码，`BASIC_STATS` 是组合 | `TYPE`、`MODE`、`NLINK`、`UID`、`GID`、`ATIME`、`MTIME`、`CTIME`、`INO`、`SIZE`、`BLOCKS`、`BASIC_STATS`、`BTIME` |
| [`StatxAttributes`][f-statx-flags] | u64；扩展属性位 | `COMPRESSED`、`IMMUTABLE`、`APPEND`、`NODUMP`、`ENCRYPTED`、`AUTOMOUNT`、`MOUNT_ROOT`、`VERITY`、`DAX` |

- **`OpenFlags`** 有公开 `.0: i32`，不是 bitflags 包装，不复制 libc 的全部 `O_*`；`acc_mode` 提取模式，未知组合退 `O_RDONLY`；`OpenAccMode::{O_RDONLY, O_WRONLY, O_RDWR}`。`OpenFlags` 实现 `LowerHex` / `UpperHex`。[定义][f-open-flags]
- **[`InitFlags: u64`][f-init-flags]**：43 个通用（按 Linux 命名）的位、7 个 macOS 专用别名（别名数值与位 25–31 重叠，含义随平台不同）：
  - 通用：`FUSE_ASYNC_READ`、`FUSE_POSIX_LOCKS`、`FUSE_FILE_OPS`、`FUSE_ATOMIC_O_TRUNC`、`FUSE_EXPORT_SUPPORT`、`FUSE_BIG_WRITES`、`FUSE_DONT_MASK`、`FUSE_SPLICE_WRITE`、`FUSE_SPLICE_MOVE`、`FUSE_SPLICE_READ`、`FUSE_FLOCK_LOCKS`、`FUSE_HAS_IOCTL_DIR`、`FUSE_AUTO_INVAL_DATA`、`FUSE_DO_READDIRPLUS`、`FUSE_READDIRPLUS_AUTO`、`FUSE_ASYNC_DIO`、`FUSE_WRITEBACK_CACHE`、`FUSE_NO_OPEN_SUPPORT`、`FUSE_PARALLEL_DIROPS`、`FUSE_HANDLE_KILLPRIV`、`FUSE_POSIX_ACL`、`FUSE_ABORT_ERROR`、`FUSE_MAX_PAGES`、`FUSE_CACHE_SYMLINKS`、`FUSE_NO_OPENDIR_SUPPORT`、`FUSE_EXPLICIT_INVAL_DATA`、`FUSE_MAP_ALIGNMENT`、`FUSE_SUBMOUNTS`、`FUSE_HANDLE_KILLPRIV_V2`、`FUSE_SETXATTR_EXT`、`FUSE_INIT_EXT`、`FUSE_INIT_RESERVED`、`FUSE_SECURITY_CTX`、`FUSE_HAS_INODE_DAX`、`FUSE_CREATE_SUPP_GROUP`、`FUSE_HAS_EXPIRE_ONLY`、`FUSE_DIRECT_IO_ALLOW_MMAP`、`FUSE_PASSTHROUGH`、`FUSE_NO_EXPORT_SUPPORT`、`FUSE_HAS_RESEND`、`FUSE_ALLOW_IDMAP`、`FUSE_OVER_IO_URING`、`FUSE_REQUEST_TIMEOUT`。
  - macOS 别名：`FUSE_RENAME_SWAP`、`FUSE_RENAME_EXCL`、`FUSE_ALLOCATE`、`FUSE_EXCHANGE_DATA`、`FUSE_CASE_INSENSITIVE`、`FUSE_VOL_RENAME`、`FUSE_XTIMES`。
- **bitflags 公共方法**（含 `InitFlags`，不含 `OpenFlags`）：`empty`、`all`、`bits`、`from_bits`、`from_bits_truncate`、`from_bits_retain`、`from_name`、`is_empty`、`is_all`、`intersects`、`contains`、`insert`、`remove`、`toggle`、`set`、`intersection`、`union`、`difference`、`symmetric_difference`、`complement`、`iter`、`iter_names`，及具体位运算、迭代/收集实现；`AccessFlags`、`RenameFlags`、`PollEvents`、`IoctlFlags`、`PollFlags` 另实现 `Display`。`InitFlags::pair` 是 crate 私有。依赖 `bitflags::Flags` 的 trait 默认成员不递归展开；Dokan `MountFlags` 同理。[宏用法][f-init-flags] · [发布版同类展开示例，仅核对宏共有方法][f-flags-docs]
- **`serializable`** 给 `FileType`、`FileAttr`、`RequestId`、`INodeNo`、`FileHandle`、`LockOwner`、`Version` 增加 serde 派生，不含 `Owner` / `StatxAttr` / `Generation`。[属性 cfg][f-attrs] · [标识 cfg][f-ids] [Version][f-ver]

### 3.6 低层/协议边界

本仓库无单独公开 sys crate；除了上文 `Session::from_fd` / `AsFd`，`BackingId::create_raw(fuse_dev: impl AsFd, fd: impl AsFd) -> io::Result<u32>`、`into_raw() -> u32` 是低层公开入口。一般通过 `ReplyOpen` / `ReplyCreate` 的 `open_backing` / `unsafe wrap_backing`；Linux 内核 passthrough 还需协商 `FUSE_PASSTHROUGH` 与 `max_stack_depth ≥ 1`。同 inode 重用 backing ID，至少留到 release；`wrap_backing` 接管仍打开且来自同一会话的 ID，连接活着时 Drop 会关闭，`into_raw` 移交关闭责任。`opened` / `created` 不能自行加 `FOPEN_PASSTHROUGH`（断言）；`*_passthrough` 方法补旗标。[设备][f-device] · [BackingId][f-backing] · [直通回复][f-r-open] [create][f-r-create]

`fuser::consts` 只公开 `FUSE_LK_FLOCK`、`FUSE_IOCTL_MAX_IOV`、`FUSE_MIN_READ_BUFFER`；协议类型、ioctl 宏生成函数、`DevFuse`、`Channel` / `ChannelSender`、`Mount`、`ll::AnyRequest` / `Operation`、`Reply` / `ReplyRaw` / `ReplySender` 没有公开路径。若要查**内部**完整 ABI 结构、字段、常量和对 libfuse 的 FFI，直接看固定源码：[wire struct 与常量][f-wire-full]、[ioctl 边界][f-device-ioctl]、[解析器][f-parser]、[libfuse2][f-lib2] / [libfuse3][f-lib3]；不要据此认定这些名字是 Rust API。[根导出][f-export]

## 4. 跨库速查

这里按**需求**对照，不按名字判定等价；“无”仅指上文固定版本的高层 Rust surface，并不否定 OS、原生 FFI 或其他版本有能力。操作表的依据为 [WinFsp trait/接线][w-sync] [Host ABI 表][w-interface]、[Dokan trait/接线][d-handler] [注册表][d-register]、[fuser trait/分发][f-trait] [分发器][f-dispatch]；运行时见表中链接。

### 4.1 操作

| 需求 | WinFsp | Dokan | fuser |
| --- | --- | --- | --- |
| 路径查找/属性 | `open`（路径接入）、`get_security_by_name`、`get_file_info`；`get_dir_info_by_name` 是可选目录按名项 | `create_file`（含打开）、`get_file_information`；无专门 lookup | `lookup`（父 inode/名 → entry）、`getattr`、`statx`；`forget` / `batch_forget` 对 lookup 引用另计 |
| 打开、新建、覆盖 | `open`、`create`、`overwrite` | `create_file` 的 disposition/options 合并 | `open`、`create`、`mknod`、`mkdir`、`tmpfile`；截断另见属性/握手 |
| 读、写 | `read` / `write`，可在异步 Host 启用替代方法；追加/约束 I/O 显式位 | `read_file` / `write_file`，`OperationInfo` 含 EOF、paging、nocache 等 | `read` / `write`，fh/offset/flags/lock owner，显式回复 |
| 写回/同步 | `flush`，可传空 ctx 表示卷 | `flush_file_buffers` | `fsync`、`fsyncdir`、受连接类型限制的 `syncfs`；`flush` 不是 fsync |
| close 与资源释放 | `cleanup` 保留 ctx，`close` 消费 ctx | `cleanup` 之后可能仍有映射 I/O，`close_file` 后 drop ctx；偶有对象复用 | `flush` 随描述符 close、可多次；`release` / `releasedir` 最后引用，`forget` 又是 inode 引用 |
| 文件/目录删除 | `set_delete` 设置/取消意图，`cleanup` 按删除标志执行 | `delete_file` / `delete_directory` 检查或撤回，`cleanup` 根据 `delete_pending` 实际删除 | `unlink` / `rmdir` 处理命名空间请求；有打开引用时资源回收不是删除目录项本身 |
| 重命名与链接 | `rename`（replace bool）；重解析点系列；无独立硬/软链接回调 | `move_file`（replace bool）；无独立硬/软链接回调 | `rename`（flags）、`link`、`symlink`、`readlink`；macOS 另有 `exchange` |
| 目录流/枚举 | `read_directory`（marker、可选 pattern），另有 `get_dir_info_by_name` | `find_files_with_pattern` / `find_files`（fill closure），无独立目录流打开/关闭回调 | `opendir` / `releasedir`、`readdir` / `readdirplus`（offset 与目录缓冲） |
| 属性、时间、大小 | `set_basic_info`、`set_file_size`；Write/Flush 等也可回填 `FileInfo` | `set_file_attributes`、`set_file_time`、`set_end_of_file`、`set_allocation_size` | `setattr` 复合字段，`fallocate` 分配/打洞，macOS `getxtimes` |
| 卷与容量 | `get_volume_info`、`set_volume_label` | `get_disk_free_space`、`get_volume_information`；无设卷标回调 | `statfs`；macOS `setvolname` |
| 安全与权限 | `get_security_by_name`、`get_security`、`set_security`（Windows descriptor） | `create_file` 安全上下文、`get_file_security`、`set_file_security`、请求 token | `access`、inode mode/UID/GID、`SessionACL` / `DefaultPermissions`，以及 xattr；不提供 Windows descriptor |
| 扩展属性与流 | `get_extended_attributes` / `set_extended_attributes`、Create/Overwrite EA 缓冲；`get_stream_info` | 无 EA 读写回调；`find_streams`（ALT_STREAM）与 `notify_xattr_update` 是不同入口 | `getxattr` / `setxattr` / `listxattr` / `removexattr`；无 NTFS 命名流回调 |
| 锁 | 无公开锁回调 | `lock_file` / `unlock_file`（FILELOCK_USER_MODE） | `getlk` / `setlk`（含等待语义和 LockOwner） |
| 控制/特殊 I/O | `control`（设备控制码与字节缓冲）；无 poll/lseek/range-copy 直通回调 | 无相应专门回调 | `ioctl`、`poll`、`bmap`、`lseek`、`copy_file_range`；回复可关联 Linux backing fd |
| 请求循环生命周期 | `dispatcher_stopped`；另有服务 start/stop/control | `mounted` / `unmounted` | `init`（握手与配置）/ `destroy` |

### 4.2 挂载、配置、通知和错误

| 需求 | WinFsp | Dokan | fuser |
| --- | --- | --- | --- |
| 建立挂载/退出 | `winfsp_init` → `FileSystemHost::new*` → `mount` / `start*`；`stop`、`unmount`，可交服务 builder 管理。[初始化][w-init] [Host][w-host-lifecycle] | `init` → `FileSystemMounter::new` / `mount` → `FileSystem`；`unmount`，Drop 等关闭再释放，最后 `shutdown`。可 `list_mount_points`。[mounter][d-mounter] [挂载列表][d-mount-list] | `mount`（阻塞）、`spawn_mount`（背景）、`Session::new/from_fd`；显式 `unmount` 或背景 `umount_and_join`，也可只 `join`。[入口][f-mount] [Session][f-session] [背景][f-bg] |
| 挂载目标与配置 | `MountPoint`、`VolumeParams`、`FileSystemParams`、`DebugMode`（卷能力/缓存/并发策略独立）。[挂载目标][w-host-mount] [配置][w-host-guard] [卷][w-volume-params] | 盘符/NTFS 目录；`MountOptions`、13 个 `MountFlags`（UNC/网络、权限、线程、超时、几何等）。[选项][d-options] [flags][d-flags] | Unix 路径；`Config`、`MountOption`、`SessionACL`（线程/克隆 fd/权限），INIT 另有 `KernelConfig` / `InitFlags`。[选项][f-opts] [配置][f-kcfg] |
| 回复/错误与异步 | 借用输出缓冲 + `winfsp::Result` / `FspError`；异步 trait 仅替代三项 I/O，`spawn_task` 才调度。[异步][w-async] [错误][w-error] | 借用缓冲/填充闭包 + `OperationResult<T>`（NTSTATUS），mount 独立错误枚举；`FileSystemHandler` 无异步 trait。[handler][d-handler] [错误][d-mount-error] | `Reply*` 按值回一次、可延后发送，`Errno`；常规回调仍是同步 `fn`，只有 `experimental::AsyncFilesystem` 四项是实验 async 接口。[回复][f-reply-raw] [实验][f-experiment-trait] |
| 主动变化通知 | timer Host 的 `should_notify / notify`，在 Begin/End 内发 `NotifyInfo(filter, action, name)`。[上下文][w-notify-trait] [定时器][w-notify-timer] | 五个 `notify_*`，已挂载实例句柄 + 含挂载点的路径；是变化通知，不是操作命令。[Rust 通知][d-notify] [原生参数][d-native-notify] | `Notifier` 是针对 inode/entry/page-cache/poll 的内核消息；`delete` 另发 inotify。`inc_epoch` 等须运行期能力。[通知][f-notify] |
| 系统连接/构建边界 | `winfsp_link_delayload` + `winfsp-sys` （运行时/系统 WinFsp DLL、驱动）。[helper][w-build] [sys build][w-sys-build] | `dokan-sys` 按环境找 import lib 或构建 Dokany DLL；不安装驱动。[sys build][d-build] | pure Rust 或 libfuse2/3 路径完成挂载；FUSE 协议和 Rust 分派不交给 libfuse。[构建][f-build] [后端][f-mnt-internal] [请求][f-dispatch] |

## 5. 复核与边界

- 通过官方默认分支元数据锁定三份 SHA，核对 Cargo manifest、crate root/re-export、私有模块与 cfg、各操作 trait 以及对应接线；版本号不能替代源码 revision，发布对照采用官方归档 VCS 元数据和同版 rustdoc/构建记录。计数可从 [WinFsp 同步][w-sync] / [异步][w-async] / [通知][w-notify-trait]、[Dokan][d-handler]、[fuser][f-trait] / [实验][f-experiment-trait] 的直接声明复核。
- 不覆盖第三方依赖的递归 API、样例/测试实现和 CLI、原生库未包装的全部 ABI、每种组合生成的符号/布局或实际内核/驱动行为。原始绑定和 wire 全索引见第 1.6、2.5、3.6 节。这里是静态盘点，未编译或运行挂载。



[f-req]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/request_param.rs#L7-L54
[f-ids]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/request.rs#L42-L161
[f-ver]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/request.rs#L182-L196
[f-gen]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/mod.rs#L278-L291
[f-owner]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L183-L196
[f-attrs]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L198-L384
[f-statx-wire]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/reply.rs#L357-L426
[f-time-or-now]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/mod.rs#L29-L37
[f-errno]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/mod.rs#L39-L276
[f-init-supported]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L109-L181
[f-kcfg]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L386-L623
[f-init-wire]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/request.rs#L1023-L1105
[f-open-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/open_flags.rs#L6-L49
[f-init-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/init_flags.rs#L4-L162
[f-access-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/access_flags.rs#L9-L18
[f-bsd-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/bsd_file_flags.rs#L6-L31
[f-rename-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/rename_flags.rs#L8-L24
[f-poll-events]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/poll_events.rs#L11-L32
[f-fopen-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/fopen_flags.rs#L8-L31
[f-write-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/write_flags.rs#L6-L13
[f-ioctl-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/ioctl_flags.rs#L7-L20
[f-poll-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/poll_flags.rs#L9-L12
[f-copy-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/copy_file_range_flags.rs#L3-L7
[f-statx-mask]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/statx_flags.rs#L10-L37
[f-statx-flags]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/flags/statx_flags.rs#L50-L69
[f-flags-docs]: https://docs.rs/fuser/0.18.0/fuser/struct.InitFlags.html#implementations
[f-destroy-wire]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L569-L604

[f-commit]: https://github.com/cberner/fuser/commit/c0420fc49d3f1ce09603beb127f392eb2726c2a1
[f-release]: https://github.com/cberner/fuser/commit/9c957f74efe715112049298cdf1d601781829c8d
[f-compare]: https://github.com/cberner/fuser/compare/9c957f74efe715112049298cdf1d601781829c8d...c0420fc49d3f1ce09603beb127f392eb2726c2a1
[f-archive]: https://static.crates.io/crates/fuser/fuser-0.18.0.crate
[f-vcs]: https://docs.rs/crate/fuser/0.18.0/source/.cargo_vcs_info.json
[f-release-docs]: https://docs.rs/fuser/0.18.0/fuser/trait.Filesystem.html
[f-manifest]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/Cargo.toml#L4-L68
[f-trait]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L626-L1394
[f-forget]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/forget_one.rs
[f-cb-node]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L632-L847
[f-cb-io]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L849-L1075
[f-cb-meta]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L1077-L1211
[f-cb-extra]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L1213-L1394
[f-opcode]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/fuse_abi.rs#L120-L205
[f-parser]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/request.rs#L1763-L2037
[f-dispatch]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/request.rs#L84-L632
[f-life]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L322-L468
[f-owner-dispatch]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/request.rs#L634-L678
[f-mask]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/request.rs#L34-L76
[f-reply-raw]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L104-L161
[f-mount]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L1396-L1426
[f-session]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L129-L262
[f-workers]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L264-L361
[f-unmount]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L519-L555
[f-bg]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L610-L721
[f-acl]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L62-L85
[f-acl-dispatch]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/request.rs#L96-L127
[f-opts]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/mount_options.rs#L7-L196
[f-build]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/build.rs#L1-L62
[f-mnt-internal]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/mod.rs#L131-L177
[f-pure]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/fuse_pure.rs#L104-L172
[f-pure-sys]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/fuse_pure.rs#L336-L487
[f-lib2]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/fuse2.rs#L19-L68
[f-lib3]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/mnt/fuse3.rs#L28-L107
[f-channel]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/channel.rs#L11-L106
[f-wire-abi]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/fuse_abi.rs#L35-L49
[f-wire-full]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/fuse_abi.rs
[f-init]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L418-L513
[f-export]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L25-L107
[f-device]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/dev_fuse.rs#L8-L36
[f-device-ioctl]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/ioctl.rs#L1-L33
[f-backing]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/passthrough.rs#L13-L101
[f-notify]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/notify.rs#L18-L229
[f-notify-codes]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/ll/fuse_abi.rs#L183-L205
[f-r-simple]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L163-L217
[f-r-entry]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L220-L278
[f-r-stat]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L280-L336
[f-r-times]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L338-L369
[f-r-open]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L371-L441
[f-r-create]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L512-L603
[f-r-write]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L443-L510
[f-r-lock]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L605-L663
[f-r-poll]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L665-L720
[f-r-dir]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L722-L847
[f-r-xattr]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/reply.rs#L849-L910
[f-experiment-export]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/lib.rs#L87-L94
[f-experiment-types]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/experimental.rs#L23-L135
[f-experiment-adapter]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/experimental.rs#L137-L229
[f-experiment-trait]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/experimental.rs#L231-L271

[w-constants]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/constants.rs#L4-L112
[w-error]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/error.rs#L13-L140
[w-init]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/init.rs#L11-L117
[w-build]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/build.rs#L20-L56
[w-high-all]: https://docs.rs/winfsp/0.13.2+winfsp-2.1/winfsp/all.html
[w-workspace]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/Cargo.toml#L1-L10
[w-raw-lib]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/src/lib.rs#L9-L20
[w-raw-bindings]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/src/bindings.rs#L1-L7475
[w-raw-all]: https://docs.rs/winfsp-sys/0.12.1+winfsp-2.1/winfsp_sys/all.html
[w-raw-vtable]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/src/bindings.rs#L5950-L6276
[w-raw-volume]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/src/bindings.rs#L5780-L5896
[w-raw-fs]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/src/bindings.rs#L6580-L7000
[w-raw-sec]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/src/bindings.rs#L7001-L7126
[w-raw-services]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/src/bindings.rs#L7127-L7475
[w-raw-vendor]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/winfsp/.gitrev#L1
[w-sys-old-build]: https://github.com/SnowflakePowered/winfsp-rs/blob/5ae65f6ae65837bf368887672c5baca7542c3cc7/winfsp-sys/build.rs#L8-L157
[w-sys-input]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/build.rs#L8-L88
[w-sys-build]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/build.rs#L91-L228

[w-commit]: https://github.com/SnowflakePowered/winfsp-rs/commit/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f
[w-manifest]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/Cargo.toml#L1-L46
[w-sys-manifest]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp-sys/Cargo.toml#L1-L23
[w-exports]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/lib.rs#L31-L69
[w-hi-vcs]: https://docs.rs/crate/winfsp/0.13.2+winfsp-2.1/source/.cargo_vcs_info.json
[w-raw-vcs]: https://docs.rs/crate/winfsp-sys/0.12.1+winfsp-2.1/source/.cargo_vcs_info.json
[w-hi-docs]: https://docs.rs/winfsp/0.13.2+winfsp-2.1/winfsp/
[w-raw-diff]: https://github.com/SnowflakePowered/winfsp-rs/compare/5ae65f6ae65837bf368887672c5baca7542c3cc7...0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f
[w-sync]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/context.rs#L52-L424
[w-async]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/context.rs#L426-L586
[w-interface]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/interface.rs#L1184-L1365
[w-host-wiring]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L116-L349
[w-async-bridge]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/interface_async.rs#L408-L692
[w-notify-trait]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/notify/context.rs#L4-L13
[w-sync-request]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/context.rs#L357-L424
[w-async-request]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/context.rs#L510-L586
[w-host-mod]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/mod.rs#L3-L12
[w-host-mount]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L28-L55
[w-host-guard]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L57-L156
[w-host-debug]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/debug.rs#L3-L39
[w-host-native]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L238-L284
[w-host-lifecycle]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L350-L451
[w-volume-params]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/volumeparams.rs#L9-L186
[w-service]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/service.rs#L58-L242
[w-service-cb]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/service.rs#L244-L312
[w-fs-mod]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/mod.rs#L1-L21
[w-file-meta]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/internals/fileinfo.rs#L5-L108
[w-volume-info]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/internals/volumeinfo.rs#L6-L33
[w-security]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/context.rs#L12-L36
[w-dir-buf]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/directory.rs#L14-L170
[w-dir-info]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/directory.rs#L178-L258
[w-stream]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/stream.rs#L5-L81
[w-wide-info]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/filesystem/internals/widenameinfo.rs#L6-L77
[w-notify-mod]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/notify/mod.rs#L1-L10
[w-notifier]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/notify/notifier.rs#L4-L18
[w-notify-info]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/notify/notifyinfo.rs#L6-L81
[w-notify-timer]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/notify/timer.rs#L14-L88
[w-util-mod]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/util/mod.rs#L1-L11
[w-vsb]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/vsb.rs#L12-L76
[w-handles]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/util/handle.rs#L10-L201

[d-commit]: https://github.com/dokan-dev/dokan-rust/commit/ce2ec8565591d21ed5b58f8233e9d81a730823ad
[d-manifest]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/Cargo.toml#L1-L32
[d-sys-manifest]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/Cargo.toml#L1-L28
[d-root]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/lib.rs#L1-L53
[d-data]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data.rs#L1-L19
[d-build]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/build.rs#L26-L151
[d-native-tree]: https://github.com/dokan-dev/dokan-rust/tree/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/src
[d-native-version]: https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/dokan.h#L55-L67
[d-release-commit]: https://github.com/dokan-dev/dokan-rust/commit/d88cbf15d681b37b4cb5cd5e79f0f90d877219b5
[d-release]: https://static.crates.io/crates/dokan/dokan-0.3.1+dokan206.crate
[d-sys-release]: https://static.crates.io/crates/dokan-sys/dokan-sys-0.3.1+dokan206.crate
[d-docs-build]: https://docs.rs/crate/dokan/0.3.1+dokan206/builds
[d-sys-docs-build]: https://docs.rs/crate/dokan-sys/0.3.1+dokan206/builds
[d-compare]: https://github.com/dokan-dev/dokan-rust/compare/d88cbf15d681b37b4cb5cd5e79f0f90d877219b5...ce2ec8565591d21ed5b58f8233e9d81a730823ad
[d-changelog]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/CHANGELOG.md#L8-L17
[d-handler]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system_handler.rs#L13-L484
[d-register]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L232-L258
[d-ops-open]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/operations.rs#L26-L88
[d-handler-path]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system_handler.rs#L174-L388
[d-ops-vol]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/operations.rs#L359-L504
[d-native-streams]: https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/dokan.h#L762-L779
[d-life]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/lib.rs#L48-L83
[d-mounter]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L193-L310
[d-handle]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L339-L346
[d-native-mount]: https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/dokan.h#L824-L924
[d-options]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L86-L139
[d-flags]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L27-L84
[d-native-flags]: https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/dokan.h#L69-L135
[d-mount-error]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L141-L191
[d-mount-list]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/mount_point.rs#L10-L112
[d-notify]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/notify.rs#L10-L64
[d-native-notify]: https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/dokan.h#L1061-L1119
[d-op-info]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/operation_info.rs#L15-L165
[d-create-info]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/create_file_info.rs#L1-L14
[d-file-info]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/file_info.rs#L7-L53
[d-find-data]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/find_data.rs#L9-L115
[d-space-info]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/disk_space_info.rs#L1-L14
[d-vol-info]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/volume_info.rs#L3-L33
[d-file-time]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/file_time_operation.rs#L10-L42
[d-fill-data]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/data/fill_data.rs#L11-L45
[d-pattern]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/lib.rs#L93-L112
[d-create-flags]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/lib.rs#L209-L255
[d-win32-err]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/lib.rs#L155-L207
[d-debug]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/lib.rs#L294-L328
[d-native-debug]: https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/dokan/dokan.c#L39-L55
[d-raw-data]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/src/lib.rs#L37-L122
[d-raw-ops]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/src/lib.rs#L124-L296
[d-raw-codes]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/src/lib.rs#L298-L317
[d-raw-fns]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/src/lib.rs#L319-L386
[d-raw-win32]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/src/win32.rs#L1-L65
[d-version-gen]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/src/generate_version.c#L1-L20
[d-native-major]: https://github.com/dokan-dev/dokany/blob/32ae6fa98beaf41b4a8e607dc11c4024f02b0ba3/sys/public.h#L22-L29
[d-readme]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/README.md#L13-L21
[d-unmount]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/lib.rs#L286-L292
