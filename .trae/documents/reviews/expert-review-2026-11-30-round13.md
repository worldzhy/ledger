# Round13 专家评审报告（定点重验）

- **日期**：2026-11-30 19:45 CST
- **评审人**：TRAE（主会话）+ 2 个并行对抗代理
- **锚点**：branch=`dev`，HEAD=`5a94960`，工作树干净
- **评审范围**：`c209e64..HEAD` 仅 1 个修复 commit（R12-01/02 落地后的定点重验）

## 1. 锚点

| 字段 | 值 |
|------|-----|
| branch | `dev`（非 main） |
| HEAD | `5a94960` |
| 工作树 | 干净 |
| 范围 | 单 commit `5a94960`（R12-01 pending delete guard + R12-02 persist epoch） |

## 2. 范围与方法

- **scope**：定点重验（plan-claim 性质）
- **并行路数**：2 个对抗代理，各自独立重验一条 P1
- **主会话**：对代理提出的 P1 候选独立读码复核

## 3. 结论摘要

| 维度 | 评分 | 说明 |
|------|------|------|
| 架构 | B+ | R12-01 delete 路径修复到位，但 prune 路径漏同类守卫 |
| 契约 | A- | R12-02 epoch 守卫完备，残留竞态窗口极窄 |
| 测试 | C | 两条分支仍无回归测试 |

**核心结论**：R12-01/02 **主链修复成立**。R12-02 残留竞态降级 P2；R12-01 在 prune 路径有同类漏洞翻版（P1）。

## 4. P0

无。

## 5. P1

### R13-01：prune_extractions 漏 pending 守卫（R12-01 同类翻版）
- **严重度**：P1（provenance 悬空路径）
- **暴露面**：source（自动清理触发，非用户直接操作）
- **可达性**：系统自动触发（batch 超 50 上限）
- **证据**：
  - [listing.rs:210-215](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L210-L215) prune 只查 `referenced_by_diff/query/analysis`，**未查 deliver-pending 存在性**
  - 对比 [listing.rs:112-117](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L112-L117) delete 路径已加 pending 守卫——同一不变量两份实现，谓词不一致（§12.5 模式）
  - pending batch 超 50 上限 → prune 删 blob + 删 DB row（229-242 行）→ pending 快照悬空
- **复现路径**：用户对某 batch 确认映射生成 pending 快照，但该 resource 累计 batch 超 50 → 自动 prune 把这个 pending 的旧 batch 删了 → execute 时 input NotFound
- **主会话复核**：成立。与 R12-01 同根因，修复应在 prune 循环内补同一检查
- **修复方向**：prune 循环内追加 `deliver_pending_file(...).is_file()` 守卫，被引用则 `continue` 跳过

## 6. P2

### R13-P2-01：finalize_execute 崩溃残留 pending，无 revoke 通道
- finalize_execute 崩溃在 `delete_pending` 之前（[deliver.rs:424](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L424)）→ pending 残留 → 该 batch 被 delete/prune 守卫永久拒绝
- 全仓无 revoke/cancel pending 的通道。execute 失败时保留 pending 让用户重试是合理防护，但残留后无清理手段属误伤
- 缓解：项目未上线，手工删 `.ledger/deliver-pending/<id>.json` 即可

### R13-P2-02：同 epoch 连续 rerun 的 persist 误伤（窗口极窄）
- rerun#1 finally 释放 rerunningRef 后 persist 仍在途，用户立即 rerun#2（不编辑，epoch 相等）→ rerun#1 的迟到 reject 通过 epoch 检查 → 误伤 rerun#2 的 stable
- 窗口要求"persist 网络延迟 > rerun#2 全链路耗时"，极窄，重跑一次可自愈

### R13-P2-03：两条分支仍无回归测试
- delete pending 守卫、persist epoch 守卫均无对应用例（approval-card.test.tsx grep persist|epoch|rerunEpoch 零命中）

## 7. 误报剔除

- **R12-02 epoch 覆盖完备性**：主会话复核确认 rerun 内三处异步边界（182 await、221 persist.catch、230 外层 catch）无遗漏——外层 catch 包的是 await realRerun，失败时 preview 未落地，无 stale 回写风险。R12-02 主链通过。

## 8. 已核验通过的不变量

- **R12-01 delete 路径**：守卫顺序正确（三层引用 → extraction_id → pending → DB row → 删 blob），无提前删 blob 路径；两条 Conflict 文案可区分
- **R12-02**：catch 内 epoch 检查语义正确（编辑→epoch++→丢弃过期 persist 错误，避免噪音）
- **测试**：Rust catalog 4/4、前端 11/11、tsc 零错误

## 9. 覆盖率清单

### 审了
- listing.rs delete_extraction 与 prune_extractions 全文、deliver.rs save_pending/delete_pending 调用点、deliver-approval-section.tsx rerun 全文、approval-card.test.tsx

### 没审
- 全仓 cargo test（仅 catalog 域）、前端 WriteConflict toast 渲染链

## 10. 修复优先级

| 顺序 | ID | 修复 | 工作量 |
|------|----|------|--------|
| 1 | R13-01 | prune 循环补 pending 守卫（与 delete 对齐） | 小 |
| 2 | R13-P2-01 | pending revoke 通道（可选） | 中 |
| 3 | R13-P2-02/03 | 同 epoch 竞态 + 测试缺口 | 小 |

## 11. 台账指针

- 本报告 findings 待落入 `.trae/documents/findings.md`
