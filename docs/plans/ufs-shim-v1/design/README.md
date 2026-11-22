# 设计索引

技术合同由现有设计维护。这里把四份设计接到工作顺序，不维护另一套签名、类型或平台规则。

| 阅读顺序 | 问题 | 权威资料 / 实施补充 | 主要读者 |
| --- | --- | --- | --- |
| 1 | 下游实现和调用者分别负责什么？ | [下游接口及配置](<../../../design/filesystem-downstream-interface.md>)：公开类型、可编辑时序、合同与错误。 | WP01–WP07 |
| 2 | 代码与所有权落在哪；如何防止把 shim 做成文件系统？ | [代码排布](<../../../design/code-layout.md>)；[实施边界](<architecture.md>)只给代码落地、测试 seam 和依赖约束。 | WP01、WP02、WP07 |
| 3 | 选型、原生控制与回调进入的边界是什么？ | [平台后端控制](<../../../design/filesystem-backend-interface.md>)：等待、阶段错误、新会话和回调派发。 | WP02–WP06 |
| 4 | 每端如何实现并证明该合同？ | [原生适配契约](<../../../design/filesystem-adapter-contracts.md>)、[固定版本清册](<../../../research/rust-userspace-filesystem-api-inventory.md#0-基线与范围>)；[平台门槛](<decisions.md>)规定需要实证的装载、权限、稳定同步与目标机条件。 | WP03–WP07 |

[共性调研](<../../../research/user-mode-filesystem-common-designs.md>)与 [LiteBox 调研](<../../../research/litebox-north-south-shim-architecture.md>)用于追溯选择；实施不重新研究全量回调，只针对需要核验的原生行为查固定源码。

**未另建的主题。** 沿用 [Filesystem、平台后端与 Shim 的定义](<../../../design/filesystem-backend-interface.md#1-两个方向>)，计划不新造或改变术语；仓库无须新增全局词汇表。流程及契约分别由[公开时序](<../../../design/filesystem-downstream-interface.md#1-api-树与流程图>)和[原生映射](<../../../design/filesystem-adapter-contracts.md>)拥有，不复制为 `flows.md` 或 `contracts.md`。Shim 不拥有磁盘格式、持久对象或迁移，也无 GUI，故不建数据、迁移或 UI 设计。

返回[路线图](<../README.md>) · [整体验收](<../acceptance.md>)
