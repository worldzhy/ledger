# Round10 专家评审报告

- **日期**：2026-11-30 17:30 CST
- **评审人**：TRAE（主会话）+ 3 个并行对抗代理
- **锚点**：branch=`dev`，HEAD=`4862e25`，工作树干净（仅 untracked `crates/ledger-connector-runtime/.ledger/` 测试 artifact，非被审域）

## 1. 范围与方法

- **scope**：`workspace`（本轮会话新改动：deliver-control-plane rerun 接线 + ADR-032 parquet 统一存储 + 命名穿透 + warning 清理）
- **并行路数**：3 个对抗代理
  - Agent-1：deliver-control-plane 链路（rerun 接线、N/M 比对、ApprovalRequest 字段透传）
  - Agent-2：ADR-032 parquet dual-hash（路径一致性、引用计数、幂等性）
  - Agent-3：Rust↔TS 契约同步（ts-rs/specta/bindings 漂移、孤儿产物）
- **主会话**：round9 carry-over 重验 + P0 finding 独立复核
- **排除范围**：connector-runtime 内部 SQL 执行引擎、前端 UI 样式、OAuth 流程（本轮无改动）

## 2. 结论摘要

| 维度 | 评分 | 说明 |
|------|------|------|
| 安全 | N/A | 无认证/授权域改动 |
| 架构 | **D** | ADR-032 "统一存储"未真正统一——两套路径系统并存 |
| 契约 | **C** | rerun 接线正确但编辑 plan 无持久化，execute 读旧 draft |
| 测试 | **C** | 测试全绿但未检出 P0（线束质量问题） |
| 门禁 | B | 构建 warning 已清零 |
| 治理 | A | round9 carry-over 全部落地 |

**核心结论**：本轮会话完成的 6 个 commit 中，有 2 个 P0 级真实断裂。deliver-control-plane 的"审批卡编辑→重跑→批准"流程是**装饰性的**——编辑的 plan 永远到不了 execute。ADR-032 的"统一存储"只统一了 extraction 一条路径，diff/query/analysis 还在用旧 ParquetStore。

## 3. P0（逐条）

### R10-01：编辑过的 plan 永远到不了 execute

