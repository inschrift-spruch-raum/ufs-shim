# LiteBox 的南北 shim 架构

> 调研基线：Microsoft LiteBox 默认分支 `main` 的 [`c6be2d66b53ea89e12b596cff4f09a1cdd5633bd`][snapshot]。以下是同一快照的静态源码阅读，不是兼容性清单或安全审计；未构建、运行或挂载。

**结论：北向层让来宾看到它认识的 ABI；Library OS 用自己的对象实现共享语义；南向层只提供这些语义在具体执行环境里所需的能力。** Runner 在源码中把三者和来宾入口接起来。可复用的是接口分工，不是任意配对、跨版本 ABI 稳定性或统一的隔离强度。上游 README 明示 API 和接口仍会演变。[项目定位与稳定性说明][readme] · [核心 crate 文档][core]

## 1. 三层各对谁，边界在哪里

~~~text
接口视图：
来宾 Linux ELF / OP-TEE TA  ↔  north：litebox_shim_*（来宾 ABI）
                            ↔  litebox（Rust 类型化子系统）
                            ↔  south：litebox_platform_*（能力实现）↔ 宿主
控制流：
来宾退出/陷入 → 平台入口 → EnterShim(执行上下文) → 北向处理器
                 处理器可调用核心，也可直接请求平台能力；处理完再恢复或终止来宾。
~~~

| 边界 | 当前快照的契约 | 不意味着什么 |
| --- | --- | --- |
| 来宾 ↔ **north shim** | `litebox_shim_linux` 面向 Linux syscall ABI；`litebox_shim_optee` 面向 OP-TEE TA/`ldelf` ABI，另有 normal-world SMC/共享内存消息处理入口。来宾约定是适配目标。[Linux shim][linux-north] · [OP-TEE 调用分派][optee-dispatch] · [OP-TEE 消息边界][optee-message] | 不是整个 Linux kernel 或 OP-TEE OS 的完整实现。 |
| north ↔ **Library OS** | `litebox` 是 `no_std`（用 `alloc`）的 Rust crate；其对上的接口是受 `nix`/`rustix` 启发的、类型化的 POSIX-like API，如 fd、FS、网络、事件。这个“核心的北面”不是暴露给 ELF 的 syscall ABI。[核心导出][core] | 不承诺对外稳定的二进制 ABI，也不把每种 guest 的全部状态放进核心。 |
| 核心/北向 ↔ **south** | `platform::Provider` 只是 `RawMutexProvider + IPInterfaceProvider + TimeProvider + ArchSpecificProvider + RawPointerProvider` 的 Rust 聚合；`LiteBox<P>` 自身的类型约束是 `RawSyncPrimitivesProvider`，各子系统再要求自己的能力。[Provider][provider] · [实例约束][instance] | **traits 不是 shim crate。** traits 定义契约，`litebox_platform_*` 提供具体实现；`P` 是具体平台类型，`litebox_shim_*` 是 ABI 适配方。具备聚合 trait 不等于满足某个 shim 的全部约束。 |
| 执行控制面 ↔ north shim | 核心的 `shim::InitThread` / `EnterShim` 由 shim 实现、由平台调用；平台交入匹配的 `ExecutionContext`，有 `init`、`syscall`、异常、中断和可选 `reenter`，由 `Resume/Terminate` 决定续跑或结束。`ThreadProvider::spawn_thread` 反过来接收 shim 的初始化对象。[反向入口][enter-shim] · [线程能力][thread-provider] | 不是单向的“shim 调 host”；`ExecutionContext` 尚是关联类型，源码也把统一成每架构类型列为未来工作。 |

例如 Linux 的 `ShimPlatform` 要求 guest 指针、页管理与缺页、同步、随机数、stdio、IP 等能力，还绑定 `ThreadProvider<ExecutionContext = litebox_common_linux::PtRegs>` 及 Linux 信号类型；OP-TEE 的 `OpteeShimPlatform` 则需要 `DerivedKeyProvider`、`VmapManager` 等，不照搬 Linux 的线程/信号约束。**边界是明确的类型与语义边界，不是稳定发行承诺。** [Linux 约束][linux-bounds] · [OP-TEE 约束][optee-bounds] · [README][readme]

