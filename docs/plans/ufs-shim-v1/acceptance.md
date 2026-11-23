# ufs-shim v1 整体验收

> 本页是实施后的交付门槛，不是已通过的报告。需求原文见[路线图](<README.md#需求与边界>)；操作与错误的精确定义见[设计索引](<design/README.md>)。全矩阵都必须验证，常驻自动测试只保留代表性成功路径。

## 需求覆盖

| 需求 → 验收 | 实施归属 | 必须拿到的证据 |
| --- | --- | --- |
| R01 → A01 公开接口 | [WP01](<tasks/01-public-contract.md>) · [WP02](<tasks/02-mount-session.md>) · [WP07](<tasks/07-delivery.md>) | 无平台 feature 的外部 Rust crate 仅从 `ufs` 导入公开类型，能实现 12 方法与关联类型，按设计构造请求和同一 `Mount`。无候选报告阶段错误。不暴露原生类型、选择器、私有存储或模板函数；依赖图证明禁用 feature 不拉原生依赖。 |
| R02 → A02 协商与投影 | [WP01](<tasks/01-public-contract.md>) · [WP02](<tasks/02-mount-session.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) · [WP06](<tasks/06-windows-dual.md>) · [WP07](<tasks/07-delivery.md>) | 记录一次下游 `init`、正确冻结且重绑/原生 INIT 不重调；init 拒绝、坏几何或越界限额无绑点。以 512 字节扇区/4096 字节分配单元核对 WinFsp 每单位 8 扇区、Dokan 字节值与 FUSE 块字段，带 UTF-8 多字节名称、卷标、容量取整和溢出拒绝。要求的 RW 或稳定同步范围无法满足、FUSE 原生写入下限超过协商上限时须拒绝，RO 对本可写实现仍无变更。稳定档正反证据见[同步补充验证](<#原生专属补充验证>)。 |
| R03 → A03 控制生命周期 | [WP02](<tasks/02-mount-session.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) · [WP06](<tasks/06-windows-dual.md>) | 在同一对象上每个阶段记录真实原生调用：new 无绑点，bind 无应用 I/O，成功 mount 才就绪；非法/重复状态无原生副作用，未启动解绑有效。预检失败可回退，首次原生尝试前锁 kind；占用、拒权、启动失败不回退。卸载拒绝可重试；成功接收不是退出。部分启动失败、提前 Drop、外部终止后释放，未排空不重绑，成功重绑使用新会话、原实现和原冻结配置。 |
| R04 → A04 请求与额度 | [WP02](<tasks/02-mount-session.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) | 并发发起请求且 `Serial` 实际进入下游的请求数峰值为 1，Auto 结果正确而非必须并行。暂停在途请求再停机/释放：应用准入关闭、协议清理仍能完成、排空前保活未释放。逐项耗尽请求字节、live_refs、view 与 native_scan 额度，记录拒绝时点、资源归还及下次可用；需要回复 Context/lookup 的写侧操作预留失败时下游未修改。 |
| R05 → A05 名称与授权 | [WP01](<tasks/01-public-contract.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) · [WP06](<tasks/06-windows-dual.md>) | 验证精确比较、不隐式折叠或归一化。拒绝设备名、无效编码、保留字符、超 UTF-8 上限、末尾点/空格；夹具应在 `init` 拒绝不合规的初始名字，下游违规回传时报告投影错误，不能隐藏坏项。以允许的所有者和无权第二主体测试查询、开读写、枚举、父目录变更、删除及越权属性；区分 WinFsp 的 FSD 证据、Dokan token/share、FUSE Owner/mode/已打开授权；缺身份不借服务主体或 PID 放行。 |
| R06 → A06 打开、名称与保活 | [WP01](<tasks/01-public-contract.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) | 在公共 seam 和适用的原生处分上验证五种打开结果；并发 CreateNew 仅一方成功、拒绝权利/share 不截断、不留下半创建。验证普通/非空或类型不符目录、rename Replace/NoReplace、源绑定检查；rename 同绑，删后同名新对象/绑定，旧打开读旧对象。Windows 跟踪审批/撤销/发布、删除待决、Close 与可接受的晚到 I/O；Linux 验证立即解名、fh 与 lookup 独立释放。 |
| R07 → A07 I/O、属性与同步 | [WP01](<tasks/01-public-contract.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) · [WP07](<tasks/07-delivery.md>) | 普通 offset/稀疏洞/EOF/零长读正确，缓冲不越界；append 不覆盖，和 truncate 竞争时 KeepEof 不扩长，Append+KeepEof 写零，回实际量及本次属性；配额不足时原数据与属性未变。区分 EOF、分配、OverwriteReset、显式/当前时间；卷容量来自下游。重复 flush 不销毁，显式 sync 范围正确，缺稳定作用域不降档、真正同步失败如实返回。具体屏障见下文。 |
| R08 → A08 目录 | [WP01](<tasks/01-public-contract.md>) · [WP02](<tasks/02-mount-session.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) | 小缓冲和多页能读完、顺序/条目正确。跨页更新名称不改变旧视图，但新视图见新状态。硬塞不下的首项明确失败；满缓冲不吃掉下一项，错误或预算用尽不当 EOF。检查错误视图、未知合法 marker、Dokan pattern 回退、FUSE cookie 重放和点项、不产生普通 readdir lookup；两套预算独立释放。 |
| R09 → A09 构建与装载 | [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) · [WP06](<tasks/06-windows-dual.md>) · [WP07](<tasks/07-delivery.md>) | 按固定 Rust/sys/native 组合构建并记录本地依赖。三端各自单候选；Windows 双候选运行同一外部程序，在仅一方 DLL/驱动、都在、都无、版本不匹配时达到设计的选型或明确错误。没有占位 DLL、手动框架选择或进程初始化前中断。 |
| R10 → A10 错误、缓存与不支持项 | [WP01](<tasks/01-public-contract.md>) · [WP02](<tasks/02-mount-session.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) · [WP06](<tasks/06-windows-dual.md>) | 缺叶子/父级、类型、权限/share、只读、空间、坏引用/参数、未实现与 I/O 各按操作映射。覆盖 FUSE 正 errno、Dokan collision 成功通道与 WinFsp EOF；禁用扩展不假成功，缓存档不宣称带外一致性。回复丢失/不确定提交不重放、不删补偿；下游停止新变更时正确报告 Degraded，关闭能释放资源。 |
| R11 → A11 整合与实机证据 | [WP07](<tasks/07-delivery.md>) 汇总 [WP01](<tasks/01-public-contract.md>) · [WP02](<tasks/02-mount-session.md>) · [WP03](<tasks/03-fuser.md>) · [WP04](<tasks/04-winfsp.md>) · [WP05](<tasks/05-dokan.md>) · [WP06](<tasks/06-windows-dual.md>) | 同一个测试实现和公开入口在各实机走完共享主路及专属验证；再从独立下游按交付用法重跑。记录支持矩阵、停止后卸载/保活释放、构建及测试预算。没有结果或只跑过无驱动场景的组合不能标为已支持。 |

## 验证入口和证据

先按 [G1](<design/decisions.md#g1--固定版本工具链和真挂载环境>)核对工具和原生前置；实际执行记录、结果和缺口见[实施记录](<progress.md>)。仓库已提供[公开接口测试](<../../../tests/public_contract.rs>)和[真实挂载入口](<../../../tests/native_mount.rs>)。下列命令以仓库根为当前目录。

| 入口 | 用途及命令 |
| --- | --- |
| 公开与共享 seam | 无驱动：`cargo test --no-default-features --test public_contract` 验外部调用；`cargo test --no-default-features --lib` 跑保留的共享成功路径，另以临时注入完成共享失败、额度、回退验收。 |
| 每端构建与翻译 | 用 `cargo check --all-targets --no-default-features` 及其加 `--features <feature>` 的实际组合，配合相同组合 `cargo test … --lib`。分别检查 Linux fuser、WinFsp-only、Dokan-only、双候选，并查看 target 依赖隔离。只在相应 target 安装 SDK 或可用运行时；跨编译不验驱动。 |
| 真实挂载 | 将 `UFS_TEST_MOUNT` 指向一个可清理的隔离目标（Linux 私有空目录，Windows 未使用的本地盘符），再执行 `cargo test --locked --no-default-features --features <feature> --test native_mount -- --ignored --test-threads=1`。双候选装载矩阵使用**同一已构建外部产物**在隔离环境直接运行，不以每种环境重新编译掩盖装载问题。若某验收不能作为常驻用例，使用临时测试/程序或直接 OS 操作并留可重现步骤。 |
| 整体回归 | `cargo fmt --all -- --check`、对支持组合运行 `cargo clippy --all-targets --no-default-features`（原生组合加对应 features）及文档/示例构建、`git diff --check`。记录 MSRV 1.96 与实际开发工具链组合；不用与本平台不匹配的 `--all-features` 替代矩阵。 |

**保留范围：**从[共享常驻预算](<README.md#测试边界>)选成功样本：公开消费、一次完整无驱动挂载周期、必要的成功串行、可复用的一次基础真挂载读写；只在不重复且预算允许时加局部成功投影。验收中的拒绝、异常、故障注入、精细权限/缓存矩阵用直接步骤或可删临时验证；所有随仓库保留的测试专用支持均算 `T`。

## 三端真挂载矩阵

共享主路在测试所有者的私有目录或空闲盘符执行，同一 `Filesystem` 夹具与调用代码，不加测后端的公共选择器：

1. `new → bind → mount`，核对初始根、容量和卷标或名称上界；建目录、创建/打开普通文件，作定位读写、EOF、属性、追加和刷新。并发发起应用请求验证等价行为及 `Serial`；打开期间改名，验证旧句柄读同一对象。再走本端解名/关闭语义，通过小缓冲、较长目录及重开枚举检查续读。
2. 在本端单独挂载 RO，尝试创建、写、改名、删除、属性修改；应明确拒绝且下游未修改。验证私有档：合法所有者仍能用，第二主体不能打开数据、枚举或执行命名修改。在实现档实际启用的缓存/映射模式下检查读写一致性，不把未启用 mmap 当支持。
3. `unmount → wait`，检查挂载点和原生 loop/dispatcher/实例退出，保活与两类目录额度恢复；用同一对象重绑、读到原实现已有数据，再停止。另直接复现占用、无权、挂载中途失败或断开，确认不会留下公开挂载、泄漏或错误换候选。

| 环境 | 必须跑的组合 | 另需实证 |
| --- | --- | --- |
| Linux 内核可挂 FUSE、所有者有必要权限 | fuser 单候选，RO/RW，对其文件/目录稳定同步作用域各验成功与拒绝 | 真实 INIT/循环、`/dev/fuse` 或相应挂载助手、Owner + DefaultPermissions、FUSE inode/fh/目录与 stop。 |
| Windows 有匹配 WinFsp | WinFsp 单候选，RO/RW，文件与卷同步相关档 | bind 与 start 分离、不启动也可解绑、私有 SD/FSD 检查、Cleanup/Close、marker。 |
| Windows 有匹配 Dokan | Dokan 单候选，RO/RW，打开对象 flush 范围 | 合并原生挂载、token/share、条件打开、Cleanup 后获准 paging I/O、Context 复用、实例关闭与进程级引用。 |
| Windows 隔离环境 | 双候选产物：仅 WinFsp、仅 Dokan、双装各真挂载；均无及可复现版本不匹配验证失败/预检回退 | 检查未安装相应 DLL 的证据，不设置替代 DLL。目标/能力确定不匹配与原生错误区分；锁定后不可换。具体 [G2](<design/decisions.md#g2--双候选最终进程的装载隔离>)。 |

### 原生专属补充验证

- **Windows 删除（A06）：**对已开文件/空目录分别做原生审批、撤销、重复检查、初始 DeleteOnClose。批准期间新按名打开返回 DeletePending，阻止目标改绑、待删目录新增与祖先移动；既有已授权打开不失效。用原生最终信号发布一次，Close/Drop/异常清理不误发；未审批的清理信号有诊断且不会按同名误删。特别验证 WinFsp Open/Overwrite 分段失败以及 Dokan 条件打开与复用。实际 OS 不稳定复现的回调竞态用可控翻译验证，但平台须有真实成功删除时序。
- **fuser 引用（A06/A08/A10）：**lookup/create 等正 entry 预留后登记，复现 release/forget 调换、批量 forget、目录 cookies 与缓冲有限、送达不确定时不复用 inode，断连无全部终止回调仍清表；必要时分别观察打开/查找/在途计数。主动送未协商扩展时不得成功获得新语义或 lookup。
- **同步（A02/A07）：**只读/易失档与同步档分开验证。用具有真实稳定屏障的下游分别命中 WinFsp 文件和卷 flush、Dokan 文件 flush、fuser fsync/fsyncdir 及 datasync。对照 FUSE flush 仅检查已知写入错误，不关打开、不算稳定屏障。缺任一必要作用域在进入不满足档前失败；注入实际同步失败则操作失败，不改报 Volatile 成功。[验证夹具约束](<design/decisions.md#g4--稳定同步是下游能力仍须验证成功与拒绝>)
- **结果与协议（A10）：**分别观察正常 Windows 枚举/读写量、Dokan fill 与 pattern 合同、FUSE 的回复已消费路径及默认/可选错误。访问不支持的能力（如 ACL 写、链接、流、xattr、特殊 mknod、EXCHANGE/WHITEOUT）应不改变内容；不把未验证的系统缓存和失败回调错误归到无关请求上。

## 最终判定

由 [WP07](<tasks/07-delivery.md>) 对每个 A 编号保留一条证据记录：分支/提交或确定快照，OS/架构、驱动和包装版本、Rust 工具链、features 与所选平台，调用或命令、关键输出、回收结果和通过/失败/未验证状态。权限用非敏感测试数据；临时夹具、盘符/目录和验证程序用完清理，不能清理时记录残留并排障，不触及已有挂载或用户文件。

交付是**三端**共同完成：A01–A11 均有通过证据、实机矩阵（含 Windows 双候选）和最小下游使用说明可复验、常驻预算合规。平台前置未满足或验证缺失时可说明哪些包已完成，但不降档、不跳到“已支持”。不需要数据迁移，也不要求现在发布软件。
