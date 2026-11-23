# ufs-shim：平台后端接口

> **下游实现 `Filesystem`；后端是 `platform` 接入的 WinFsp、Dokan 和 fuser。** Shim 负责挂载、原生协议转换与请求派发，不提供文件系统实现或存储接口。见[下游接口](filesystem-downstream-interface.md)和[三端适配契约](filesystem-adapter-contracts.md)。

## 1. 两个方向

~~~text
控制：Mount ─► platform ─► WinFsp / Dokan / fuser
请求：WinFsp / Dokan / fuser ─► platform ─► session ─► 下游 Filesystem
~~~

- `mount` 负责公共状态机与选型：何时初始化下游、绑点、启动、停止；何时还能回退。`platform` 负责怎么调用原生框架、怎样确认就绪与退出。
- `platform` 把原生回调转成已有的 `Filesystem` 请求；`session` 只管理准入、串行、预算和排空。下游实现决定名称解析、授权、对象保活和数据变更。Adapter 取证、维护原生引用和完成回复，不实现第二份文件系统。
- 借鉴 LiteBox **窄平台能力接口、在装配处选实现、平台可反向进入 shim** 的分工。这里反向入口是原生文件系统回调，不是来宾 syscall 或 `EnterShim`。不照搬 LiteBox 的存储系统或平台能力集合。[L1][l1] [L2][l2] [L3][l3]

## 2. 私有控制接口

接口位于 `platform/control.rs`，调用方是 `mount`。`Platform<F>` 用私有枚举封装实际编入的 Adapter；缺少对应 feature 或目标不匹配时没有该候选。不导出类型，不增加可由下游实现的 trait，也不复制一份 `Filesystem` 操作表。`Mount` 在第一次原生绑点或启动前锁定 `PlatformKind`。每次 `prepare` 接收一个新建的 `Session<F>`。该会话随所准备的 Adapter 回收。

~~~rust
pub(crate) enum PlatformKind {
    WinFsp,
    Dokan,
    Fuser,
}

pub(crate) enum NativeBindPhase {
    OnBind,
    OnStart,
}

impl<F: Filesystem> Platform<F> {
    /// 作用：按实际编入的实现、运行时版本和冻结配置，准备一次原生运行所需的候选和回调状态。此阶段只做预检和原生配置准备。
    /// 来源：L1、L2 装配方式；W、D、F 的原生准备与启动差异。
    pub(crate) fn prepare(
        kind: PlatformKind,
        session: Arc<Session<F>>,
    ) -> Result<Self, PlatformError>;

    /// 作用：检查该候选能否接受此目标，并说明哪一步首次尝试原生绑点；不探占用、不绑点。
    /// 来源：W 的独立设置挂载点、D 和 F 的合并挂载；纯检查是本项目约定。
    pub(crate) fn check_target(
        &self,
        target: &Path,
    ) -> Result<NativeBindPhase, PlatformError>;

    /// 作用：接收已检查目标；WinFsp 设置挂载点，Dokan/fuser 仅保存目标。
    /// 来源：W、D、F；将差异留在该 Adapter。
    pub(crate) fn bind(
        &mut self,
        target: &Path,
    ) -> Result<(), PlatformError>;

    /// 作用：启动已绑定的 Adapter，完成原生握手与请求入口装配；成功表示就绪。
    /// 来源：W 的 start、D 的 DokanCreateFileSystem、F 的 Session/INIT。
    pub(crate) fn start(
        &mut self,
    ) -> Result<(), PlatformError>;

    /// 作用：撤销未启动的绑定，或向运行中的原生后端发起停止请求；不等待线程退出。
    /// 来源：N1、W、D、F 的原生生命周期；控制请求与等待分开是本项目约定。
    pub(crate) fn request_stop(
        &mut self,
    ) -> Result<(), PlatformError>;

    /// 作用：在控制端等待原生退出与解绑，返回退出原因；不把原生退出当作请求已排空。
    /// 来源：N1、W、D、F；控制端负责把这个结果与 session 排空合并。
    pub(crate) fn wait_exit(
        &mut self,
    ) -> Result<NativeExit, PlatformError>;
}
~~~

| 阶段 | 调用约定 |
| --- | --- |
| 准备 | `Mount::new` 独占调用一次下游 `init` 并校验结果。`Mount` 随后持有共享的实现和冻结的 `Config`。候选准备前，`mount` 用这两份共享引用构造新的 `session`，应用请求的准入保持关闭。`prepare` 可查版本、派生原生参数、准备 WinFsp Host。 |
| 选型与绑点 | `mount` 根据构建、能力和目标选候选，Windows 先 WinFsp，Linux 只选 fuser。只在任何原生绑点/启动前，因明确不可用或不匹配而跳过候选。通过 `check_target` 先确定 `OnBind` 或 `OnStart`；在进入对应原生阶段前锁定该 `Mount` 的 `PlatformKind`。占用、权限错误或原生失败不触发回退。 |
| 启动 | WinFsp 启 dispatcher；Dokan、fuser 才将目标交给 OS。fuser 的原生 INIT 读取冻结配置，可收紧原生限制但不回写 `Config`，不替代下游 `init`。满足能力并可接请求才成功；不降档。 |
| 停止与回收 | 原生停止请求被接受不等于退出。等原生退出/解绑且本次 `session` 已排空，才释放旧会话。`Mount` 保留下游实现、冻结 `Config` 和锁定的 `PlatformKind`，用新的 `Session<F>` 按同一 kind 重新 `prepare`；不复用旧原生编号、请求状态或预算。清理未完成时保留原生所有权，不能重绑。Drop 不阻塞 join。 |

