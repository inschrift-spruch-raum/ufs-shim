# NFS loopback 对 ufs-shim Windows 后端的适配性

> 调研日期：2026-12-27。这里研究的是 **ufs-shim 在进程内导出调用者的 `Filesystem`，由同机 OS 的 NFS 客户端通过 loopback 挂载**，不是 ufs-shim 充当 NFS 客户端消费远程 export，也不是启用微软 Server for NFS 来分享已有目录。下文分开标注协议、Windows 客户端文档、上游源码和适配判断；没有启用组件、改变服务/OS 配置、安装依赖、构建或实际挂载。

## 0. 结论摘要

**有条件的网络盘候选，不是已证实的 Windows 目录挂载后端，也不是 WinFsp/Dokan 的等价回退。** NFSv3 有真实的偏移 `READ`/`WRITE`、namespace 操作和文件稳定写协议，比 ProjFS 的 hydration/通知回写更接近服务端数据请求；但它呈现的是 OS NFS redirector 的网络文件系统，不是把每次 Win32 open、write、flush、cleanup 及已审查权限委托给用户态。在微软内置客户端上，公开文档确认 NFSv2/v3、`mount.exe` 的盘符目的地和已安装 Client for NFS 的前提；未确认自定义端口发现、任意 NTFS 目录目标或 Heddle 的 Windows loopback 路径实际成功。[P1][P2][W1][W2][U1][U2][U3]

**Heddle 的可复用点是拓扑，不是兼容性证明。** 它在 `127.0.0.1:<动态 TCP 端口>` 导出一个 Heddle thread，Windows 回退把原 ProjFS 目录路径原样交给 `mount.exe`，既不换盘符，也不另建本机 portmapper。服务能列目录、读内容、按偏移写已有文件（可延长文件），但不支持创建、删除、改名或经 `SETATTR` 改变文件大小；锁定库回报 `FILE_SYNC`，实际数据却可仍在热缓冲，且不实现 `COMMIT`。因此不能将 `ReadWrite` 标志或 ignored 读测试当作真机、完整 RW 或持久化证据。[H1][H2][H3][H4][H5][H6][S2][S3]

## 1. Windows：需要的是客户端功能，公开目标是盘符

| 项目 | 一手资料确认的事实 | 对 loopback 的边界 |
|---|---|---|
| 客户端与服务端 | Microsoft Learn 当前表：受支持的 Windows Server 上，**Client for NFS = v2/v3，Server for NFS = v2/v3/v4.1**；Windows client 操作系统上，表列 **Client = v2/v3，Server = N/A**。Azure NetApp Files 的微软文档也明确 Windows client 不支持挂载 v4.1。[W1][W3] | 本设计的服务端是应用内实现；Windows **只需要可用的 Client for NFS**，不依赖安装 Server for NFS。不能从服务端 v4.1 推出微软内置客户端可挂 v4.x；版本表也不是 Home/Pro/Enterprise、Server Core、镜像/组件源的逐 SKU 可用性矩阵。[W1][W2][W4] |
| 工具与权限 | `mount.exe` 仅在安装 Client for NFS 后可用。Heddle 将可选的 Services for NFS — Client for NFS 功能和提升权限的控制台列为 Windows 运行前提；它本身不查此功能、不会为命令提权。[W2][H1][H2] | 不把 OS 版本或编译成功当作功能已启用，也不把 Heddle 的提示当作微软保证所有构建的权限机制相同。目标构建/SKU 的客户端安装、执行权限和映射在哪个应用登录上下文可见，应单独验证。 |
| 源路径与本地目标 | `mount` 公开语法的源是 `\\<computername>\<sharename>` 或 `<computername>:/<sharename>`；目标是 `<devicename>`（盘符）或 `*`（首个可用盘符）。Win32 的 `SetVolumeMountPointW` 是另一套 volume API，目录形式需要一个卷的 GUID 路径。[W2][W6] | 服务器 export `/` 是**源**路径，不表示本地目标能传 `C:\some\dir`。未找到微软文档证明 NFS 映射是可交给该 Win32 API 的 GUID 卷、或者 `mount.exe` 能直接在任意已有目录挂载。旧版微软 `umount` 所称 `NetworkMount` 是由 `net use` 不指定盘符创建的网络连接，也不等于 NTFS 目录 mount point。[W2][W5][W6] |
| 传输、端口、锁 | `mount` 文档包含 `anon`、`nolock`、`mtype={soft\|hard}`、`sec` 等选项，不列 `port=`/`mountport=`。微软 NFS 客户端配置文档区分 NFS、NLM、PMAP 等协议的 TCP/UDP 传输；微软 Azure NetApp Files 的 v3 示例把 portmapper、mountd、NFS 当作不同端点。[W2][W3][W7] | 这不证明 Windows `mount.exe` 一定拒绝未文档化选项，也不证明 `port=` 能同时指向 NFS 与 MOUNT、免除 portmapper、选择 TCP，或接受 localhost 的根 export。不要把微软 Azure 服务的 mountd 端口当作 v3 通用固定端口。`mtype=hard` 是重试行为，不是写入持久化或停止边界。[P1][W2][W3][H2][S2] |

