# Restore 落地（业务标签）实施计划

## 设计定稿（2026-11-30 用户拍板）

**Restore = 业务层预填标签，不是独立系统层命令、不是独立 task 类型。**
系统层只有一个通用执行单位 **Deliver**；恢复 = 一次 Deliver，只是「输入产物」不是 DAG 产物，而是某次 deliver dry-run 自动拍的 backup blob。

**不做**（之前误判，已排除）：`data.restore` 命令、RestoreTask 实体、task 类型标记、派生血缘入口。

## Repository Research（取证结论）

**已有地基**：
- backup 在 deliver dry-run 阶段自动拍 before-image，内容寻址 blob（[postgres/mutate.rs:99](file:///Users/worldzhy/src/ledger/crates/ledger-connector-runtime/src/connectors/postgres/mutate.rs#L99)）。
- 快照哈希校验 `verify_snapshot_hash` 已实现（[deliver.rs:316](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs#L316)），拒绝篡改/缺失/旧命名。
- ADR-032 已定 `backup` 表（`parquet_hash` / `task_run_id` / `target_table` / `created_at`；2026-12-01 由 `deliver_run_id` 订正，见 ADR-029 2026-12-01 修订）——**已实施**（migration 0006）。

**缺口（本计划范围）**：
1. 数据层：`backup` 表未建（ADR-032 决策二）。
2. 系统层：Deliver 的输入产物源目前只认 DAG 产物，不能引用 backup blob。
3. 前端：无选 backup 的列表入口（时间 / 来源 deliver / 目标表）。

## Files and Modules（预期）

待第一步取证 Deliver 输入契约后填实。预期涉及：
- `ledger-db` migration：新建 `backup` 表（ADR-032）。
- deliver 类型/编排：输入产物源扩展为「DAG 产物 | backup blob 引用」。
- connector mutate.rs：backup blob 落盘后写 `backup` 表行。
- 前端：backup 列表选择 UI → 选中发起一次 Deliver。

## Implementation Steps

1. **取证**：读 Deliver 当前输入契约（plan 输入从哪来），确认「多认一种输入源」的最小改法。
2. **实施 `backup` 表**（ADR-032 决策二/三）：migration + 拍 backup 时写行 + `DeliverRecord.backup_id`。
3. **Deliver 输入认 backup blob**：执行前哈希校验（复用 verify_snapshot_hash），不经过两道闸门（backup 是已确认的预检产物）。
4. **前端选 backup 入口**：列表展示 backup（时间/来源 deliver/目标表），选中即当 Deliver 输入；restore 作为预填快捷方式（推荐写策略 UpsertAndDeleteNotListed）。

## Dependencies and Considerations

- 恢复**不走两道闸门**（ADR-028：backup 本身是 dry-run 已拍、用户已确认过的产物）；但执行前必须做哈希校验（防 blob 被篡改/缺失）。
- 写策略推荐值：恢复 = `UpsertAndDeleteNotListed`（ADR-028 已定）。
- 未上线，无迁移包袱，契约可直接改。

## Validation

- 单元：backup 表读写正确；Deliver 以 backup blob 为输入执行成功；哈希校验失败时拒绝。
- 端到端：跑一次 deliver（dry-run 拍 backup）→ backup 列表出现 → 选中发起恢复 Deliver → 目标表回到 dry-run 时刻状态。

## Risks

- **Deliver 输入契约改动面**：需取证确认「多认一种输入源」是否牵连两道闸门状态机——若牵连，恢复路径需显式标记跳过，而非复用同一状态机分支。这是实施第一步要钉死的点。
