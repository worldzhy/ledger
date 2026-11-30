# Round11 专家评审报告

- **日期**：2026-11-30 19:00 CST
- **评审人**：TRAE（主会话）+ 3 个并行对抗代理
- **锚点**：branch=`dev`，HEAD=`b608f02`，工作树干净
- **评审范围**：`4862e25..HEAD` 共 7 个修复 commit（Round10 全部 findings 的修复落地复核）

## 1. 锚点

| 字段 | 值 |
|------|-----|
| branch | `dev`（非 main） |
| HEAD | `b608f02` |
| 工作树 | 干净（`git status --short` 零输出） |
| 开始时间 | 2026-11-30 18:50 CST |
| 结束时间 | 2026-11-30 19:10 CST |
| 并行会话 | 无 |

## 2. 范围与方法

- **scope**：`workspace`（Round10 修复面：parquet 统一存储、deliver 控制面、前端状态机、契约同步）
- **排除范围**：connector-runtime 内部 SQL 引擎、前端 UI 样式、OAuth 流程（本轮无改动）
- **并行路数**：3 个对抗代理
  - Agent-1：parquet 路径统一 + blob 删除引用计数（R10-02/03/04/05/06）
  - Agent-2：deliver pending 持久化全链路（R10-01/07/08/11/12）
  - Agent-3：契约同步 + bindings 完整性（R10-09/10）
- **主会话**：机械取证（§2）+ 对 Agent 提出的 P1 候选独立复核（§5 铁律）
- **不变量复核原则**：禁止用"补丁在不在"判定已修，全部按不变量（diff/query/analysis 写路径走哪条路径、execute 读哪个 pending）验证

## 3. 结论摘要

| 维度 | 评分 | 说明 |
|------|------|------|
| 安全 | N/A | 无认证/授权域改动 |
| 架构 | B+ | parquet 路径已真正统一，R10-02 根因消除 |
| 契约 | A- | ts-rs default 注解补齐，bindings 三侧 64=64=64 |
| 测试 | B+ | 11/11 前端绿 + 15/15 Rust parquet 域绿；fail-closed 兜底覆盖 persist 失败 |
| 门禁 | A | build warning 清零，check-generated.mjs 通过 |
| 治理 | A | Round10 全部 12 条 findings 逐条复核，2 条 P1 残留 |

**核心结论**：Round10 的 P0 两项（R10-01/02）修复质量经对抗复核确认落地。但发现 **2 条 P1 级残留断裂**：
1. `delete_extraction`（用户主动删 batch）未做 diff/query/analysis 跨类型引用检查，与 `prune_extractions` 的防护口径不一致。
2. 前端 persist 为 fire-and-forget，失败被静默吞掉，依赖 Rust 端第二道门兜底——非 fail-closed。

## 4. P0

无。

## 5. P1（按域分组）

### parquet 域