### 核心共享什么，shim 还要做什么

- **对象和 I/O 语义。** `LiteBox<P>` 持有平台引用与共享 `Descriptors<P>`；子系统以 `TypedFd<Subsystem>` 访问打开对象。`fs::resolver::Resolver` 解释路径与访问上下文、管理打开状态/位置，再交给 `Backend`；`Composer` 可按挂载点组合后端。这里的 FD 与路径不直接等价于 host fd/path。[实例与表][instance-table] · [typed fd][fd-core] · [FS 入口与上下文][resolver-context] · [写入语义][resolver-write] · [挂载分派][composer-write]
- **共享机制与平台原语分开。** 核心有 pipe、事件/等待、同步、内存与网络模块；比如 `Pipes` 使用队列与等待机制，`Network` 持有 smoltcp 接口/套接字集合，南向 `IPInterfaceProvider` 的接口却只收发 IP 包。类似地，锁的上层语义不等于宿主的 raw mutex。[核心模块][core] · [Pipes][pipes] · [Network][network] · [IP 原语][platform-ip]
- **不要把来宾状态当作共享核心。** Linux shim 的 `GlobalState` 持有 LiteBox、内存/网络/管道等实例，`Task` 保持 Linux 的 PID/TID、凭证、文件系统上下文、来宾 fd 映射、信号等；OP-TEE shim 则有 `SessionManager`、TA/PTA 与 `ldelf` 状态，另创建自己的 `LiteBox<P>`。`litebox_common_linux` / `litebox_common_optee` 提供共享 ABI 类型/常量/解码一类代码，不是另一套 runner。[Linux 状态][linux-state] · [OP-TEE builder][optee-builder] · [OP-TEE 状态][optee-state] · [Linux 解码][raw-decode] · [OP-TEE common][optee-common]

## 2. Runner 怎么选择和组装

Runner 是组装入口，不是又一个 ABI：具体 crate/目标选择平台 Rust 类型，再创建 shim builder（其中调用 `LiteBox::new(platform)`）、装载来宾及初始化上下文，最后把入口对象交回平台运行。运行参数配置程序、初始 FS 或外部资源，而不是发现任意 north/south 插件。下表是 **源码有构造/入口证据** 的配对，不是测试通过或生产支持声明。[工作区成员][workspace] · [Linux builder][linux-builder] · [OP-TEE builder][optee-builder]

| 来宾 → 执行环境 | runner / south | 实际组合及限制 |
| --- | --- | --- |
| **Linux → Linux 用户态（x86-64）** | `litebox_runner_linux_userland` / `litebox_platform_linux_userland::LinuxUserland` | `LinuxShimBuilder::new(platform)`，构建初始 FS，`build → load_program → run_thread(entrypoints, PtRegs)`；可选 ELF 重写，tar 程序路径要求已重写。可配 TUN，不是默认把宿主网络/文件系统整套透给来宾。[平台选择][linux-run-import] · [预处理与 builder][linux-run-builder] · [FS/build][linux-run-fs] · [装载/运行][linux-run-load] · [选项][linux-run-options] · [目标限制][linux-userland] |
| **Linux → Windows 用户态（x86-64）** | `litebox_runner_linux_on_windows_userland` / `litebox_platform_windows_userland::WindowsUserland` | 同一个 `LinuxShimBuilder`/FS 组合，改用 Windows 平台的 `run_thread` 和页管理实现；runner 明写要把 ELF 及依赖放进 tar、ELF 预先重写。不是任意 Linux ELF 原样直跑，也不是逐个 syscall 翻成同名 NT 调用。[目标及输入][win-run-input] · [构造][win-run-builder] · [装载/运行][win-run-load] · [Windows 页管理][win-pages] |
| **OP-TEE TA → Linux 用户态（x86-64）** | `litebox_runner_optee_on_linux_userland` / 同一个 `LinuxUserland` | 官方入口定位为测试 TA；装载 `ldelf`/TA，构造 `SessionManager` 与 `OpteeShimBuilder`，跑会话/命令测试。相同 south 换了 guest ABI，与把一个真实硬件 TEE 搬到用户态不同；shim 本身仍标 WIP。[输入和定位][optee-run-input] · [构造/命令][optee-run-builder] · [OP-TEE shim 状态][optee-readme] |
| **Linux → SEV-SNP** | `litebox_runner_snp` / `litebox_platform_linux_kernel` | `sandbox_process_init` 构造 `SnpLinuxKernel = LinuxKernel<HostSnpInterface>` + `LinuxShimBuilder`，装载后交 SNP `run_thread`。这个 x86-64 内核态平台还向下依赖 `HostInterface`（页分配、退出、I/O 等），不是普通 Linux 用户态平台；此入口实际接的是 SNP。[平台类型][linux-kernel] · [SNP 别名][snp-type] · [入口][snp-builder] · [装载/执行][snp-run] · [HostInterface][kernel-host] |
| **OP-TEE → Hyper-V LVBS VTL1** | `litebox_runner_lvbs` / `litebox_platform_lvbs::host::LvbsLinuxKernel` | 构造 `OpteeShimBuilder`，接 VTL call 的 `OpteeMessage`，处理 TA 会话；旁边的 HEKI 是绑定到 VTL0 gate 的服务，不是 Linux syscall shim。runner、平台 README 都标 WIP。[平台选择][lvbs-type] · [构造/循环][lvbs-init] · [VTL 分派][lvbs-dispatch] · [runner README][lvbs-run-readme] · [platform README][lvbs-platform-readme] |