## 2. Heddle 实际导出什么、如何挂载

### 2.1 构建与请求路径

审读快照是 Heddle `6c4a4a57f3e501db457de2c5c0643c7b82ff52b2`；GitHub Contents API 校验了该提交的文件。`v0.31.3`（发布 tag 指向 `c100262300840a7878331958b117e7f7f110c2f6`）的 NFS adapter 和 NFS smoke test 与快照的两个 blob 相同，不由此推断发行二进制已经挂载验证。`heddle-mount` 默认无 feature，`nfs` 启用 `nfsserve`、Tokio、`async-trait`；该快照的 CLI 默认包含 `mount`，会转发 `fuse`/`fskit`/`projfs`/`nfs` features，由各目标的 `cfg` 选 native adapter。以 Cargo 实际列表为准，而非附近旧的 “Off by default” 注释。锁文件解析出 crates.io `nfsserve 0.11.0`，其发布元数据和源码提交另见 [S1]。[H0][H1][H6]

~~~text
应用文件 I/O → 同机 OS NFS 客户端 → 127.0.0.1:<临时端口> 上的 NFSv3 TCP RPC
    → HeddleNFS（nfsserve VFS）→ PlatformShell → ContentAddressedMount（thread 的 CAS/overlay）
~~~

默认 export 是 `/`，根为 `NodeId::ROOT`。CLI 构造的内容是 Heddle repository 中指定 thread 的层级：按需遍历 CAS/Merkle 树并覆盖 pending/hot 层，不是直接服务任意宿主目录、将 checkout 目录作为 backing store，或读取远程 NFS。`NfsShell::from_shell` 可以接收别的 `PlatformShell`，但不是 ufs-shim 的 `Filesystem` trait。监听器只绑定 `127.0.0.1:0`，从实际监听 socket 取端口；`nfsserve` 在同一 TCP listener 分流 NFS、MOUNT 和最小 portmap，MOUNT 返回 export 根或其可解析子路径的初始 handle。portmap `GETPORT` 在已连到该 listener 时返回这个端口，Heddle 没有另建标准 `111` 侦听/注册，也没有 UNIX socket 或 UDP 路径。此处的 NFS 程序是 v3，不是 v2 或 v4.x。[H1][H2][H4][S2]

### 2.2 OS 调用与回退

- **Windows：** 源码实际调用 `mount.exe -o anon,nolock,mtype=hard,port={port} 127.0.0.1:/ <mp>`；没有 `mountport=`、显式协议版本或 transport 选项。注释说只支持传盘符并会拒绝目录，但代码先对目标 `create_dir_all`，Windows 分支只做 UTF-8 转换，原样转交 `mount.exe`。在 CLI 的进程内 virtualized 路径，未指定 `--path` 的目标是 `.heddle/threads/<encoded>/<repo-name>`；Windows 先用该目录尝试 ProjFS，探测不可用时直接走 NFS，**实际启动 ProjFS 报错也会回退**，两次都复用同一个 `mountpoint`，不分配或改用盘符。`NfsShell::is_runtime_available()` 总是 `true`，不是 Client for NFS 探测。故这是源码上的尝试，不是证实该目录能被 NFS 接管；连直接指定盘符调用时的目标准备、命令和自定义端口也未验。[H2][H5][W2]
- **Linux/macOS：** 同一 helper 调 `mount -t nfs -o ... 127.0.0.1:/ <目录>`，指定 `vers=3,tcp,port={port},mountport={port},nolocks,soft,intr,actimeo=0,resvport=off`。两端手册支持目录目标和分别显式选择 NFS/MOUNT 端口；但 Linux 手册写 `nolock`/`noresvport`，而 Apple 手册明确接受 `nolocks`，故不把 Heddle 的共用 option string 当成所有版本通吃的契约。Linux FUSE worker 启动失败才走这条分支；macOS 按 FSKit readiness 或启动出错分支回退，其中 `NeedsApproval` 在非交互时可以直接返回错误。TCP/端口可指定不代表不需要客户端工具、相应挂载权限，也不代表 `actimeo=0` 关闭数据缓存。[H2][H5][O1][O2][P3]

