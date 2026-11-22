# WP05 · Windows Dokan

**前置：**[WP02](<02-mount-session.md>)。**覆盖：**R02、R03、R04、R05、R06、R07、R08、R09、R10、R11。

**产出：**Dokan 单候选产物兑现完整 v1，在真实 Driver 上支持合法所有者操作、拒绝越权，保留 Dokan 特有的返回与晚到 I/O。

## 施工顺序

1. 在 `src/platform/dokan/` 接固定[清册中的 Dokan 2.3.0 包装与 sys 基线](<../../../research/rust-userspace-filesystem-api-inventory.md#0-基线与范围>)，不混用旧 `delete_on_close`。引入依赖时检查导入库到最终二进制的绑定方式，为 [WP06](<06-windows-dual.md>)留证。配置投影校验字段、CASE_SENSITIVE、WRITE_PROTECT；`bind` 只记录目标。持有借用实例的原生线程负责实际 mount、停止和结束后 Drop；全进程 init 引用按实例生命周期计数，最后退出后才 shutdown。不得在回调线程释放持实例的控制所有权。[启动和停止](<../../../design/filesystem-adapter-contracts.md#1-挂载与能力检查>)
2. 在接完整回调前验证 [G3](<../design/decisions.md#g3--私有挂载下真实可用而非一律拒绝>)。仅在 `ZwCreateFile` 获取请求者 token 并执行 AccessCheck；已授权证据固着于对象/打开，缺凭据不得借服务身份。把 DesiredAccess 与 ShareAccess 分开交下游，测试下游执行双向读/写/删除共享。核对只拿路径或 Context 缺失的回调，合法路径须有可验证授权，不能临时重开已有数据句柄或放宽权限。
3. 实现 5 种 OpenMode、实际 Created/旧对象与 `new_file_created`；固定桥的 collision 状态可能携带成功 Context，不重复报告为创建失败；真实冲突不生成 Context。拒绝 SUPERSEDE。完成属性、时间哨兵、位置读写（先解追加/受约束标志再转换有符号 offset）、卷容量与 flush；同步不释放数据句柄。FindFiles 从稳定视图逐页填充，只按原生文档采用 pattern fallback，预算/填充失败不回完整成功。[操作对照](<../../../design/filesystem-adapter-contracts.md#打开更新与-io-对照>) · [目录投影](<../../../design/filesystem-adapter-contracts.md#4-把同一个目录视图投影到不同协议>)
4. 实现 `delete_file/delete_directory` 与 `delete_pending()`、打开随附的预留、撤销与 void Cleanup；保活到 `close_file`/在途归零，覆盖 Dokan 会直接 Drop 复用旧 Context。NoCache 不等于 paging。仅当 [WP04](<04-winfsp.md>) 和本端的共性已有验证时，才抽取私有票据规则，触发、原生错误及所有权仍分别留在 Adapter。[删除契约](<../../../design/filesystem-adapter-contracts.md#3-终止事件删除许可及保活>)

## 局部验收

- 在单候选真挂载中复用主路和权限场景；建立回调证据串：合法 token/打开与未授权第二主体、真实冲突 vs 条件打开成功、共享拒绝无截断、预留撤销、被授权的 late paging write 再 Close、Context 复用不发布删除、原生 wait/卸载和过程级 init/shutdown。
- 缺 token/非法授权证据、过晚/超时、关闭顺序或填充失败用临时验证。不用正向 happy path 掩盖合法所有者在 required callback 上被永久拒绝。
- **常驻：**复用统一公开真挂载成功路径；独有成功翻译只在有[共享预算](<../README.md#测试边界>)且无上层重复时保留。对应 [A02、A03、A05–A11](<../acceptance.md#需求覆盖>)。

**交接给 [WP06](<06-windows-dual.md>)：**两个可独立构建的 Windows Adapter、在实机通过的基线版本和实际装载/授权证据。