这个对照分别验证了 **同 north 换 south**（Linux→Linux/Windows）和 **同 south 换 north**（Linux/OP-TEE→Linux 用户态）。不能把它外推成笛卡尔积：候选组合还要满足关联类型、页/指针契约、目标架构、装载器和回调入口，并逐项确认能力实现。反例：Windows 类型有 `IPInterfaceProvider`，但包收发两个方法都是 `unimplemented!`。[Linux 约束][linux-bounds] · [OP-TEE 约束][optee-bounds] · [Windows IP 实现][win-ip]

## 3. 走一次真实南向 I/O：来宾 `write(1, buf, len)`

限定 **Linux-on-Linux x86-64，选择 runner 的 ELF 重写路径，默认 `fd=1` 未被重定向**。这个例子读的是来宾 syscall ABI，不假设任意未经接线的原生 `syscall` 指令都由 seccomp 自动交给北向 shim。[重写调用][linux-run-builder] · [重写器范围][rewriter] · [标准流绑定][stdio-fds]

1. **进入。** runner 装载程序后调用 `litebox_platform_linux_userland::run_thread`。ELF 装载器用平台 `get_syscall_entry_point` 给出的入口处理 trampoline，Linux 用户态平台在这里返回 `syscall_callback`；回调保存来宾寄存器、切回宿主栈，`syscall_handler` 经 `ThreadContext` 调用 `EnterShim::syscall`。这是运行控制从平台进入 shim，不是把来宾的系统调用原样转发给宿主。[runner][linux-run-load] · [ELF 装载][elf-entry] · [入口地址][entry-point] · [回调汇编][callback] · [平台调用][callback-handler]
2. **解码与复制。** `LinuxShimEntrypoints::syscall` 进入 `Task::handle_syscall_request/do_syscall`，从 `PtRegs.orig_rax` 取编号，`SyscallRequest::try_from_raw` 将参数解释为 `Write { fd, buf, count }`。`UserPtr` 先转成 `P::RawConstPointer`，`to_owned_slice::<P>` 得到自有字节，再传给 `sys_write`；复制返回 `None` 时是 `EFAULT`，不把来宾地址直接当可信的 Rust 切片。[Shim 入口][linux-entry] · [分派与返回寄存器][linux-syscall] · [ABI 解码][raw-decode] · [指针包装][user-pointer] · [Write 分支][write-dispatch]
3. **找共享对象。** 建进程时，shim 打开虚拟 `/dev/stdout`，把得到的 typed fd 关联到来宾数字 `1`。`sys_write` 在 `FilesState` 的 `raw_descriptor_store` 上还原 `AnyTypedFd::Fs`（无效编号 `EBADF`），调用 `files.fs.write`；`Resolver::write` 从核心 descriptor table 取打开对象，检查路径专用/可写状态，按设备/文件类型决定位置，再交给后端。[标准流绑定][stdio-fds] · [fd 解析][fd-lookup] · [文件分支][sys-write] · [Resolver::write][resolver-write]
4. **南向真正执行。** 默认虚拟 FS 的 `/` 是 `InMem + TarRo` overlay，`/dev` 是 `Devices`；`Composer::write` 按保存的挂载索引选后端。`Devices::write` 将 stdout 设备变为 `StdioOutStream::Stdout`，调用核心保存的平台的 `StdioProvider::write_to`；`LinuxUserland` 用 **宿主** `STDOUT_FILENO` 和复制后的缓冲区发起真实 Linux `write`。两个数字 fd 恰同为 1，不是 guest fd 直通。[默认 FS][default-fs] · [选择后端][composer-write] · [设备到平台][device-write] · [stdio trait][stdio-trait] · [host write][host-stdio]
5. **回程。** 成功是实际写入字节数；当宿主调用返回 `EPIPE` 时，此链映射为 `StdioWriteError::Closed → WriteError::Io → EIO`，另外有未覆盖错误会 panic。`Task` 把成功值或负 errno 的位表示写入 `rax`；`EnterShim` 决定续跑与否，平台在 `Resume` 时恢复来宾上下文。[宿主错误][host-stdio] · [设备错误][device-write] · [errno 映射][write-errno] · [返回寄存器][linux-syscall] · [续跑决定][linux-continue] · [平台恢复][platform-return]

