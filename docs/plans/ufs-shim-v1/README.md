# ufs-shim v1 实施计划

> 状态：实施中，尚未通过三端交付验收。设计基线：`6de5565ae382`。本文是唯一的计划入口；技术合同以[现有设计](<design/README.md>)为准。已执行的检查及待补证据见[实施记录](<progress.md>)。

## 交付目标

下游只实现一次 `ufs::Filesystem`，使用同一个 `Mount<F>` 完成 `new → bind → mount → unmount → wait`。同一实现能在 Windows 的 WinFsp、Dokan 以及 Linux 的 fuser 上挂载，并通过各自真实驱动的功能、权限及生命周期验收。框架由库选择，下游不携带原生类型、不实现库内存储接口。

## 需求与边界

| 编号 | 需交付的行为 | 依据 |
| --- | --- | --- |
| R01 | 保留单库包 `ufs-shim` 和导入名 `ufs`；实现设计的 `Filesystem` 12 个方法、关联类型、辅助类型及唯一挂载主路。无原生 feature 仍可消费可移植接口。 | [公开接口](<../../design/filesystem-downstream-interface.md#1-api-树与流程图>)、[Cargo 排布](<../../design/code-layout.md#3-命名空间与-cargo>) |
| R02 | 调用者要求与结果分开；只在 `new` 调用一次下游 `init`，原地回写后冻结 `Config`。受检映射几何、容量、限额和能力，保证 RO/RW 与 `AllowVolatile/RequireStable` 不降档。 | [init 协商](<../../design/filesystem-downstream-interface.md#init-协商>)、[三端投影](<../../design/filesystem-adapter-contracts.md#配置投影>) |
| R03 | 完整实现同一对象的准备、绑定、启动、停止、等待及重绑。Windows 优先 WinFsp，只在首次原生绑点/启动前因明确不匹配或不可用回退 Dokan；锁定种类后不切换。保留失败阶段与清理状态。 | [挂载主路](<../../design/filesystem-downstream-interface.md#3-下游调用挂载主路>)、[私有控制](<../../design/filesystem-backend-interface.md#2-私有控制接口>) |
| R04 | 一次原生运行一个新 `session`；准入、`Serial`、在途、引用额度、目录两类额度和停机排空由共享逻辑约束，回复与原生状态归 Adapter。 | [模块职责](<../../design/code-layout.md#2-模块职责与依赖>)、[回调生命周期](<../../design/filesystem-backend-interface.md#3-回调进入-shim>) |
| R05 | 普通文件/目录使用严格 `PortableNames`、精确比较和私有挂载；信任来源和授权按平台区分，不能凭 PID、服务账号或无效凭据放行。 | [名称与对象](<../../design/filesystem-downstream-interface.md#地址对象和句柄>)、[授权证据](<../../design/filesystem-adapter-contracts.md#授权证据不能跨端伪造>) |
| R06 | 映射节点、绑定与打开身份，支持原子打开/截断/创建及改名/解名。Windows 可撤销的删除准备与原生 Cleanup 发布分离，Close 前仍保活；fuser 分别记账 fh 和 lookup，POSIX 解名不毁掉保活对象。 | [操作合同](<../../design/filesystem-downstream-interface.md#filesystem-trait>)、[原生保活与删除](<../../design/filesystem-adapter-contracts.md#3-终止事件删除许可及保活>) |
| R07 | 实现属性与空间、定位 I/O、Append/KeepEof、EOF 与真实分配、刷新与稳定同步；回传实际量及正确观察点的属性，不以释放代替同步。 | [元数据与 I/O 值](<../../design/filesystem-downstream-interface.md#元数据io扫描与同步值>)、[操作对照](<../../design/filesystem-adapter-contracts.md#打开更新与-io-对照>) |
| R08 | 稳定、有界目录视图映射成 WinFsp 文件名 marker、Dokan 填充、fuser cookie；满缓冲不吃掉条目，超限不伪装 EOF。 | [目录预算与合同](<../../design/filesystem-downstream-interface.md#filesystem-trait>)、[目录投影](<../../design/filesystem-adapter-contracts.md#4-把同一个目录视图投影到不同协议>) |
| R09 | 只在 Adapter 内依赖固定的原生基线。三端可单独构建，Windows 双候选下游进程缺失未选驱动/DLL 时仍能进入选型；交付可复现的组合和使用说明。 | [固定版本](<../../research/rust-userspace-filesystem-api-inventory.md#0-基线与范围>)、[装载门槛](<../../design/filesystem-adapter-contracts.md#库内选择与回退>) |
| R10 | 按操作回译原生错误和特殊成功，拒绝未建模 flag 与能力；显式处理缓存档、协议异常与不确定提交，不伪成功、不重放有副作用的请求。 | [失败契约](<../../design/filesystem-downstream-interface.md#5-并发失败和扩展>)、[错误与同步回译](<../../design/filesystem-adapter-contracts.md#5-错误与同步回译>)、[缓存与边界](<../../design/filesystem-adapter-contracts.md#6-缓存与-v1-不做的映射>) |
| R11 | 同一测试下游通过无驱动合同、各平台翻译、三端实际挂载和 Windows 双候选验收。记录命令、环境、挂载终止和资源回收证据，不以编译通过替代挂载成功。 | [代码与测试排布](<../../design/code-layout.md#4-测试放在哪里>)、[三端验收](<../../design/filesystem-adapter-contracts.md#7-按接口验收>) |

**明确不做。** 继承[既定 v1 支持档](<../../design/filesystem-downstream-interface.md#拟定-v1-支持档>)：不恢复 `Core`、私有存储 trait、内置卷/镜像入口或旧的 `mount_filesystem`。不加 ACL 编辑、链接、流/重解析点、通用 xattr/EA、锁转发、通用取消/延迟回复、带外变更协调、多写者或 macFUSE。只读/易失是受支持的选项，不是 RW 或稳定同步失败后的替代交付。夹具是下游实现，不是公开功能。本计划不包含驱动安装器、注册表发布或外部发布操作。

## 路线图

按表从上到下单 Agent 推进；每包以可观察验收结束。实施依赖列只列必须先落地的包；平台环境暂不可用时，可先做其他已满足技术前置的工作，但仍要补齐原阶段实证。只把重复的 Windows 票据机制在证实后抽取，不提前引入公共平台抽象。

| 阶段 | 工作包 | 实施依赖 | 阶段出口 | 当前状态 |
| --- | --- | --- | --- | --- |
| 1 | [WP01 公共契约与 Cargo 边界](<tasks/01-public-contract.md>) | 设计基线 | 无驱动下游能实现和导入约定接口 | 公共接口已验证 |
| 1 | [WP02 挂载控制与请求会话](<tasks/02-mount-session.md>) | WP01 | 无驱动走完生命周期，失败、重绑与额度检查可重现 | 无驱动路径已验证 |
| 2 | [WP03 Linux fuser](<tasks/03-fuser.md>) | WP02 | Linux 上用同一下游完成 RO/RW 挂载及完整主路 | Linux 真挂载与回收已验证 |
| 3 | [WP04 Windows WinFsp](<tasks/04-winfsp.md>) | WP02 | WinFsp 单候选接通并验证授权、两段删除和停止 | 通过：RO/RW、授权、两段删除、几何、ACL 拒绝及文件/卷稳定同步已实跑 |
| 3 | [WP05 Windows Dokan](<tasks/05-dokan.md>) | WP02 | Dokan 单候选接通并验证 token、share、原生返回与晚到 I/O | 通过：RO/RW、授权、几何及真实文件屏障；就绪修复后同盘符和目录重绑通过 |
| 4 | [WP06 Windows 双候选与装载](<tasks/06-windows-dual.md>) | WP04、WP05 | 下游进程在双候选配置下按 DLL/驱动可用性安全选型 | 通过：同一最终双选产物验证五环境，含重启后的真正缺席 |
| 5 | [WP07 整合、回归与交付](<tasks/07-delivery.md>) | WP03、WP04、WP05、WP06 | [整体验收](<acceptance.md>)全通过，留可复验的使用与环境记录 | 通过：[A01–A11 逐项实证、快照与预算](<progress.md>) |

跨轮次续作：从首个未完成包开始，记录实际验证的提交或工作树快照、平台与 feature、证据位置和未通过项，再更新表中状态。不能用阶段出口跳过依赖；验收环境不可用时记“未验证”，先做不依赖它的工作，不把任一平台自动移出交付。

## 测试边界

**开发阶段：不稳定。** 常驻只保留最有代表性的成功路径。从公开调用及同一测试 `Filesystem` 观察行为；需要确认 `Mount` 阶段时走其私有候选控制 seam，原生同进程回译路径只在不与高层成功用例重复时保留。不留并行复制的测试矩阵。跨平台正反场景、故障注入和安全检查全部进入验收，允许用验证后移除的临时测试或直接 OS 操作完成。

全项目共用预算：`T / (P + T)`，理想不超过 **15%**，硬上限 **30%**。`P` 为自有产品代码有效行，`T` 为所有自有测试代码有效行，含纯测试夹具、桩和支持代码（不论目录）；不计空白、注释、生成和外部代码，混合文件按区段分开。当前骨架按这一口径为 `P=3, T=9`；超限仅来自 [Cargo 示例](<../../../src/lib.rs#L1-L14>)，由 WP01 一并替换，不删除无关测试。各包测量累计比例，优先保留最高接口上的成功用例；比例不足不能靠改格式、移出计数或删行为解决。完整验收与常驻范围以[验收方法](<acceptance.md#验证入口和证据>)为准。

## 阅读顺序与待核验条件

1. 先读[设计索引](<design/README.md>)，确认各合同归属；按需读[实施边界](<design/architecture.md>)和[平台门槛](<design/decisions.md>)。
2. 从 [WP01](<tasks/01-public-contract.md>) 开始；逐包看所需设计、验收和后继，不需要先重读所有调研。
3. 用[整体验收](<acceptance.md>)的 R→WP→A 映射判断能否交付。

没有需要现在由用户决定的范围问题。已执行的目标机、权限、装载隔离及真实同步作用域检查见[实施记录](<progress.md>)。各工程门槛的核验方法、失败影响和继续路径见[平台门槛](<design/decisions.md>)；单独通过某个门槛不等于完成三端交付。