### 2.3 实际能力和测试证据

| 层 | 源码事实 | 不能据此宣称 |
|---|---|---|
| 读与枚举 | Heddle adapter 接 `LOOKUP`/`GETATTR`/`READ`/`READDIR`（库也处理 `READDIRPLUS`）；每次枚举重取列表，以 Heddle node ID 续读。已有 symlink 有 `READLINK`，不支持创建。`fattr3` 的 UID/GID、FSID 为 0，atime/ctime 使用同一 mtime 投影。[H3][S2] | 没有由这些字段推出 Windows ACL、挂载卷身份，或可跨分段、并发变化的 ufs-shim 稳定 `DirScan`。 |
| 写与 namespace | VFS 报 `ReadWrite`，`WRITE` 把 offset/payload 交给 `PlatformShell::write`；`SETATTR` 真实 size 变化回 `NFS3ERR_NOTSUPP`，其他元数据变更被忽略。`CREATE`/exclusive create、`MKDIR`、`REMOVE`/`RMDIR`、`RENAME`、`SYMLINK` 路径拒绝为 `NFS3ERR_ROFS`；不采信其注释所谓 `PlatformShell` 没有 namespace hooks，实际 trait 有这些方法。[H3][H4][S2] | 有限的已有文件偏移写，不是“通用读写挂载”；用临时文件+rename 或先截断再写的应用不满足这套路径。`WRITE` 可扩展已有文件不等于实现显式 EOF 更新。 |
| 发布与验收 | `nfs_smoke` 用 `nfs` feature、`#[ignore]`、`HEDDLE_NFS_AVAILABLE=1` 三重门控，创建 `TempDir` 作目标，等待后只读 `hello.txt` 并 Drop session；没有 Windows 专用盘符、写回、flush、锁或强制卸载断言。另一个 feature test 只检查类型可编译；核对的 Windows CI job 是带 `mount,client` 的 build，原生 Windows mount smoke 是 ProjFS 路径。[H6] | 测试源码存在或被发布、CI 配有编译任务，均不等于作者或本文执行过 NFS 真机测试；没有取得 Windows loopback、目录、动态端口发现或完整读写/停机的通过记录。 |

## 3. 协议能表达什么，现有实现和 ufs-shim 还差什么

### 3.1 偏移 I/O、确认与稳定写

**协议事实。** NFSv3 `WRITE` 携带文件 handle、offset、count、payload 和稳定级别；回复给出实际 count、`committed` 与 write verifier。`UNSTABLE` 可先确认而未持久化，`DATA_SYNC` 要稳定数据与足够找回它的元数据，`FILE_SYNC` 要完整的相应稳定写。`COMMIT` 要求把该文件指定范围（count=0 表示从 offset 到 EOF）的未稳定写推至稳定存储，verifier 使客户端识别何时应重送未稳定数据。它不是任意目录或整个卷的 flush。这里的“逐次”是**每个收到的 RPC**，并非每次应用系统调用：客户端可以缓存、拆分、合并或重传。[P2][P3]

**发布库与 Heddle。** `nfsserve 0.11.0` 成功时回填请求 count 和 `FILE_SYNC`，没有把 `stable` 传给 VFS，也没有提供 `COMMIT` adapter；RPC dispatch 对 `COMMIT` 落到 `PROC_UNAVAIL`。Heddle NFS 的 `WRITE` 只调用 shell `write` 再 `getattr`，不调用 `flush`，也未将写回数量单独传给库。`ContentAddressedMount` 当前写先改内存 hot buffer；末尾的 idle promotion sweep 不是本次写的同步屏障，`flush_node` 是另一路径。即便同一 mount 随后读到新字节，也不能把 wire 上的 `FILE_SYNC` 当稳定证明。[S2][S3][H3][H4]