对照：同为 `write`，写虚拟 `/dev/null` 时设备后端直接返回长度；普通 `InMem` 文件更新核心持有的数据，并不写同名 host 路径。这里说的是**不发生上面那次宿主文件写入**，不是保证内部同步/分配等绝无平台调用。[设备短路][device-write] · [InMem 写入][inmem-write]

跨平台对照：仍从同一个 Linux shim 和 `Devices::write` 出发，Windows 的 `StdioProvider::write_to` 改用 `std::io::stdout().write(buf)` 或 stderr。另一个方向的例子是 Linux 的 `clock_gettime`：shim 直接调用 `TimeProvider` 并把结果写回 guest 指针，不经过文件系统；例如 `CLOCK_MONOTONIC` 以 shim 的 `boot_time` 为基准，而不是原样透传宿主时钟。**三层是职责分工，并非每个请求都要走同一条链。** [Windows stdio][win-stdio] · [Linux 时钟处理][clock-path] · [Linux 平台时钟][linux-clock]

## 4. 信任边界与支持敏感点

- **两个用户态平台都明确不隔离宿主进程内存。** Linux/Windows guest 与宿主进程共享地址空间；代码和映射受何约束是实际安全性的前提。Linux runner 在来宾装载/执行前安装 x86-64 seccomp，平台对已有线程使用 TSYNC；这限制宿主 syscall 面，不会造出独立地址空间。ELF rewriter 上游明确是 best-effort、不是安全边界，不支持 JIT 动态生成的 syscall。[Linux 声明][linux-userland] · [Windows 声明][win-userland] · [安装位置][linux-run-load] · [过滤配置][seccomp] · [重写器声明][rewriter]
- **解引用容错不等于地址归属校验。** `RawPointerProvider` 的实现定义怎么拷贝/检查；fallible pointer 依赖平台注册异常恢复，否则无效访问可能直接崩溃。Linux userland 使用 `NoValidation`，共用实现只是在访问中作溢出检查和可恢复拷贝、未藉此划出独立 guest 地址域；内核态 `LinuxKernel` 的 user-space 指针范围校验也有明示 TODO。[指针契约][pointer-provider] · [恢复前提][pointer-faults] · [NoValidation 与复制][pointer-copy] · [Linux userland 选型][linux-pointer] · [内核态 TODO][linux-kernel]
- **不同执行域要分别审视。** SNP 入口设置 GHCB 后才回到 host 接线，`HostInterface` 保留通往宿主的能力；LVBS 处理从 VTL0 来的消息，源码有 TA 页表创建、按会话切换/回收及退出前切回基础页表。硬件/虚拟化边界、页表权限、消息与共享内存校验、已暴露 I/O/密钥能力才决定隔离，不由目录名推出。尤其 Linux 用户态 OP-TEE 的 boot-specific KDF 文档明确不防拥有 host 代码执行或读文件权限的对手。[SNP/GHCB][snp-boot] · [宿主接口][kernel-host] · [LVBS 会话与页表][lvbs-sessions] · [OP-TEE 消息][optee-message] · [用户态 KDF 限制][linux-kdf]
- **不能把缺实现一律当正常错误。** Linux 编号未知/未分派可返回 `ENOSYS`，但 FS 错误表仍有 `unimplemented!`，`Resolver::write` 也标了持描述符锁跨后端 I/O 的问题。Windows IP 是 stub，页分配明确拒绝 `FixedAddressBehavior::Replace`。OP-TEE 按 `ldelf`/TA 状态分派，TA 路径写 `TeeResult` 而不是 Linux 负 errno；有的未支持请求在 debug 下 `todo!`、非 debug 下才是 `NotSupported`，跨会话持久对象映射也仍在 TODO。这些是本提交的支持边界，不代表全部缺口。[未知编号][raw-decode] · [未分派][linux-enosys] · [FS 映射][write-errno] · [锁 TODO][resolver-write] · [Windows IP][win-ip] · [Windows 页限制][win-page-limits] · [OP-TEE 分派][optee-dispatch] · [TA 错误][optee-errors] · [状态 TODO][optee-state]

