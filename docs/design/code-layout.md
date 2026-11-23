# ufs-shim 代码排布

> 排布提案，不改接口、不创建源码骨架。沿用现有单库包：下游实现 `Filesystem`，同一个 `Mount<F>` 选择并控制 WinFsp、Dokan 或 fuser 平台后端。Shim 不实现文件系统或提供存储接口。

## 1. 目录

下面是计划落点，按实现进度建文件。`platform` 是接入这三个后端的私有模块；下游从 `ufs` 根导入，不直接访问 `platform`。

**`mod.rs` 只声明子模块和重导出，允许模块文档及相关 `cfg` 属性。** 不写函数、类型、trait、常量、`impl` 或测试用例。此规则也适用于 `tests/mod.rs` 和 `tests/support/mod.rs`。

~~~text
src/
├── lib.rs                  声明模块，显式重导出已设计的公共接口
├── config.rs               VolumeOptions、Config、几何、能力、限额；通用校验
├── filesystem/
│   ├── mod.rs              声明、重导出
│   ├── contract.rs         Filesystem trait
│   ├── address.rs          Name、NodeId、LinkId、名称与对象寻址
│   ├── context.rs          RequestContext、受信证据的内部构造
│   ├── open.rs             打开请求/结果、ClientLease、PreparedUnlink
│   ├── namespace.rs        创建、解名、改名的数据类型
│   ├── metadata.rs         属性、尺寸、时间、容量的数据类型
│   ├── io.rs               定位读写和同步的数据类型
│   ├── directory.rs        扫描额度、视图、条目、页和 DirCursor
│   └── error.rs            FsError、FsResult；不含 NTSTATUS 或 errno
├── mount/
│   ├── mod.rs              声明、重导出
│   ├── lifecycle.rs        Mount<F>、挂载操作与阶段错误
│   ├── state.rs            私有状态转换；跟踪选择及清理是否完成
│   ├── select.rs           候选筛选、顺序、回退条件与失败原因
│   └── tests.rs            测试：协商、状态转换和候选回退
├── session/
│   ├── mod.rs              声明、重导出
│   ├── dispatch.rs         每挂载共享的请求准入、Serial、预算和排空
│   └── tests.rs            测试：串行、预算和排空
└── platform/
    ├── mod.rs              声明、重导出
    ├── control.rs          编入候选、原生所有者的私有分派
    ├── winfsp/
    │   ├── mod.rs          声明、重导出
    │   ├── winfsp.rs       WinFsp 生命周期、FileContext、投影和回调
    │   └── tests.rs        测试：WinFsp 配置投影、绑点和 Cleanup
    ├── dokan/
    │   ├── mod.rs          声明、重导出
    │   ├── dokan.rs        Dokan 生命周期、Context、请求者校验和回调
    │   └── tests.rs        测试：Dokan 打开结果与 Cleanup 后 I/O
    └── fuser/
        ├── mod.rs          声明、重导出
        ├── fuser.rs        FUSE INIT、inode/lookup、fh、cookie 和 Reply
        └── tests.rs        测试：FUSE INIT、引用计数和目录续读

tests/                      仓库根目录：Cargo 集成测试
├── public_contract.rs      用 ufs::... 验证公开接口，无需驱动
├── native_mount.rs         用 ufs::... 和 OS 文件操作测试真实挂载
└── support/
    ├── mod.rs              声明、重导出
    ├── fixtures.rs         集成测试用的最小 Filesystem
    └── scenarios.rs        共享挂载测试场景
~~~

- 各 Adapter 的实现放在 `platform/<name>/<name>.rs`，与 `mod.rs`、`tests.rs` 同目录。需要拆分时，只拆本平台已存在的职责。WinFsp 与 Dokan 确有相同规则时，可把删除票据的合并、撤销和去重放进私有 `platform/windows_delete.rs`；各自仍负责识别触发事件，不加 Windows Adapter trait。
- 按下面的职责放置类型和错误，不建杂项 `common.rs` 或驱动类型的公共别名。

## 2. 模块职责与依赖

### 顶层模块职责

