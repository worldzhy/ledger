# 022 写回分项数字契约

- 状态：已接受
- 日期：2026-11-28

## 背景

backlog 第 4 条要求审批卡按 BatchStrategy 渲染数字子集。取证发现两个事实：

1. 当前 `WriteBackOutcome` / `WriteBackResponse` 只有单一 `affected_rows`，无法区分 insert/update/delete。
2. 8 个策略在 dry-run 与 execute 两种模式下，可精确产出的分项集合不同——upsert 类仅在 **execute** 模式下存在物理上不可计算的维度；dry-run 通过预查目标表即可拆分。

逐策略取证（postgres connector）：

| 策略 | inserted | updated | deleted | 依据 |
| --- | --- | --- | --- | --- |
| InsertListed | =批次行数 | 0 | 0 | write_back.rs L338 直接 rows.len() |
| UpdateListed | 0 | =count_query 匹配数 | 0 | L233-239 count_query |
| DeleteListed | 0 | 0 | =count_query 匹配数 | L480 近似，execute 走 rows_affected |
| DeleteAll | 0 | 0 | =count_query 全表 | L581-590 |
| InsertAndDeleteNotListed | =批次行数 | 0 | =delete_not_listed | L682-696 |
| UpdateAndDeleteNotListed | 0 | =count_query | =delete_not_listed | L644-667 |
| UpsertListed | dry-run: 批次行数-count；execute: 不可计算 | dry-run: count；execute: 不可计算 | 0 | dry-run 加 `SELECT COUNT(*) WHERE (keys) IN (...)` 预查；execute L447-464 用 ON CONFLICT 单条语句，rows_affected() 合并值 |
| UpsertAndDeleteNotListed | dry-run: 批次行数-count；execute: 不可计算 | dry-run: count；execute: 不可计算 | =delete_not_listed | L713-738 |

关键约束：upsert 类在 **execute 模式** 无法拆分 insert/update——PostgreSQL `INSERT ... ON CONFLICT DO UPDATE` 单条语句的 `rows_affected()` 返回合并值。但 dry-run 模式通过一次预查即可精确拆分，不需执行 mutation。

## 候选方案

- 单一总数（现状）：`affected_rows` 一个字段，前端无法展示策略语义
- 前端按策略映射硬凑（否决）：upsert 类两行填同一数字，是造假
- 契约扩展分项（采纳）：`WriteBackOutcome` 拆为 `inserted_rows`/`updated_rows`/`deleted_rows`，不可计算的填 `None`

## 决策

### 分项字段 Option<u64>

`WriteBackOutcome`（connector 层）与 `WriteBackResponse`（protocol 层）与 `WriteBackPreview`（ledger-core 前端消费类型）新增三个字段：

```rust
pub inserted_rows: Option<u64>,
pub updated_rows: Option<u64>,
pub deleted_rows: Option<u64>,
```

填值规则：

1. 可精确计算的分项填 `Some(value)`。
2. 物理上不可计算的分项填 `None`（显式声明「不拆分」，而非 0）。
3. 语义上不适用的分项（如 InsertListed 的 updated）填 `Some(0)`。

`affected_rows` 字段保留：它是 execute 模式下 upsert 类唯一可用的汇总计数（execute 分项仍为 None）。`written_rows` 保留：execute 实际写入数。

### 第二预检门（second gate）改分项三元组对比

原契约：`second_gate_passes(approved_n: u64, rerun_m: u64)` 单数字对比。

修正：`second_gate_passes(approved: &WriteBackPreview, rerun: &WriteBackPreview)` 逐项对比 `inserted_rows`/`updated_rows`/`deleted_rows` 三个字段——任一分项对不上即阻断。

理由：单数字求和可掩盖 swap。approved `(10, 5, 2)` vs rerun `(8, 7, 2)` 总和均 17，单数字对比放行，但目标表已漂移。分项三元组对比才能拦住。

`SecondGateOutcome::Blocked` 携带完整 approved/rerun 两个 `WriteBackPreview`，供前端渲染「哪一项变了」的对比表。

### 各策略填值表

| 策略 | inserted_rows | updated_rows | deleted_rows |
| --- | --- | --- | --- |
| InsertListed | Some(批次行数) | Some(0) | Some(0) |
| UpdateListed | Some(0) | Some(count 匹配) | Some(0) |
| DeleteListed | Some(0) | Some(0) | Some(count 匹配) |
| DeleteAll | Some(0) | Some(0) | Some(全表 count) |
| InsertAndDeleteNotListed | Some(批次行数) | Some(0) | Some(delete_not_listed) |
| UpdateAndDeleteNotListed | Some(0) | Some(count 匹配) | Some(delete_not_listed) |
| UpsertListed dry-run | Some(批次行数-count) | Some(count) | Some(0) |
| UpsertListed execute | None | None | Some(0) |
| UpsertAndDeleteNotListed dry-run | Some(批次行数-count) | Some(count) | Some(delete_not_listed) |
| UpsertAndDeleteNotListed execute | None | None | Some(delete_not_listed) |

## 影响

- **后端**：`WriteBackOutcome`（connector.rs）、`WriteBackResponse`（protocol.rs）、`WriteBackPreview`（ledger-core types）三契约加三字段；postgres/sqlite 填值；`second_gate_passes` 改三元组对比；`SecondGateOutcome::Blocked` 携带完整 preview。
- **前端**：重生成 TS 类型；审批卡 stable 状态只渲染非 null 分项行；blocked 状态渲染 approved vs rerun 分项对比表，漂移行高亮。
- **契约兼容**：新字段加 `#[serde(default)]` + `skip_serializing_if = "Option::is_none"`，旧消费方不解析新字段不受影响。

## 跨宿主检验

- SQLite：`INSERT ... ON CONFLICT DO UPDATE` 同样是单条语句，`changes()` 返回合并值，upsert execute 分项同样不可计算，填 `None`；dry-run 同样可加预查 count。
- Snowflake REST SQL API：upsert 用 `MERGE INTO`，`rows_affected` 合并；snowflake 当前不实现 write_back，无需填值。

## 拒绝的候选

- 用 `xmax` 系统列或 CTE RETURNING 在 execute 模式拆分 upsert：当前实现不依赖系统列，引入后增加方言耦合，收益仅为 execute 后展示细分；本期不做，留待真实客户环境提出诉求时再评估。
- 预检门保留单数字 affected_rows 对比：可掩盖分项 swap，已否决。