**适配判断。** ufs-shim 的逐请求 `read`/`write` 可作为数据通道，但输入只给 NFS offset 不等于 `WriteIntent::Append` 的同点 EOF 解析、`KeepEof` 或 Windows paging 写，且需要从同一次写提交取得实际 count/attrs。若做新实现，必须按协商的 `SyncScopes` 做真实 `Filesystem::sync` 和正确的稳定级别、verifier/重试处理；文件范围与 UFS 文件/目录/卷同步不是一一对应。`AllowVolatile` 不是对 NFS 客户端虚报 `FILE_SYNC` 的许可；`RequireStable` 下，不满足的作用域应在挂载前拒绝，不得靠 hard mount、close、成功卸载或缓存对齐降档。Windows `FlushFileBuffers` 到实际 RPC/后端屏障的行为未验证。[P2][P3][W2][U1][U2][U4]

### 3.2 名称原子性、handle、open/unlink 与锁

- **名称变更。** RFC 1813 的 `RENAME` 需对客户端原子，支持按规则替换已存在目标，但请求只有两组目录 handle+名称，没有 `expected_source: LinkId` 或 `NoReplace` 位。WCC 是前后属性用于缓存判断，不是条件提交；`SETATTR` 的可选 `ctime` guard、`CREATE` 的 `GUARDED`/`EXCLUSIVE` 也不能泛化为 rename 的 compare-and-swap。可以在服务端用 `edit_namespace` 做单次原子编辑，不能把另一次 `LOOKUP` 的结果、客户端先查是否存在或重复 RPC 当成已在提交点验证的来源/目标条件；重试与不确定回包需单独定义。Heddle 的 rename 本身返回 ROFS。[P2][P3][H3][U1][U3]
- **打开、删除与锁。** v3 `nfs_fh3` 是可携带的对象引用，不是每个 Win32 打开的已授权 `Handle`。v3 没有核心 `OPEN`/`CLOSE`，也没有以打开为基础的 cleanup/delete-pending 信号；RFC 明说移除最后一个名字后不能依赖旧 handle 仍可用，并举 hidden rename 作为客户端保活做法。v3 的网络锁另由 NLM 提供；本版本 `nfsserve` 不路由 NLM，Heddle 刻意传 `nolock`/`nolocks`。NLM 纵使另行实现，也不能据此得到每次 Windows 打开的 Read/Write/Delete share 和 `PreparedUnlink` 许可、撤销与发布。`nfsserve` 默认 handle 是进程 generation 加 64 位 fileid，Heddle 用 `NodeId`，这不是每次 open 范围的权利证明。若新做服务端，需设计稳定对象/链接身份、stale/rebind 行为、墓碑与预算，而非按路径重新打开当作原 handle。[P1][P2][H2][H3][S2][S4][U1][U3]
- **只作对照的 v4.x。** NFSv4.0（RFC 7530）以协议自有的根 handle/命名空间替代独立 MOUNT，推荐默认 2049 以免 RPC 绑定发现；它有 `OPEN`/`CLOSE`、stateid、share reservations 和内建字节锁；v4.1（RFC 8881）加入 session/replay 约束，并可在 `OPEN` 返回 `OPEN4_RESULT_PRESERVE_UNLINKED` 来保证打开文件在移除末链时继续存活。`COMPOUND` 仍不是原子事务，v4 share/状态也不等于 Windows token 或 cleanup。内置 Windows Client for NFS 的版本矩阵排除了把 v4.x 当成本方案的升级路径。[P4][P5][W1]

### 3.3 属性、容量、缓存与身份

