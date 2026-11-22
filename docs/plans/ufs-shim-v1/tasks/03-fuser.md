# WP03 · Linux fuser

**前置：**[WP02](<02-mount-session.md>)。**覆盖：**R02、R03、R04、R05、R06、R07、R08、R09、R10、R11。

**产出：**Linux `platform-fuser` 接入完整 v1，不以只读列表或编译样例结案。用相同测试下游完成 Linux 真挂载和重绑。

## 施工顺序

1. 在 `src/platform/fuser/` 固定[清册快照](<../../../research/rust-userspace-filesystem-api-inventory.md#0-基线与范围>)；核对 [G1](<../design/decisions.md#g1--固定版本工具链和真挂载环境>) 的 Linux 环境。只记录目标的 `bind` 不调用 OS。`mount` 启动 `Session` 和后台请求循环，原生 INIT 从冻结配置派生受检 `max_write`、适用的 ABI 与旗标；不再次调下游，不放宽限制。启动失败/握手拒绝时撤销挂载，退出合并原生和请求资源。[挂载与投影](<../../../design/filesystem-adapter-contracts.md#1-挂载与能力检查>)
2. 实现 Owner + `DefaultPermissions` 私有档、真实 mode/uid/gid、只处理一次 umask、父目录权限与未知身份拒绝。把根映射为 1，分别维护 inode/lookup、打开 fh、目录视图和在途保活。正 entry/create 先预算后发布，release 不做 forget，forget 和 batch 只减 lookup；未送达不确定保守保留到协议释放或退出。
3. 按[打开与 I/O 对照](<../../../design/filesystem-adapter-contracts.md#打开更新与-io-对照>)映射 `lookup/getattr/open/opendir/create/mkdir/mknod/unlink/rmdir/rename/setattr`。不重做内核走属性路径的截断；只允许普通 mknod、普通改名与 NOREPLACE。位置读写、非 writeback 的原子追加、属性/容量、重复 flush 与 fsync/fsyncdir 都走下游接口，回译正 errno 及已初始化前缀。保持选定 write-through/TTL 档，不开有副作用的默认能力位。
4. 目录用每 fh 的稳定视图及其 cookie，补 `.` / `..`，普通枚举不加 lookup；先预算、在记录真的装入时推进，空但未完不能成功。未协商的 readdirplus 不产生正 plus 回复。禁止用页缓存、送达判断或原生释放替代下游事务或同步。[目录合同](<../../../design/filesystem-adapter-contracts.md#4-把同一个目录视图投影到不同协议>)

## 局部验收

- 在无驱动翻译中核对：原生 INIT 写下限不合时拒绝且不回写，RO 和 statfs 换算准确；lookup、release/forget 交错、重复 flush、回复不确定、fh 世代和满 buffer 后续读有可观测证据。
- 在 Linux 上以合法所有者对同一夹具挂载 RW、完成普通文件/目录/追加/脱链/改名/目录分页/属性/刷盘主路，再挂 RO 验证禁止变更。第二主体无访问权；记录 cache 配置、实际请求入口、关闭后挂载点/会话回收。所有挂载用隔离路径，遵循[Linux 集成与安全用例](<../acceptance.md#三端真挂载矩阵>)。
- **常驻：**与另外两端共享一条公开真挂载成功用例；若仍有预算且不重复，保留一条成功配置/翻译。边界和故障用直接/临时验证。对应 [A02、A05–A11](<../acceptance.md#需求覆盖>)。

**交接给 [WP04](<04-winfsp.md>)：**完整 Linux 证据、可复用下游与 OS 场景，不为 Windows 模拟已通过原生验证。