| Module | 作用 |
| --- | --- |
| `config` | 定义调用方要求与协商后的配置，校验通用几何、能力和限额。不处理任何原生参数。 |
| `filesystem` | 定义公共 `Filesystem` 契约：调用方可以请求哪些操作、输入输出是什么、实现必须保证什么。不提供文件系统实现。 |
| `mount` | 管一个 `Mount` 的生命周期：执行一次下游初始化，决定平台选型与回退，编排绑点、启动、停止和清理。不处理运行中的文件请求。 |
| `session` | 管一次挂载运行中的请求准入、串行派发、资源预算和排空。不解释原生协议，也不决定文件操作语义。 |
| `platform` | 接入 WinFsp、Dokan 和 fuser 后端。执行原生挂载操作、持有原生状态，将后端回调转成 `Filesystem` 请求，并回译结果。不决定选型与回退。 |

**请求路径：** OS → WinFsp / Dokan / fuser → `platform` → `session` → 下游 `Filesystem`。名称解析、对象和数据由下游实现负责。

### 依赖方向

箭头表示源码依赖，不是调用时序。

~~~text
mount       ─► platform, session, filesystem, config
platform    ─► session, filesystem, config
session     ─► filesystem, config
filesystem  ─► config
下游实现    ─► ufs::Filesystem 和相关公开类型
~~~

公共 seam 是 `Filesystem`；`mount` 与 `platform` 之间的私有 seam 是原生生命周期控制。原生侧用实际编入的 Adapter 组成私有枚举，不定义一份复制三端回调表的 trait。需要独立线程持有的实例（如借用 handler 的 Dokan 实例）留在原线程；枚举只持控制端。分派返回私有阶段结果，由 `mount` 按公开方法分别映射为 `MountError`、`UnmountError` 或 `WaitError`，不反向依赖 `mount`。

**删除检验：**删掉 `mount`，回退和失败后重绑的规则会散入每个平台；删掉 `session`，准入与排空会在三端重复。两者分别提供控制端与请求端的 Leverage，让规则有明确的 Locality；不为一次无规则转发再拆 Module。

### 装配路径

1. **new**（`mount`）：独占实现，调用且只调用一次 `Filesystem::init`；通用校验后，`Mount` 持有共享的实现和冻结的 `Config`，再筛候选。每次准备候选，先用两份共享引用创建新 `session`，应用请求的准入保持关闭。
2. **bind**（`mount::select` → Adapter）：根据 OS、编入候选和目标筛选。Windows 优先 WinFsp，Linux 只有 fuser；回退只发生在识别出不可用或不匹配、且尚未尝试原生绑点/启动时。首次原生尝试前锁定该 `Mount` 的 `PlatformKind`，之后即使失败也不换候选。WinFsp 此处可标出系统挂载点，另外两端通常只记录目标。
3. **mount / 请求**（Adapter → `session` → `Filesystem`）：选中 Adapter 使用准备阶段创建的 `session` 投影配置并启动。本次实例有自己的请求准入和计数，共享同一个实现及已冻结的 `Config`；重绑不带回旧计数、原生 Context 或 fh。fuser 的原生 INIT 只读冻结值，不能重调下游 init。回调保留原生映射与回复；通过共享准入进入下游并由同一 Adapter 回译。目录视图预算与原生投影预算分开计费；不持原生表锁调用下游。`Serial` 由 `session` 约束下游应用请求，不把清理与回调放进同一把长锁。
4. **unmount / wait**（控制端与 Adapter）：先按原生协议请求停止，再等待原生退出及在途引用排空。旧 `session` 排空且清理完成后，`Mount` 保留实现、冻结 `Config` 及已锁定的 `PlatformKind`。重绑时以同一后端种类和新 `session` 重新 `prepare`。清理未完成时控制端仍持有原生所有者，不能重绑。Drop 不阻塞 join；交给原生所有者/管理线程完成延迟清理。