| 问题 | 协议、已审读实现与适配边界 |
|---|---|
| 枚举与缓存 | v3 `READDIR`/`READDIRPLUS` 有 cookie、cookie verifier 与 EOF，适合映射分页，但须设计稳定视图、过期/非法 cookie、扫描预算、名称与属性回译。RFC 不定义严格的客户端缓存一致性，WCC 只是辅助；应用的目录/属性/数据缓存及写回时机由 OS 客户端决定。Linux 的 `actimeo` 是 attr cache 的时间选项，Heddle Windows 命令没对应配置。不能承诺实时带外更新、逐应用请求转发、与 WinFsp/Dokan 相同的 mmap/分页行为或 Windows 缓存 TTL。[P2][P3][H2][H3][O1][W2][U1][U3] |
| 容量与几何 | v3 `FSSTAT` 可返回总量/free/available 字节及文件计数，`FSINFO` 给传输大小与文件大小等静态约束，`PATHCONF` 给 POSIX 名称等属性。`nfsserve 0.11.0` 的 `FSSTAT` 固定总/空闲/可用各 1 TiB、各项数 `2^30`，`FSINFO` 为默认值，`PATHCONF` 也由库直接构造，不读 Heddle 容量。原则上 `Filesystem::space` 可供真正 FSSTAT 实现，但 v3 无等价的 Windows 卷标、扇区/分配单位几何或完整 Windows attributes；Windows redirector 是否以及如何把字段展示为 Win32 容量/标志要实测。[P2][S4][U1][U3] |
| 信任与授权 | RPC `AUTH_SYS`（库称 `AUTH_UNIX`）是客户端提交的 UID/GID/组，不是可验证的 Windows token；匿名更没有此身份。发布库 MOUNT 公布 `AUTH_NULL`/`AUTH_UNIX`，RPC 解析 UID/GID，但 VFS 操作没接收该证据，`ACCESS` 基本按全局 RO/RW 条件裁剪。Heddle 明说进程内 loopback 无鉴权：环回限制网络暴露面、临时端口减冲突，**都不是本机进程隔离**。微软 `sec` 支持列表/Server for NFS 的 Kerberos 能力不表示此嵌入式服务器已实现，也不提供 ufs-shim 所需的 `WindowsAccessChecked { granted }` 或 `Opened` 原生证据。不能以服务进程身份、匿名 UID/GID、`ACCESS` 位或持有文件 handle 冒充可信授权；即使只读也要有明确可信边界。[P6][W1][W2][H2][S2][S4][U1][U3] |

## 4. Mount / umount 并不等于停机排空

**事实：** v3 的 MOUNT `MNT` 获取初始文件 handle，`UMNT` 删除客户端的挂载登记；它们不是 `OPEN`/`CLOSE`、持久化或回收在途 RPC 的屏障。Heddle 先保持监听，再等待 `mount` 命令状态；Windows 退出走 `umount.exe -f <mp>`，Unix 是 `umount <mp>`。`NfsSession::unmount(self)` 成功设置 `unmounted` 后调用非阻塞 `shutdown_background`；失败经 Drop 再尝试一次，Drop 记录错误后照样关闭 runtime。没有等待独立 accept 任务或 RPC join、不保留可重试验证的 owner，也没有独立证明 OS 目标已从应用可见命名空间撤销。Windows CLI 还会先取走 session/移除 registry 项。命令失败不能据此断言没有残留挂载；`-f` 是 Heddle 的选择，不是已安全刷盘/排空的承诺。[P1][H2][H5][W5][O3]

**适配要求：** 当前 ufs-shim 无 NFS kind/feature；`NativeOwner` 把目标检查、绑定、启动、停止与确认退出分开，控制面要合并逻辑 session 的准入、在途工作与排空。若将来做 loopback owner，需分别确认 listener、客户端映射及就绪/访问可见性，处理 mount 的部分成功；停机先协调 client 停止/提交已缓存请求，同时保留必要的服务能力，等 OS 映射退出、RPC/引用排空并关闭监听后才释放资源。失败区分拒绝与 `cleanup_pending`，不能先丢 owner、更换预定目标、静默降档或在任何原生尝试后转到 NFS。Heddle 广泛的初始化回退和 Drop 行为都不应照搬。[U1][U2][H2][H5]

## 5. 建议与待验证项

