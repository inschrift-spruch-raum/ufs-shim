# WP04 · Windows WinFsp

**前置：**[WP02](<02-mount-session.md>)。**覆盖：**R02、R03、R04、R05、R06、R07、R08、R09、R10、R11。

**产出：**WinFsp 单候选产物兑现同一公开接口，在实际 Driver 上证明绑点、启动、授权与删除回调时序。

## 施工顺序

1. 在 `src/platform/winfsp/` 接固定 WinFsp/winfsp-sys、对应 SDK/DLL/驱动；在引入依赖时检查最终二进制的装载路径，给 [WP06](<06-windows-dual.md>)留证。使用普通同步 Host、UserContext2 每次打开；先做[投影](<../../../design/filesystem-adapter-contracts.md#配置投影>)和 bind/start/stop。`FileSystemHost::mount(point)` 只绑点，`start` 后才就绪。关闭 dispatcher、原生挂载和等待分别处理；失败、解绑未启动、异常终止与重复状态不残留挂载点。检查卷几何、UTF-16 长度、精确名称、RO 以及不可启用的特性。
2. 先实证 [G3](<../design/decisions.md#g3--私有挂载下真实可用而非一律拒绝>)：按名称和按句柄填同一受限自相对 SD、支持长度探测；只用 FSD 的 GrantedAccess 与 share 证据，不伪造 ShareAccess、不把安全探查当打开。把 Create/Open/Overwrite、路径与句柄 inspect/rename、时间和属性更新、分配、空间、read/write 与文件/卷 flush 映射接齐；Append 与 constrained 分开译入，下游同次提交属性回填 FileInfo。禁用超出设计的 ACL、POSIX unlink/rename、next-offset 和省略 Cleanup 通知。[WinFsp 授权/操作](<../../../design/filesystem-adapter-contracts.md#2-身份权限和打开>)
3. 实现 `set_delete` 审批/撤销、初始 delete-on-close 与 Cleanup 原生删除标志。按 `(LinkId, NodeId)` 保留已批准意图，不靠旧路径定位；复用同一批准不重复发布、其他打开要独立授权。WinFsp 的 Open/Overwrite 分段失败不留下有效删除意图或半截断。清理只释放前台许可，关闭/在途耗尽后才释放数据打开；无批准收到删除信号记契约错误，不补删。相同规则在 WP05 证实之后才抽取。[删除与保活](<../../../design/filesystem-adapter-contracts.md#3-终止事件删除许可及保活>)
4. 实现同一视图的文件名 marker，按 UTF-8 精确顺序定位 marker 后条目（允许合法但不再存在的 marker）；使用原生填充助手与已验证的默认过滤，满载不前移，排完才写 EOF。按选定[缓存档](<../../../design/filesystem-adapter-contracts.md#6-缓存与-v1-不做的映射>)验证启用的 I/O，不假设所有档都提供 mmap。[目录与缓存](<../../../design/filesystem-adapter-contracts.md#4-把同一个目录视图投影到不同协议>)

## 局部验收

- 在单候选下借 OS 场景验证：绑定未启动无下游应用 I/O，解绑不留盘符/目录，启动后成功 RO/RW，合法所有者和无权主体分别得到匹配结果。覆盖安全探查长度、RO 门控、NTSTATUS 的 EOF/文件大小语义、同一挂载上的文件和卷刷新。
- 用真实请求或临时翻译复现覆盖失败、两次删除检查/撤销、删除待决时同名打开和不可修改的绑定、Cleanup 后有效 I/O 与最终 Close、分页/marker 以及至少一次同对象重绑。
- **常驻：**复用统一公开真挂载成功路径；独有投影的成功路径只有不重复且满足[预算](<../README.md#测试边界>)时保留。对应 [A02、A03、A05–A11](<../acceptance.md#需求覆盖>)。

**交接给 [WP05](<05-dokan.md>)：**WinFsp 单候选验证、真实事件/票据轨迹、能够在双候选阶段查证的链接与加载信息。