详细依据：[下游配置协商](filesystem-downstream-interface.md#init-协商)、[同一对象的挂载状态](filesystem-downstream-interface.md#3-下游调用挂载主路)、[三端候选回退](filesystem-adapter-contracts.md#1-挂载与能力检查)、[平台后端控制接口](filesystem-backend-interface.md#2-私有控制接口)。

## 3. 命名空间与 Cargo

- [Cargo 包名](../../Cargo.toml#L1-L3)继续用 `ufs-shim`；实现时设 `[lib] name = "ufs"`，下游用 `ufs::{Mount, Filesystem, VolumeOptions}`，不加 `src/ufs/` 或 `ufs::ufs`。
- 先保留单库包，不拆 workspace。建议用可叠加的 `platform-winfsp`、`platform-dokan`、`platform-fuser` feature，分别结合 Windows 或 Linux target 依赖。feature 只决定**有没有编进来**，不是下游选框架的参数。无 native feature 时仍编译可移植部分并运行无驱动测试；生产路径没有候选时在 `new` 阶段按 `MountError` 报告。默认编入哪些能力留到对应产物可验证后再定。
- 原生类型、FFI 与针对固定版本的兼容集中在对应 Adapter。Windows 双候选有一项单独的发布门槛：最终宿主程序只安装 WinFsp 或只安装 Dokan 时，缺少另一套 DLL 不得令进程在选型前退出。先独立构建每个 Adapter，再验证延迟装载或链接隔离；不能仅凭 feature 或库的构建辅助承诺自动回退。若必须独立链接才考虑最小的内部 crate 拆分，不提前拆公共接口。

## 4. 测试放在哪里

**库内模块测试只有两种形式，同一模块二选一：**

~~~text
单文件：module/              多文件：module/
├── mod.rs                   ├── mod.rs
└── tests.rs                 └── tests/
                                 ├── mod.rs
                                 ├── cases.rs
                                 └── fixtures.rs
~~~

`tests.rs` 或 `tests/` 必须与被测模块的 `mod.rs` 同目录，由被测模块通过 `#[cfg(test)] mod tests;` 引入。需要独立测试的单文件子模块改用 `<module>/mod.rs`。多文件示例中的 `fixtures.rs` 可按复用需要添加。

仓库根目录的 `tests/` 是 Cargo 集成测试，不归属某个源码模块，只使用 `ufs` 的公开接口。`tests/support/fixtures.rs` 提供最小 `Filesystem`，`tests/support/scenarios.rs` 复用挂载后的 OS 文件操作。夹具是测试用的下游实现，不是库内置卷。提案阶段的常驻套件只保留代表性成功路径。完整验收中的失败、边界及故障注入可用临时测试验证。

| 文件 | 从哪个接口进 | 常驻代表性成功路径 | 完整验收目标 |
| --- | --- | --- | --- |
| `src/mount/tests.rs` | 向私有装配入口注入测试候选，走 `Mount` 的同一协商和状态机 | 一次 `init`、配置收紧、成功 `new → bind → mount → unmount → wait`。 | 绑点/启动失败阶段、候选回退时点、排空前拒绝重绑；测试候选不增加公共入口。 |
| `src/session/tests.rs` | 多路经同一请求准入进入一个记录并发的实现 | 两个并发发起的请求均成功，在 `Filesystem` 内的执行不重叠。 | `Serial` 不重叠、有效预算、关接入后新请求被拒及旧请求可排完。 |
| `src/platform/{winfsp,dokan,fuser}/tests.rs` | 在适用 target/feature 上执行配置投影和翻译，替换下游 `Filesystem`；不启动驱动 | 每个平台一条成功配置投影和请求回译路径。 | WinFsp 的 bind/启动阶段区别、Dokan collision 与 Cleanup 后 I/O、fuser lookup/fh/目录缓冲；仍须满足对应 target 的构建和装载条件。 |
| `tests/public_contract.rs` | 从 `ufs` 导入公开类型和入口 | 公开接口可从另一个 crate 使用。 | 不启动原生会话，并覆盖公开类型的最小构造路径。 |
| `tests/native_mount.rs` | 从 `ufs` 挂载，再用 OS 文件操作验证 | 在适用平台完成一次真实挂载和基本读写。 | 按平台显式运行；Windows 通过隔离环境覆盖 WinFsp 优先、Dokan 回退，不给下游加候选选择器。 |

实施顺序：**公共契约与无驱动状态测试 → fuser 原生链 → WinFsp / Dokan 各自接入 → Windows 双候选与三端真挂载验收**。共享代码以能验证的契约为准，测试不依赖模块私有字段或锁实现。[平台后端测试](filesystem-backend-interface.md#4-验证方式) · [三端验收表](filesystem-adapter-contracts.md#7-按接口验收)