- **严重度**：P0（契约破坏 + 流程空转）
- **暴露面**：live（审批卡已渲染，用户可编辑）
- **可达性**：任意登录用户（桌面端）
- **证据**：
  - [data.rs:198-234](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L198-L234) `data_deliver_dry_run_rerun` 调 `dry_run` 返回 preview，**不调 `save_pending`**
  - [approval-card.tsx:65-74](file:///Users/worldzhy/src/ledger/src/features/conversation/approval-card.tsx#L65-L74) 不传 `onEditedPlan`——编辑的 plan 仅存在组件本地 state
  - [deliver.rs:291-322](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/business/orchestration/deliver.rs#L291-L322) execute 路径 `read_pending(extraction_id)` → 用 `pending.plan`（agent 原始 draft）和 `pending.approved_preview`（原始 N）
- **复现路径**：用户在审批卡编辑 match keys/column map → 点"重跑"→ stable 绿 → 点"批准"→ execute 用**未编辑的原始 draft** 重跑 dry-run，第二道门比对 execute-time M vs **原始 N**（不是用户批准的 M）。ADR-019 决策四"编辑后的 plan 成为执行基准"未兑现。
- **修复方向**：批准时把编辑过的 plan + 用户批准的 M 写入 pending snapshot（`save_pending`），或 execute 路径读最新 pending 而非 agent 首次 dry-run 的冻结快照。

### R10-02：两套并存的 parquet 路径系统

- **严重度**：P0（数据丢失风险）
- **暴露面**：source（源码仓，未上线）
- **可达性**：仅管理员（开发环境）
- **证据**：
  - [paths.rs:30-33](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/paths.rs#L30-L33) `parquet_file()` → `.ledger/parquet/<full_hash>.parquet`（extraction 用）
  - [parquet_store.rs:138-141](file:///Users/worldzhy/src/ledger/crates/ledger-db/src/parquet_store.rs#L138-L141) `file_path()` → `<dir>/<first12>.parquet`（diff/query/analysis 用）
  - 两套路径**目录不同**（`.ledger/parquet/` vs 裸 `parquet/`）、**文件名不同**（full hash vs 12 字符前缀）
  - [diff.rs:295](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/diff.rs#L295)、[query.rs:193](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/query.rs#L193)、[analysis/register.rs:98](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/analysis/register.rs#L98) 都在用 `ParquetStore::new()`
- **复现路径**：extraction 写 blob 到 `.ledger/parquet/<full>.parquet`；后续任何 `ParquetStore::get(h)` 读 `<project>/parquet/<12>.parquet` → 文件不存在 → Io error。`gc()` 删除 ref_count=0 的 parquet 索引行——但 extraction 只 `touch_index` 不 `put`，ref_count 永远是 0，一次 gc 扫后 DB 行被删但 blob 变孤儿。
- **修复方向**：统一到 `parquet_file()` 路径（`.ledger/parquet/<full>.parquet`），把 diff/query/analysis 三个写路径从 `ParquetStore::put` 迁移到 `commit_staging`。

## 4. P1（按仓分组）

### ledger-parquet-catalog

#### R10-03：delete_extraction 硬删共享 blob
- [listing.rs:114](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L114) 直接 `fs::remove_file(path)`，不检查其它 extraction 行或 analysis_run 是否引用同一 `file_hash`。content-addressed 下两个 extraction 可能共享 blob（byte-identical parquet）。
- **复现**：两个 extraction 返回相同 parquet → 用户删旧 batch → blob 删除 → 新 batch 的 DB 行指向已删文件 → `resolve_data_set_ref` 返回 Io error。

#### R10-04：prune_extractions 不做 dedup-aware 引用检查
- [listing.rs:168-194](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L168-L194) 检查 referenced_by_diff/query/analysis，但不问"是否有其它 extraction 行在用这个 file_hash"。与 R10-03 叠加：prune 旧 batch 静默删新 batch 还在用的 blob。

#### R10-05：commit_staging 第二次调用非幂等
- [records.rs:39-53](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/records.rs#L39-L53) 第二次调用对已删 staging 目录 `fs::read_dir` → Io error，不是 Ok。若第一次 rename 后 crash 在 `mirror_to_db` 之前，重试时 extraction 因 staging 已消失而中止。

#### R10-06：resolve.rs 不预检查文件存在性
- [resolve.rs:69-78](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/resolve.rs#L69-L78) 直接 `hash_file(&path)?`，blob 丢失时返回 `Io(No such file)` 而非 `NotFound`。与 QueryResult 分支（[resolve.rs:126-128](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/resolve.rs#L126-L128) 先 `!path.is_file() → NotFound`）不一致。

### deliver-control-plane

#### R10-07：UI 基线 ≠ Rust 门控基线（已修复，2026-11-30）
- **原问题**：审批卡从 `preview = "empty"` 开始，`realRerun` 把 `approvedRows === null` 当基线——第一次用户重跑无条件接受为 stable。
- **根因**：ADR-019 原流程"agent 先跑 dry-run 再弹审批卡"。agent 用未经验证的映射跑 dry-run，N 没有参考价值。
- **修复**：ADR-019 决策四已修正（commit `bcf1249`）——agent 不跑 dry-run，第一次 dry-run 由用户在审批卡确认映射后触发。此时 N 是用户验证过映射之后才跑的，前端拿到的 N 就是基线本身。按钮文案同步对齐：empty 状态显示"预览"，之后才显示"重跑"。

#### R10-08：stale 被 in-flight rerun 覆盖
- 用户在 rerun 在途时编辑 plan → `invalidatePreview()` 设 `"stale"` → in-flight rerun resolve 后 `setPreview({kind:"stable"})`（[deliver-approval-section.tsx:167](file:///Users/worldzhy/src/ledger/src/features/conversation/deliver-approval-section.tsx#L167)）覆盖 `"stale"` → 批准按钮在编辑后仍绿。
- **修复**：rerun epoch/token，过期 resolution 丢弃。

## 5. P2（按主题归并）

### 契约同步

#### R10-09：ApprovalRequest.ts ts-rs 可选性漂移
- [ApprovalRequest.ts:43,49](file:///Users/worldzhy/src/ledger/src/lib/generated/ApprovalRequest.ts#L43-L49) 把 `deliverPlan`/`deliverSource` 生成为必填（`DeliverPlan | null` 无 `?`），但 Rust 端只有 `#[serde(skip_serializing_if)]` 无 `#[serde(default)]`——运行时 JSON 对非 deliver 工具**省略**这两个字段。前端 `request.deliverSource` 运行时可能是 `undefined` 而非 `null`。
- **修复**：tools.rs 两个字段加 `#[serde(default)]`。

#### R10-10：schemas/BatchStrategy.json 孤儿
- ADR-028 改名 `BatchStrategy`→`WriteStrategy` 后，JSON schema 未清理。无对应 `.ts`、无 Rust struct。

### 前端状态机

#### R10-12：快速双击
- 按钮 `disabled={rerunning}` 在 `setRerunning(true)` 后才渲染，re-render 前的点击可触发两次。
- **已修复（2026-11-30）**：加 `rerunningRef` guard，在 `setRerunning(true)` 触发 re-render 前立即挡住第二次点击。

#### R10-11：null source 死胡同（已关闭）
- **结论**：实际不会触发。deliverSource 唯一非 null 来源是 deliver.rs:120；其他 14 处 tool 都填 None，但前端只对 tool === "deliver" 渲染重跑按钮。项目未上线，无旧版残留。关闭。

## 6. 误报剔除

- **R10-CAND-01（主会话候选）**：前端 realRerun 不比对 affectedRows vs Rust second_gate_passes。**已被 Agent-1 推翻**：Rust 的 `second_gate_passes` 测试（[deliver.rs:793-795](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L793-L795)）验证的是 `affected_rows` 整体相等 + breakdown 字段相等。前端 `realRerun` 用 `affectedRows: outcome.affectedRows` 作为 stable 分支的 approvedRows——**实际是比对了的**，只是通过 affectedRows 单值而非 breakdown 逐字段。非 drift 判定逻辑，而是稳定化基线选择。**撤回**。

## 7. 已核验通过的不变量

- **round9 carry-over**：R9-P1-01/02/03/04 + R9-P2-01/02 全部落地（grep 重验通过）
- **deliver_source 透传**：两个 ApprovalRequest 构造点（agent.rs:563-564, 775-776）都填了 `deliver_source`；model.chat 合成点正确设 `None`
- **error path**：catch 设 `rerunError`，不动 preview——旧 N 保留
- **Option null-vs-0**：Rust `==` on `Option<u64>` 和前端 `!==` on `number|null` 都把 `null ≠ 0` 判为 drift，一致
- **bindings 完整性**：invoke_handler 63 命令 vs bindings.ts 63 导出，对齐
- **无 Apply*/WriteBack* 残留**：grep `isRollback|is_rollback|WriteBack` 在 `*.rs`/`src/lib/**` 零匹配

## 8. 覆盖率清单

### 审了
- Rust 源：deliver.rs（workspace + agent-tools）、data.rs（Tauri）、records.rs、listing.rs、resolve.rs、paths.rs、parquet_store.rs、tools.rs（types）、agent.rs（runtime）
- 前端：approval-card.tsx、deliver-approval-section.tsx、api.ts、ApprovalRequest.ts、DeliverPreview.ts、bindings.ts
- 文档：ADR-019/028/029/030、backlog、tasks.md、round9 报告

### 没审
- connector-runtime 内部 SQL 执行引擎（本轮无改动）
- 前端 UI 样式/无障碍
- OAuth 流程
- diff/query/analysis 写路径的 commit_staging 迁移完整性（Agent-2 标注 gap）

## 9. 修复优先级

| 顺序 | ID | 修复 | 工作量 | 状态 |
|------|----|------|--------|------|
| 1 | R10-01 | 批准时持久化编辑 plan + 批准 M 到 pending | 中（跨前后端） | 待修 |
| 2 | R10-02 | 统一 parquet 路径到 parquet_file()，迁移 diff/query/analysis 三写路径 | 大 | 待修 |
| 3 | R10-03/04 | delete/prune 加 dedup-aware 引用检查 | 中 | 已修（commit `8b592b1`） |
| 4 | R10-07 | UI 基线对齐 ADR-019 新流程（agent 不预跑 dry-run） | 小 | 已修（commit `bcf1249` + 本批） |
| 5 | R10-05/06 | commit_staging 幂等化 + resolve 预检查 | 小 | 已修（commit `1eda8a3`） |
| 6 | R10-09/10 | ts-rs default 注解 + 删孤儿 schema | 小 | 已修（commit `1eda8a3`） |
| 7 | R10-08 | rerun epoch token 防 stale 覆盖 | 小 | 已修（commit `3abece1`） |
| 7a | R10-12 | rerunningRef guard 防双击 | 小 | 已修（本批） |
| — | R10-11 | null source 死胡同 | — | 已关闭（false positive） |

## 10. 台账指针

- 本报告 findings 待落入 `.trae/documents/findings.md`（下轮修复时同步）
- 修复后需 round11 重验 R10-01/02（P0 级）