1. **若需求首先是现有 Windows 任意目录的完整 FS mount：暂不选择 NFS。** 没有目录挂载契约与真机证据；保留 WinFsp/Dokan。若产品能接受独立的网络盘符、独立授权模型及目标 Windows 环境前提，才值得把 **明确 opt-in 的只读 loopback 导出**当探索项，不做当前 Windows `PlatformKind` 的等价 fallback。不能把 Heddle 的有限写实现直接当这个只读档。[W1][W2][U1][U2][H3][H5]
2. **先确认 Windows 互通，再谈可写或增设后端。** 经另行授权后，按目标构建/SKU 验证官方客户端功能、盘符映射与应用登录上下文、NFSv3 TCP 及 MOUNT/PMAP 的实际发现，区分标准发现与 Heddle 自定义端口途径；若目录仍是硬需求，要另有文档或可复验的实际直接目录挂载证据，不用目录别名代替。再分别验纯读、缓存/路径名和空间属性、失败回收与重挂/多实例；这些在本轮都未运行。[W1][W2][W3][H2][H6][U2]
3. **完整 RW 要有独立的语义设计。** 至少证明 Windows 原生访问证据、open/share/delete-on-cleanup、rename 前置条件、真实 EOF/分配、请求计数/重传、`WRITE` 与 `COMMIT` 的真实屏障和故障恢复、可见容量与会话排空；不能用 `ReadWrite` flag、loopback、硬挂载或一个读测试替代。若目标只是消费远端 NFS export，可独立作为下游存储选型，不由这个 OS backend 方案得出结论。[P2][P3][H3][S3][U1][U2][U3][U4]

## 6. 来源

### 协议与 Microsoft