`PlatformError` 区分确定不可用/不匹配、阶段操作失败、清理尚未完成。原生诊断留在 Adapter；`mount` 按调用阶段转为公开的 `MountError`、`UnmountError` 或 `WaitError`。不能从失败本身推断无副作用或可换候选。需要线程内持有的原生实例（如借用 handler 的 Dokan 实例）留在所有者线程，控制对象仅持可驱动该实例的控制端。[三端阶段与 Windows 装载门槛][stages]

## 3. 回调进入 shim

1. **后端回调 → Adapter。** 从原生上下文取得受信证据、原生 open/lookup 引用和缓冲约束；转成已有下游接口所需的参数。回复所需编号和资源在有副作用的调用之前预留。
2. **Adapter → session → 下游。** 请求获准后持有在途令牌及所需对象引用，按 `Serial` 或 `Auto` 调用调用者提供的 `Filesystem`。目录扫描时，`session` 预留 `view_*` 额度并向下游传入 `ScanBudget`。Adapter 另用 `native_scan_*` 额度计费。预留跟随视图或原生暂存资源一起释放。不持原生表锁执行下游代码；不因路径相同重找已打开对象。原生句柄、回复和 token 不传给下游。
3. **下游结果 → Adapter → 后端。** Adapter 按原生合同消费相应回复或返回状态。发送不确定不重放有副作用的操作。Cleanup/Close、release/forget 由各端判定其资源释放；Windows 仅在原生删除信号确认时消费下游已批准的 `PreparedUnlink`。停机仍完成已接的请求及协议允许的清理，不把请求排空当作删除或持久化。

例如 fuser 读请求由 Adapter 将 `fh` 映射为下游打开句柄，借给 `Filesystem::read`；下游返回读取量，Adapter 再回 FUSE。WinFsp 改用 `FileContext` 和原生出参，仍调用同一个下游读接口。[原生映射与回译][callbacks] · [原生生命周期事件][lifetime]

## 4. 验证方式

- **私有控制 seam**：在挂载测试中替换候选控制端，仍走 `Mount` 的同一状态机；覆盖仅准备不绑点、选型锁定、失败后清理和重绑。不要模拟一套平行挂载流程。
- **公共 `Filesystem` seam**：用测试用的下游实现接收真实 Adapter 翻译后的请求，观察参数、错误及释放顺序。扫描验收分别检查下游视图和平台原生投影的额度，不连接私有存储；无驱动翻译通过不等于真挂载通过。
- **实际后端**：在对应环境通过 OS 发出同样的文件操作；另验 Windows 双候选产物在缺少未选 DLL 时仍可进入选型。具体用例见[三端验收][tests]。

### 来源

- **L1 / L2 / L3**：[LiteBox 平台能力与反向入口][l1]、[Runner 装配][l2]、[类比的适用范围][l3]。引用的是职责分工，非上游提供本项目的类型或时序。
- **N1**：[三端原生启动与请求生命周期][n1]。
- **W / D / F**：[WinFsp Host][w]、[Dokan mounter][d]、[fuser Session][f]；阶段、回退及错误保留等约定取自[本项目适配契约][stages]。

[l1]: ../research/litebox-north-south-shim-architecture.md#1-三层各对谁边界在哪里
[l2]: ../research/litebox-north-south-shim-architecture.md#2-runner-怎么选择和组装
[l3]: ../research/litebox-north-south-shim-architecture.md#5-对-ufs-shim-的启发类比不是设计建议书
[n1]: ../research/user-mode-filesystem-common-designs.md#1-共同骨架内核桥用户态派发与后端分离
[w]: https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/host/fshost.rs#L350-L451
[d]: https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan/src/file_system.rs#L193-L310
[f]: https://github.com/cberner/fuser/blob/c0420fc49d3f1ce09603beb127f392eb2726c2a1/src/session.rs#L364-L513
[stages]: filesystem-adapter-contracts.md#1-挂载与能力检查
[callbacks]: filesystem-adapter-contracts.md#2-身份权限和打开
[lifetime]: filesystem-adapter-contracts.md#3-终止事件删除许可及保活
[tests]: filesystem-adapter-contracts.md#7-按接口验收
