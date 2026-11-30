# Round14 专家评审报告（定点重验 · 收尾）

- **日期**：2026-11-30 19:55 CST
- **评审人**：TRAE（主会话，静态复核，未派代理——改动仅 8 行守卫）
- **锚点**：branch=`dev`，HEAD=`06221d4`，工作树干净
- **评审范围**：`518a933..HEAD` 仅 1 个修复 commit（R13-01 prune pending guard）

## 1. 锚点

| 字段 | 值 |
|------|-----|
| branch | `dev`（非 main） |
| HEAD | `06221d4` |
| 工作树 | 干净 |
| 范围 | 单 commit `06221d4`（prune_extractions pending 守卫） |

## 2. 范围与方法

- **scope**：定点重验（单文件 8 行增量，主会话静态复核即可，未派并行代理）
- **方法**：读 prune_extractions 当前完整态，逐不变量核对

## 3. 结论摘要

| 维度 | 评分 | 说明 |
|------|------|------|
| 架构 | A- | delete 与 prune 两条清理路径谓词终于一致 |

**核心结论**：R13-01 修复成立。本轮「评审→修复」闭环收敛——Round10 的 P0/P1 全部修复并重验，剩余均为 P2 已知项。

## 4. P0 / P1

无。

## 5. 已核验通过的不变量（R13-01 重验）

- **守卫位置正确**：pending 检查（[listing.rs:216-223](file:///Users/worldzhy/src/ledger/crates/ledger-parquet-catalog/src/listing.rs#L216-L223)）在三层引用检查之后、删 blob（236-240）与删 DB row（242+）之前
- **谓词一致**：与 delete_extraction（112-117）同用 `deliver_pending_file(...).is_file()`，两条清理路径谓词终于对齐
- **`let Ok` 容错合理**：`deliver_pending_file` 仅在 id 含路径遍历时 Err；prune 是 best-effort 清理，单个 id 非法不应中断整个循环
- **无锁死**：pending 存在时 `continue` 跳过，该 batch 下次 prune 会重新检查（pending 执行/删除后自动放行）
- **测试**：Rust catalog 4/4 通过

## 6. 遗留 P2（已知，不阻塞收口）

- R13-P2-01：finalize 崩溃残留 pending，无 revoke 通道（项目未上线，手工删文件可解）
- R13-P2-02：同 epoch 连续 rerun 的 persist 误伤（窗口极窄）
- R13-P2-03：delete/prune 守卫与 persist epoch 分支无回归测试

## 7. 闭环总结

Round10（2 P0 + 6 P1 + 4 P2）→ Round11/12/13/14 四轮定点重验：
- P0：R10-01/02 全部修复并验证
- P1：R10-03/04/05/06/07/08/09/10/12 + R11-01/02 + R12-01/02 + R13-01 全部修复
- P2：R13-P2-01/02/03 为已知遗留项

dev 分支领先 origin/dev 25 个 commit，未推送。
