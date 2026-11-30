# Round12 专家评审报告（定点重验）

- **日期**：2026-11-30 19:30 CST
- **评审人**：TRAE（主会话）+ 2 个并行对抗代理
- **锚点**：branch=`dev`，HEAD=`019dfd8`，工作树干净
- **评审范围**：`2993624..HEAD` 仅 1 个修复 commit（R11-01/02 落地后的定点重验）

## 1. 锚点

| 字段 | 值 |
|------|-----|
| branch | `dev`（非 main） |
| HEAD | `019dfd8` |
| 工作树 | 干净 |
| 范围 | 单 commit `019dfd8`（R11-01 delete guard + R11-02 persist fail-closed） |

## 2. 范围与方法

- **scope**：定点重验（plan-claim 性质），非全工作区
- **并行路数**：2 个对抗代理，各自独立重验一条 P1
- **主会话**：对两个代理提出的 P1 候选独立读码复核（§5 铁律）

## 3. 结论摘要

| 维度 | 评分 | 说明 |
|------|------|------|
| 架构 | B | R11-01 主链修复到位，但引用完备性有洞 |
| 契约 | B+ | R11-02 fail-closed 方向对，但异步回调漏 epoch 守卫 |
| 测试 | C | 两条新分支均无测试覆盖（阴性对照缺失） |

**核心结论**：R11-01/02 的**主链修复成立**，但定点重验发现 **2 条新 P1**——都是修复引入的新边界问题，非原问题残留。

## 4. P0

无。

## 5. P1

### R12-01：delete_extraction 守卫未覆盖 deliver pending 引用
- **严重度**：P1（provenance 悬空路径）
- **暴露面**：live（用户可在 UI 删 batch）
- **可达性**：任意登录用户
- **证据**：
  - [listing.rs:97-104](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L97-L104) 新守卫只查 `referenced_by_diff/query/analysis`
  - deliver 对 batch 的引用载体是 `deliver-pending/<extraction_id>.json` 快照（[deliver.rs:278](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L278)）——**待执行未决引用**，不在三函数检查范围
  - execute 完成后才 [deliver.rs:424](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L424) `delete_pending` 删快照
- **复现路径**：用户在审批卡确认映射、pending 快照已落盘，但尚未点"执行"时，去数据源区删该 extraction batch → blob 被删 → 之后 execute 读 input 时 NotFound
- **主会话复核**：成立。关键区分——已 execute 的 `deliver_run` 行是历史审计记录（blob 删了 record 仍在，非 dangling 输入）；真正该纳入守卫的是 **pending 文件存在性**。与 project_memory「清理抽取批次前必须检查引用」硬约束同向。
- **修复方向**：`delete_extraction` 守卫加一项——`deliver-pending/<extraction_id>.json` 存在时拒绝删除

### R12-02：persist catch 回调无 epoch 守卫，竞态误伤新 stable
- **严重度**：P1（状态机竞态，UI 假阳性）
- **暴露面**：live
- **可达性**：任意登录用户
- **证据**：
  - [deliver-approval-section.tsx:213-221](file:///Users/worldzhy/src/ledger/src/features/conversation/deliver-approval-section.tsx#L213-L221) `persist.catch` 是 fire-and-forget，**无 epoch 守卫**
  - R10-08 的 epoch 机制（[L171](file:///Users/worldzhy/src/ledger/src/features/conversation/deliver-approval-section.tsx#L171)、[L182](file:///Users/worldzhy/src/ledger/src/features/conversation/deliver-approval-section.tsx#L182)）恰好漏了 persist 异步回调
- **复现路径**：rerun#1 stable → persist#1 在途（不 await）→ finally 立即释放 rerunningRef → 用户立即 rerun#2（不编辑，epoch 不变）→ stable#2 落地 → persist#1 迟到 reject → catch#1 把**新 stable#2 误伤打回 stale**，并弹出 persist#1 的过时错误（此时 persist#2 可能已成功）
- **主会话复核**：成立。后果是 UI 假阳性（重跑一次可自愈），非数据损坏，但属未闭环的状态机竞态
- **修复方向**：catch 内加 `if (epoch !== rerunEpoch.current) return;`

## 6. P2

### R12-P2-01：两条新分支零测试覆盖
- R11-01「被引用时返回 Conflict」分支：ledger-parquet-catalog 全包零 delete_extraction/referenced_by 测试
- R11-02 persist 失败分支：[approval-card.test.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/approval-card.test.tsx) 5 个测试无一注入 reject 的 onPersistPending；mock api 缺 dataDeliverApprove，生产路径会同步抛 TypeError 落入外层 catch——L213-221 分支从未被执行过
- 按 §10 教训 4，测试绿不代表新分支被覆盖

## 7. 误报剔除

- **deliver_run 表引用**（Agent-1 初始推断）：主会话复核后降级——已 execute 的 deliver_run 行是历史审计记录，非 dangling 输入；真正引用载体是 pending 快照（已归入 R12-01）
- **跨 resource 同 hash 误删**（Agent-1 核查项）：链安全——referenced_by_* 按 extraction_id 精确查，B 放行时 count_by_file_hash-1=1（A 仍引用同 hash）→ ref_count=1 不删 blob，无误删组合

## 8. 已核验通过的不变量

- **R11-01 主链**：delete 与 prune 三函数同序同短路，谓词完全一致；Conflict → WriteConflict → AppError 结构化序列化，用户可见提示非 500
- **R11-02 主链**：catch 内 setPreview(stale) 触发 onApproveableChange(false)，approve 正确禁用；rerun 开头 setRerunError(null) 清除旧错误；onPersistPending 注入路径与真实 api 路径汇入同一 catch
- **测试**：Rust 4/4（catalog）、前端 11/11、tsc 零错误

## 9. 覆盖率清单

### 审了
- listing.rs delete_extraction 全文、resolve.rs/analysis.rs referenced_by_* 实现、deliver_run.rs、deliver.rs pending 落盘/删除路径、deliver-approval-section.tsx rerun 全文、data.rs data_delete_batch 错误映射、approval-card.test.tsx

### 没审
- 前端是否将 WriteConflict 渲染为 toast（Tauri 事件链未跑）
- ledger-workspace 端到端集成测试

## 10. 修复优先级

| 顺序 | ID | 修复 | 工作量 |
|------|----|------|--------|
| 1 | R12-02 | persist catch 加 epoch 守卫（一行） | 极小 |
| 2 | R12-01 | delete_extraction 守卫加 deliver-pending 存在性检查 | 小 |
| 3 | R12-P2-01 | 补两条分支的阴性测试 | 中 |

## 11. 台账指针

- 本报告 findings 待落入 `.trae/documents/findings.md`
- 修复后需 round13 重验 R12-01/02