#### R11-01：`delete_extraction` 未做跨类型引用检查（R10-03 修复不完整）
- **严重度**：P1（真实 bug + 数据丢失风险路径）
- **暴露面**：live（审批卡已渲染，用户可在 UI 删 batch）
- **可达性**：任意登录用户（桌面端）
- **证据**：
  - [listing.rs:89-133](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L89-L133) `delete_extraction` 只做 extraction 表内同 hash 引用计数（124 行 `count_by_file_hash - 1`），**未**调用 `referenced_by_diff / referenced_by_query / referenced_by_analysis`
  - 同文件 [listing.rs:191-193](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L191-L193) `prune_extractions` 却做了三层引用检查——**同一不变量两份实现，谓词不一致**（§12.5 模式）
  - doc 注释 [listing.rs:86](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L86) 自称"no diff record references"与实现不符
  - [data.rs:165](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L165) `data_delete_batch` 直接调 `dataset::delete_extraction`，未先调 `ensure_not_referenced`
  - `ensure_not_referenced`（[dataset/mod.rs:102](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/dataset/mod.rs#L102)）全仓 grep = 4 处全是定义，**零调用方**
- **复现路径**：用户在 diff 还引用 extraction batch 时通过 UI 删 batch → blob 被删 → 之后 diff/query/analysis 读 input 时全部 `NotFound`
- **修复方向**：在 `delete_extraction` 内部或 `data_delete_batch` 入口加 `referenced_by_diff/query/analysis` 三层检查，与 `prune_extractions` 口径一致

### deliver 域

#### R11-02：persist fire-and-forget 失败被静默吞掉
- **严重度**：P1（契约破坏 + 依赖兜底而非 fail-closed）
- **暴露面**：live（审批卡已渲染）
- **可达性**：任意登录用户（桌面端）
- **证据**：
  - [deliver-approval-section.tsx:210-212](file:///Users/worldzhy/src/ledger/src/features/conversation/deliver-approval-section.tsx#L210-L212) `api.dataDeliverApprove(...).catch(() => undefined)` 失败被静默吞掉
  - 注释自称"second gate 会 catch"，但 execute 路径 [deliver.rs:291-297](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/business/orchestration/deliver.rs#L291-L297) 若读不到新 pending，会落到 agent 第一个 dry-run 时写入的旧快照（旧 plan + 旧 N）
  - execute 用旧 plan 重跑 M 与旧 N 比对——因同源，M==N 放行，**漂移不可见**
- **复现路径**：用户编辑 plan → rerun 得 stable 绿 → 点批准瞬间 `data_deliver_approve` 落盘失败（磁盘/锁冲突）→ UI 亮绿放行 → execute 用旧 draft 执行
- **修复方向**：persist 失败时把 preview 打回 `stale` 或显示错误，禁止静默放行；或改为批准时同步 persist（非 rerun 后 fire-and-forget）

## 6. P2（按主题归并）

### 代码质量

#### R11-P2-01：`listing.rs:120` unused variable warning
- [listing.rs:120](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L120) `extraction_id` 绑定后未使用，编译器 warning。低优先。

### 前端状态机边缘

#### R11-P2-02：首跑 stable 即 persist 的竞态窗口
- 用户在"批准"前编辑策略（立刻 stale）时，落盘的 plan 是中间态；execute 读 pending 会被第二次 rerun 的 persist 覆盖。窗口小但存在竞态。

## 7. 误报剔除

- **R10-11（null source 死胡同）**：维持 false positive 判定。deliverSource 唯一非 null 来源是 [deliver.rs:120](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/business/orchestration/deliver.rs#L120)；前端只对 `tool === "deliver"` 渲染重跑按钮。项目未上线，无旧版残留。
- **Agent-2 提出的 persist 静默失败**：经主会话复核，定级 P1（非 P0）——需 Tauri IPC 失败 + 用户继续批准链条，非直接可达；且 Rust 端 `read_pending` 失败时 fail-closed 报错，不会执行。

## 8. 已核验通过的不变量

- **Round10 P0 修复**：R10-01（persist 编辑 plan 到 pending）、R10-02（统一 parquet 路径）均落地，对抗复核未发现残留
- **parquet 路径统一**：diff/query/analysis/extraction 四个写路径全部走 `commit_staging` → `parquet_file()`（`.ledger/parquet/<full_hash>.parquet`）；`ParquetStore::new()` 仅用于 `touch_index` 登记 DB 索引行，不再写 blob
- **R10-04 dedup-aware 引用计数**：`prune_extractions` 先做三层引用检查再做同 hash 计数 subtraction，同 resource 内两个同 hash batch 先后 prune 时计数递减正确
- **R10-05 commit_staging 幂等**：先判 `target.exists()` 短路；staging 消失时直接 Ok
- **R10-06 resolve 错误码**：blob 丢失返回 `CatalogError::NotFound`，与 QueryResult 分支一致
- **R10-07 UI 基线对齐**：empty 时 approve disabled；首跑 stable 仅渲染层放行，Rust `second_gate_passes` 用 pending 快照比对
- **R10-08 stale 不被 in-flight 覆盖**：epoch token 丢弃过期 resolution；catch 分支不写 preview
- **R10-12 双击 guard**：rerunningRef 同步置位在 await 前，finally 复位
- **R10-09 契约同步**：Rust `#[serde(default, skip_serializing_if)]` 与 TS `deliverPlan?:` 一致；前端 `?? null` 兜底
- **R10-10 孤儿 schema**：`BatchStrategy.json` 已删，`.rs/.ts/.tsx/.json` 零残留
- **bindings 完整性**：三侧 64=64=64（命令产出，非手数）
- **无 WriteBack/isRollback 残留**：grep 零匹配
- **测试**：前端 11/11 通过；Rust parquet 域 15/15 通过（11 ledger-db + 4 ledger-parquet-catalog）

## 9. 覆盖率清单

### 审了
- Rust 源：listing.rs、records.rs、resolve.rs、parquet_store.rs、deliver.rs（agent-tools + workspace）、data.rs（Tauri）、tools.rs（types）、dataset/mod.rs
- 前端：deliver-approval-section.tsx、approval-card.tsx、api.ts、ApprovalRequest.ts、bindings.ts
- 文档：ADR-019、Round10 报告、backlog

### 没审
- connector-runtime 内部 SQL 执行引擎（本轮无改动）
- 前端 UI 样式/无障碍
- OAuth 流程
- ledger-workspace 端到端集成测试（dedup 场景静态阅读确认，未跑集成测试复现）

## 10. 修复优先级

| 顺序 | ID | 修复 | 工作量 |
|------|----|------|--------|
| 1 | R11-01 | `delete_extraction` 加三层引用检查（与 prune 口径一致） | 小 |
| 2 | R11-02 | persist 失败时 preview 打回 stale 或显式报错 | 小 |
| 3 | R11-P2-01 | listing.rs:120 unused variable 清理 | 极小 |
| 4 | R11-P2-02 | 首跑 persist 竞态窗口（可选） | 小 |

## 11. 台账指针

- 本报告 findings 待落入 `.trae/documents/findings.md`（下轮修复时同步）
- 修复后需 round12 重验 R11-01/02（P1 级）