- [P1] RFC 1813：[传输 §2.3](https://www.rfc-editor.org/rfc/rfc1813.html#section-2.3)、[MNT §5.2.1](https://www.rfc-editor.org/rfc/rfc1813.html#section-5.2.1)、[UMNT §5.2.3](https://www.rfc-editor.org/rfc/rfc1813.html#section-5.2.3)、[NLM §6.1](https://www.rfc-editor.org/rfc/rfc1813.html#section-6.1) — NFSv3 传输、独立 MOUNT 和网络锁。
- [P2] RFC 1813：[§3.3.2 SETATTR](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.2)，§3.3.4/6 `ACCESS`/`READ`，[§3.3.7 WRITE](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.7)、[§3.3.8 CREATE](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.8)、[§3.3.12 REMOVE](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.12)、[§3.3.14 RENAME](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.14)、[§3.3.16 READDIR](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.16)（下节为 `READDIRPLUS`）、[§3.3.18 FSSTAT](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.18)、§3.3.19/20 `FSINFO`/`PATHCONF`、[§3.3.21 COMMIT](https://www.rfc-editor.org/rfc/rfc1813.html#section-3.3.21)。
- [P3] RFC 1813：[§4 Implementation Issues](https://www.rfc-editor.org/rfc/rfc1813.html#section-4) — §4.5 重试与重复请求，§4.7–8 同步修改与 stable storage，§4.11–12 缓存与不稳定写。
- [P4] RFC 7530（NFSv4.0）：[§1.4 特性](https://www.rfc-editor.org/rfc/rfc7530.html#section-1.4)、[§3.1 ports](https://www.rfc-editor.org/rfc/rfc7530.html#section-3.1)、[§7 namespace](https://www.rfc-editor.org/rfc/rfc7530.html#section-7)、[§9 文件锁与 share reservations](https://www.rfc-editor.org/rfc/rfc7530.html#section-9)、[§15.2 COMPOUND](https://www.rfc-editor.org/rfc/rfc7530.html#section-15.2)。
- [P5] RFC 8881（NFSv4.1）：[§2.3 COMPOUND](https://www.rfc-editor.org/rfc/rfc8881.html#section-2.3)、[§2.10 sessions](https://www.rfc-editor.org/rfc/rfc8881.html#section-2.10)、[§18.16 OPEN](https://www.rfc-editor.org/rfc/rfc8881.html#section-18.16) — 有序执行不保证原子性、状态、回放及 `PRESERVE_UNLINKED`。
- [P6] RFC 5531：[Security Considerations](https://www.rfc-editor.org/rfc/rfc5531.html#section-14) 与 [Appendix A: AUTH_SYS](https://www.rfc-editor.org/rfc/rfc5531.html#appendix-A) — RPC 凭据字段和缺乏强认证。
- [W1] Microsoft Learn [Network File System overview](https://learn.microsoft.com/en-us/windows-server/storage/nfs/nfs-overview#supported-nfs-versions-and-windows-operating-systems) — Client/Server 角色和版本表。
- [W2] Microsoft Learn [`mount`](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/mount) — Client for NFS 已安装前提、源地址与目的盘符、所列选项。
- [W3] Microsoft Learn [Mount NFS volumes for Linux or Windows VMs](https://learn.microsoft.com/en-us/azure/azure-netapp-files/azure-netapp-files-mount-unmount-volumes-for-virtual-machines) — 微软 Azure 服务的 v3 分端口示例、Windows v4.1 客户端不支持及 Windows 盘符示例。
- [W4] Microsoft Learn [Deploy Network File System](https://learn.microsoft.com/en-us/windows-server/storage/nfs/deploy-nfs#prerequisites) — Services for NFS 组件分工及 Windows Server 服务端部署、认证说明。
- [W5] Microsoft Learn **旧版** [`Umount`](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2012-r2-and-2012/cc753051(v=ws.11)) — `-f`、`DriveLetter`、无盘符 `net use` 网络连接的区分；不是当前系统目录挂载证明。
- [W6] Microsoft Learn [`SetVolumeMountPointW`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setvolumemountpointw) — mounted folder 是卷 GUID 的另一种关联。
- [W7] Microsoft Learn [`Set-NfsClientConfiguration`](https://learn.microsoft.com/en-us/powershell/module/nfs/set-nfsclientconfiguration?view=windowsserver2025-ps#-transportprotocol) — Windows 客户端设置与 TCP/UDP 范围；不证明单个 `mount.exe` 请求可为不同 RPC 服务指定自定义端口。

### Heddle / nfsserve / OS 手册

- [H0] Heddle [核对的 commit](https://api.github.com/repos/HeddleCo/heddle/commits/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2)、[NFS 源码 blob](https://api.github.com/repos/HeddleCo/heddle/contents/crates/mount/src/nfs.rs?ref=6c4a4a57f3e501db457de2c5c0643c7b82ff52b2)；[发布 tag 所指 commit](https://api.github.com/repos/HeddleCo/heddle/git/tags/f70d3193ba7b909a274a8ab93551cacb2e7eb08c)、[同 blob 的发布 adapter](https://api.github.com/repos/HeddleCo/heddle/contents/crates/mount/src/nfs.rs?ref=v0.31.3) 与[同 blob 的发布 smoke](https://api.github.com/repos/HeddleCo/heddle/contents/crates/mount/tests/nfs_smoke.rs?ref=v0.31.3)。以下 GitHub Heddle 源码链接均固定到此审读 commit。
- [H1] Heddle [`heddle-mount` Cargo 依赖](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/Cargo.toml#L39-L47)、[features](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/Cargo.toml#L118-L147)、[模块 target cfg](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/lib.rs#L36-L70)、[CLI 默认 feature](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/Cargo.toml#L135-L155)、[CLI `mount` feature](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/Cargo.toml#L237-L260)、[`Cargo.lock`](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/Cargo.lock#L4491-L4505)。
- [H2] Heddle [`nfs.rs` 开启条件说明](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L28-L42)、[构造/监听/威胁模型](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L89-L214)、[session 生命周期](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L216-L265)、[Linux/macOS mount](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L271-L296)、[Windows mount](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L298-L325)、[各 OS 的 umount](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L334-L369)。
- [H3] Heddle [`nfs.rs` VFS/root/lookup/getattr](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L379-L423)、[实际 SETATTR](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L425-L465)、[偏移读写](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L467-L504)、[namespace stubs](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L506-L551)、[目录续页、links、属性](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/nfs.rs#L553-L694)。
- [H4] Heddle [core 的 thread/CAS 模型](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/core.rs#L2-L42)、[内存 write](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/core.rs#L3941-L3970)、[独立 flush/namespace 路径](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/core.rs#L4264-L4305)、[shell hooks](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/src/shell.rs#L120-L246)。
- [H5] Heddle CLI [默认 checkout path](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/src/cli/commands/thread.rs#L1055-L1067) 与 [stage mount](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/src/cli/commands/start_atomic.rs#L1076-L1112)；[选择 daemon 或进程内 owner](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/src/cli/commands/mount_lifecycle.rs#L1075-L1118)、[Windows ProjFS→NFS 与停止](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/src/cli/commands/mount_lifecycle.rs#L811-L964)、[Linux FUSE worker→NFS](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/src/cli/commands/mount_lifecycle.rs#L192-L246)、[macOS FSKit readiness](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/src/cli/commands/mount_lifecycle.rs#L462-L567) 与[实际 fallback](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/cli/src/cli/commands/mount_lifecycle.rs#L714-L776)。
- [H6] Heddle [ignored NFS smoke](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/tests/nfs_smoke.rs#L1-L69)、[feature compile marker](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/crates/mount/tests/feature_combos.rs#L48-L54)、[Windows CI build](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/.github/workflows/rust-tests.yml#L240-L273)、[Windows ProjFS smoke job](https://github.com/HeddleCo/heddle/blob/6c4a4a57f3e501db457de2c5c0643c7b82ff52b2/.github/workflows/rust-full-suite.yml#L621-L706)。
- [S1] crates.io [`nfsserve 0.11.0` 元数据](https://crates.io/api/v1/crates/nfsserve/0.11.0) 的 checksum 匹配 Heddle lock；[发布包 `.cargo_vcs_info.json`](https://docs.rs/crate/nfsserve/0.11.0/source/.cargo_vcs_info.json) 指向下面固定的 upstream commit `af4f1176dd709847f3dda4f1a7cd093edaadde63`。
- [S2] `nfsserve` [TCP listener](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/tcp.rs#L148-L215)、[RPC 分派/身份解析](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/rpcwire.rs#L20-L69)、[portmap handler](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/portmap_handlers.rs#L23-L91)、[MOUNT export/root 和 auth flavors](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/mount_handlers.rs#L78-L166)、[NFSv3 RPC dispatch](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/nfs_handlers.rs#L118-L162)。
- [S3] `nfsserve` [`WRITE` RPC](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/nfs_handlers.rs#L1142-L1212) 与 [VFS 写入/namespace 签名](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/vfs.rs#L95-L158)。
- [S4] `nfsserve` [`ACCESS`](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/nfs_handlers.rs#L493-L529)、[`PATHCONF`](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/nfs_handlers.rs#L581-L619)、[`FSSTAT`](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/nfs_handlers.rs#L666-L703)、[默认 FSINFO、handle、path 和 verifier](https://github.com/huggingface/nfsserve/blob/af4f1176dd709847f3dda4f1a7cd093edaadde63/src/vfs.rs#L195-L260)。
- [O1] Linux `nfs-utils` [`nfs(5)` 手册](https://man7.org/linux/man-pages/man5/nfs.5.html) — mountpoint、`port`/`mountport`、`nolock`、`noresvport`、`actimeo` 和数据缓存。
- [O2] Apple OSS [`mount_nfs(8)` 端口与版本](https://github.com/apple-oss-distributions/NFS/blob/93733ffccece4daee73bf6306b291d1ae69130c0/mount_nfs/mount_nfs.8#L65-L94)、[传输、端口选项](https://github.com/apple-oss-distributions/NFS/blob/93733ffccece4daee73bf6306b291d1ae69130c0/mount_nfs/mount_nfs.8#L148-L216)、[`nolocks`](https://github.com/apple-oss-distributions/NFS/blob/93733ffccece4daee73bf6306b291d1ae69130c0/mount_nfs/mount_nfs.8#L402-L409)。
- [O3] Tokio [`Runtime::shutdown_background`](https://docs.rs/tokio/latest/tokio/runtime/struct.Runtime.html#method.shutdown_background) — 不等待任务完成。

### ufs-shim checkout

- [U1] [三端适配契约](../design/filesystem-adapter-contracts.md#1-挂载与能力检查) — 阶段/能力、几何、可信授权、cache 和回退；[README 运行要求](../../README.md#build-and-runtime) — 当前 Windows 盘符或符合条件目录。
- [U2] [平台后端接口](../design/filesystem-backend-interface.md#2-私有控制接口)、[`NativeOwner` 与 `PlatformKind`](../../src/platform/control.rs#L14-L60)、[`NativeOwner` 停机](../../src/platform/control.rs#L119-L134)、[Cargo features](../../Cargo.toml#L15-L19)。
- [U3] [`Filesystem` trait](../../src/filesystem/contract.rs#L14-L140)、[`NamespaceEdit`](../../src/filesystem/namespace.rs#L4-L28)、[`OpenIntent` / `PreparedUnlink`](../../src/filesystem/open.rs#L49-L129)、[`RequestContext` / `Authorization`](../../src/filesystem/context.rs#L6-L51)。
- [U4] [UFS `WriteIntent`、`SyncTarget` 与 `SyncReceipt`](../../src/filesystem/io.rs#L3-L57)、[适配契约中的回译与缓存](../design/filesystem-adapter-contracts.md#5-错误与同步回译)。
