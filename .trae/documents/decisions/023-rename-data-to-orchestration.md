# 023 ledger-data 重命名为 ledger-orchestration

- 状态：已接受
- 日期：2026-11-28

## 背景

backlog 第 4 条实施过程中发现 write-back 编排逻辑横跨 `ledger-data`（底层编排）与 `ledger-tools`（控制面适配），界线模糊。逐层审计发现 `ledger-data` 的实际职责不是"数据访问"，而是"workspace 内多步骤流程协调"：

| 模块 | 行数 | 职责 |
| --- | --- | --- |
| write_back.rs | 692 | 状态机：dry-run → 审批 → second gate → execute → reconcile |
| extraction/ | 419+ | 半状态机：提取 → 落盘 |
| analysis/ | 989 | 状态机：注册 → 校验 → 评审 |
| query.rs | 277 | one-shot 查询 |
| preview.rs | 381 | 半状态机：预览 → 生成 |
| diff.rs | 268 | one-shot diff |

名称 `ledger-data` 暗示"数据存储/访问"，与实际"编排"职责错配。

## 候选方案

| 候选 | 内容 | 否决理由 |
| --- | --- | --- |
| write-back 独立成 crate | 拆分 write-back 状态机 | 否决：extraction/analysis/preview 同样是编排，单独拆 write-back 是头痛医头；其他环节也该独立则整个 ledger-data 都要拆，14 crate 已多 |
| 维持 `ledger-data` 不改名 | 只下沉 tools 越界逻辑 | 否决：名字错配不解决，后续读代码仍会误以为是数据访问层 |
| 重命名为 `ledger-pipeline` | 强调线性数据流 | 否决：write-back 有审批门/漂移检测/回滚分支，不是线性；pipeline 与 ledger-batch 语义近，易混淆 |

## 决策：重命名为 `ledger-orchestration`

`ledger-data` → `ledger-orchestration`。

### 命名理由

1. **语义贴合状态机特色**：orchestration 专指工作流协调（Temporal/Cadence 语义），精确命中 write-back 的审批门/漂移检测/reconcile。
2. **兄弟 crate 不混淆**：ledger-core（类型）、ledger-batch（parquet）、ledger-table（schema）、ledger-connector-*（外部系统）已覆盖"数据"各层，orchestration 正好填补"连接器之上的流程协调"空档。
3. **扩展性**：未来新工作流（backfill、rollback 流程）自然落入 orchestration；pipeline 暗示线性，分支门控流程会显得不搭。
4. **用户既有词汇**：画像中"编排"已是工作流常用概念。

### 归位：tools 越界逻辑下沉

`ledger-tools` 当前越界承接了部分编排逻辑（Blocked 分支 drifted_fields 计算、WriteBackRecord 落盘）。重命名同时把这些逻辑下沉到 `ledger-orchestration` 的 `execute_with_second_gate` 返回值内，tools 瘦身为输入解析 + Tool trait 适配。

## 影响

- **目录改名**：`crates/ledger-data/` → `crates/ledger-orchestration/`
- **Cargo.toml**：workspace.members + 所有依赖方 path 更新
- **use 路径**：`ledger_data::*` → `ledger_orchestration::*`（全 workspace sed）
- **历史文档**：`.trae/documents/reviews/*` 与 specs 内的 `ledger-data` 字样不改（时点快照原则）
- **write-back 编排归位**：`SecondGateOutcome::Blocked` 在 orchestration 内计算 drifted_fields；`WriteBackRecord` 落盘在 orchestration 内完成

## 跨宿主检验

- 改名不影响任何外部 wire 契约（protocol/connector-protocol 不动）
- 不影响前端 TS bindings（ledger-core 类型不动）
- sqlite/connector-host 不依赖 ledger-data，不受影响
