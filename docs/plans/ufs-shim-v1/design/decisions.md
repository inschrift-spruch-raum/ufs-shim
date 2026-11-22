# 实施门槛与处理路径

这些是需要跑出证据的工程条件，不是新增范围或需逐项征求批准的选择。身份权限必须使用受控测试机和测试账号，不用用户数据路径。

## G1 · 固定版本、工具链和真挂载环境

- **已核对：**[Rust 清册](<../../../research/rust-userspace-filesystem-api-inventory.md#0-基线与范围>)中的 Dokan 和 fuser 发布包与快照不同。计划期间只确认本机 `cargo/rustc 1.100.0` 可执行、存在 WinFsp Launcher 服务；没证明编译链接、内核 ABI、Dokan 或 Linux FUSE 可用。
- **实施选择：**在各 Adapter 固定清册快照和其对应 sys/native 版本，最小化依赖 feature；包装差异在 Adapter 内处理。不得仅凭同版本号换 crate，也不能靠公共 API 绕过固定版缺口。先验证 Windows x86_64 MSVC 与 Linux x86_64 GNU 的基本组合；其他目标按上游限制明确记录，不用一个未测 target 代表整个平台。
- **怎么证实：**[WP03](<../tasks/03-fuser.md>)在 Linux 验证目标、`/dev/fuse` 和可用挂载权限/帮助程序；[WP04](<../tasks/04-winfsp.md>)、[WP05](<../tasks/05-dokan.md>)分别记录 SDK/链接器、实际 DLL/驱动版本及真挂载。安装或系统配置是实施期的环境准备，当前未执行。没有对应主机时可继续无驱动验证，但该端挂载门槛不算通过。

## G2 · 双候选最终进程的装载隔离

- **已核对：**[WinFsp 构建辅助](https://github.com/SnowflakePowered/winfsp-rs/blob/0cdd86a6f1ecd38c89da6ccf3fe2fc3312e11d8f/winfsp/src/build.rs#L20-L56)提供 delay-load 配置，[Dokan 构建脚本](https://github.com/dokan-dev/dokan-rust/blob/ce2ec8565591d21ed5b58f8233e9d81a730823ad/dokan-sys/build.rs#L132-L151)链接导入库。两者都不能单独证明下游可执行文件在缺 DLL 时仍能进入 `Mount::new`。
- **实施选择：**用独立下游进程先验证固定包装的延迟加载能否透过库边界，且误差能回成候选不可用。不能做到的一端用私有运行时绑定或已有包装的最小链接适配；仅在确实必须独立链接时隔离到私有构建单元。限定可信的 DLL 来源、核对 ABI/版本，原生线程和句柄退出前保活模块。不得要求下游手写链接脚本、放置占位 DLL 或先装两套驱动。
- **怎么证实：**[WP06](<../tasks/06-windows-dual.md>)在 WinFsp-only、Dokan-only、双装、均无和版本不匹配环境运行**同一**双候选下游产物，记录进程启动、选型、原生首动作、退出及终点。导入表仅为诊断，实际启动矩阵才是验收。单候选成功不能抵消该门槛。

## G3 · 私有挂载下真实可用而非一律拒绝

- **风险：**WinFsp 的探查不是打开授权；[DokanOpenRequestorToken 的原生声明](https://github.com/dokan-dev/dokany/blob/49ae5ed3628806878408995916d772b60241e083/dokan/dokan.h#L985-L996)要求在 `ZwCreateFile` 中调用，不能回头在任意路径回调取 token；fuser 可缺请求身份。对需要授权的路径一律拒绝虽不放行，也不能满足合法所有者的 v1 主路。
- **怎么证实：**[WP03](<../tasks/03-fuser.md>)、[WP04](<../tasks/04-winfsp.md>)、[WP05](<../tasks/05-dokan.md>)各用真实所有者与不授权的第二主体跑查询、打开、枚举、变更、清理；记录每一类授权证据来自原生检查、可信 token 或已经确认且绑定到对象的打开，而非 PID 或服务账号。先对 Windows 的安全查询、Create 取证与后续 Context 覆盖做窄验证，再批量接回调。卷级管理按原生契约单独核对，不把管理请求当作访问文件数据的许可。[现有授权合同](<../../../design/filesystem-adapter-contracts.md#授权证据不能跨端伪造>)
- **不通过时：**维持拒绝，优先改为从正确可用的原生途径取得证据或补齐 Context 的授权保活，保持原有权限档；若固定基线对必需路径无法提供可信证据，标明受影响后端和调用，保留任务为未完成。不把权限放宽、永远拒绝或自动降成 RO 称作修复。

## G4 · 稳定同步是下游能力，仍须验证成功与拒绝

- 可移植测试下游默认用易失夹具验证 `AllowVolatile`，并验证缺实现作用域的 `RequireStable` 被拒。整体验收还需给每端接上确能覆盖其屏障范围的下游。优先用临时同步夹具：用预先建立、独立于挂载卷的本地持久文件记录被同步范围的逻辑数据、名称及元数据；在返回 `Stable` 前执行真实文件同步（数据档仍覆盖重读所需元数据），避免在屏障内新增一个未同步的宿主目录项。记录范围、调用点、失败传播以及卸载后离线重新打开的结果。也可复用满足设计的已知下游；不把内存桩返回 `Stable` 当成正向证据。
- [WP07](<../tasks/07-delivery.md>)记录各端实际触发的文件/目录/卷范围和有效介质条件。若某作用域不能兑现，在握手前/阶段明确拒绝，排查到正确作用域路径后再完成正向验收。正常卸载或重启后偶然还能读到数据都不代替屏障证据；不承诺脱离下游和介质的断电性质。[现有同步合同](<../../../design/filesystem-downstream-interface.md#filesystem-trait>)

返回[路线图](<../README.md>) · [验证矩阵](<../acceptance.md>)