## 5. 对 ufs-shim 的启发（类比，不是设计建议书）

[WinFsp/Dokan/FUSE 共性笔记](./user-mode-filesystem-common-designs.md)里的“协议/回调适配”和“文件对象/后端语义”可以类比这里的 north 与共享语义：先明确请求和状态由谁解释、错误在哪里转换，再让平台能力在窄接口上显式接入；不要假定一条应用请求总触发一次后端调用。[LiteBox 的类型化边界][core] · [I/O 分支实例][device-write]

**不要照搬方向和职责**：WinFsp/Dokan/FUSE 让宿主 OS 把 VFS/驱动请求交给用户态文件系统，OS 仍拥有其进程/虚存；LiteBox 的北端接来宾 ABI，核心还承载网络、等待等非 FS 语义，南端才是其执行环境能力。VFS 回调 ABI 不是来宾 syscall ABI，文件系统 backend 也不是 LiteBox 的整套 `Platform`。[本仓库共性笔记：内核桥](./user-mode-filesystem-common-designs.md#1-共同骨架内核桥用户态派发与后端分离) · [核心模块][core] · [平台契约][provider]

## 一手来源

下列引用均指向上文固定版本；引用以对应文件/代码行的契约和接线为准，不以 README 的用例举例推导完整支持。

[snapshot]: https://github.com/microsoft/litebox/commit/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd
[readme]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/README.md#L3-L21
[core]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/lib.rs#L4-L35
[linux-north]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L4-L7
[optee-dispatch]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_optee/src/lib.rs#L549-L578
[optee-message]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_optee/src/msg_handler.rs#L4-L17
[provider]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/platform/mod.rs#L4-L32
[instance]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/litebox.rs#L13-L32
[enter-shim]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/shim.rs#L4-L102
[thread-provider]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/platform/mod.rs#L34-L78
[linux-bounds]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L58-L114
[optee-bounds]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_optee/src/lib.rs#L64-L102
[instance-table]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/litebox.rs#L67-L115
[fd-core]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/fd/mod.rs#L26-L54
[resolver-context]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/fs/resolver.rs#L28-L103
[resolver-write]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/fs/resolver.rs#L875-L916
[composer-write]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/fs/composer.rs#L667-L672
[pipes]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/pipes.rs#L4-L35
[network]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/net/mod.rs#L60-L123
[platform-ip]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/platform/mod.rs#L235-L249
[linux-state]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L1367-L1413
[optee-builder]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_optee/src/lib.rs#L203-L258
[optee-state]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_optee/src/lib.rs#L1810-L1827
[raw-decode]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_common_linux/src/lib.rs#L2353-L2427
[optee-common]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_common_optee/src/lib.rs#L4-L32
[workspace]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/Cargo.toml#L1-L28
[linux-builder]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L321-L369
[linux-run-import]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_userland/src/lib.rs#L4-L19
[linux-run-builder]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_userland/src/lib.rs#L175-L203
[linux-run-fs]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_userland/src/lib.rs#L291-L319
[linux-run-load]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_userland/src/lib.rs#L376-L389
[linux-run-options]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_userland/src/lib.rs#L39-L79
[linux-userland]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L4-L11
[win-run-input]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_on_windows_userland/src/lib.rs#L4-L43
[win-run-builder]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_on_windows_userland/src/lib.rs#L64-L97
[win-run-load]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_linux_on_windows_userland/src/lib.rs#L119-L135
[win-pages]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_windows_userland/src/page_mgmt.rs#L155-L205
[optee-run-input]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_optee_on_linux_userland/src/lib.rs#L4-L41
[optee-run-builder]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_optee_on_linux_userland/src/lib.rs#L83-L109
[linux-kernel]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_kernel/src/lib.rs#L34-L72
[snp-type]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_kernel/src/host/snp/snp_impl.rs#L32-L35
[snp-builder]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_snp/src/main.rs#L143-L155
[snp-run]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_snp/src/main.rs#L253-L272
[kernel-host]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_kernel/src/lib.rs#L353-L404
[lvbs-type]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_lvbs/src/lib.rs#L12-L25
[lvbs-init]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_lvbs/src/lib.rs#L239-L275
[lvbs-dispatch]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_lvbs/src/lib.rs#L287-L320
[lvbs-run-readme]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_lvbs/README.md#L1-L4
[lvbs-platform-readme]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_lvbs/README.md#L1-L5
[win-ip]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_windows_userland/src/lib.rs#L1630-L1647
[rewriter]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_syscall_rewriter/src/lib.rs#L4-L15
[stdio-fds]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L577-L611
[entry-point]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L1222-L1225
[callback]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/x86_64.rs#L262-L323
[callback-handler]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L1173-L1175
[linux-entry]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L254-L270
[linux-syscall]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L727-L755
[user-pointer]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/user_pointers.rs#L82-L105
[write-dispatch]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L823-L827
[fd-lookup]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L630-L657
[sys-write]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/syscalls/file.rs#L613-L642
[default-fs]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L548-L570
[device-write]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/fs/devices.rs#L308-L332
[stdio-trait]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/platform/mod.rs#L472-L510
[host-stdio]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L1118-L1143
[write-errno]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_common_linux/src/errno/mod.rs#L209-L217
[linux-continue]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L301-L317
[platform-return]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L1196-L1218
[inmem-write]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/fs/in_mem.rs#L503-L525
[win-userland]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_windows_userland/src/lib.rs#L4-L11
[seccomp]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L327-L406
[pointer-provider]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/platform/mod.rs#L309-L319
[pointer-faults]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/platform/common_providers/userspace_pointers.rs#L4-L32
[pointer-copy]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox/src/platform/common_providers/userspace_pointers.rs#L77-L132
[linux-pointer]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L1001-L1012
[snp-boot]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_snp/src/main.rs#L105-L134
[lvbs-sessions]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_runner_lvbs/src/lib.rs#L557-L576
[linux-kdf]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L195-L219
[linux-enosys]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/lib.rs#L1359-L1363
[win-page-limits]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_windows_userland/src/page_mgmt.rs#L228-L247
[optee-errors]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_optee/src/lib.rs#L774-L787
[optee-readme]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_optee/README.md#L1-L4
[elf-entry]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/loader/elf.rs#L209-L228
[win-stdio]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_windows_userland/src/lib.rs#L1794-L1819
[clock-path]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_shim_linux/src/syscalls/process.rs#L927-L969
[linux-clock]: https://github.com/microsoft/litebox/blob/c6be2d66b53ea89e12b596cff4f09a1cdd5633bd/litebox_platform_linux_userland/src/lib.rs#L938-L966
