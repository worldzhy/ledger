# 027 回滚触发流程与 UI

- 状态：已采纳
- 日期：2026-11-29
- 相关：ADR-019（决策二回滚分档、决策四两道闸门）、ADR-006（运行留痕）、ADR-009（对账）
- 依据：2026-11-29 用户拍板回滚语义四决策（D1 反向重建 / D2 常驻按钮 / D3 独立 record / D4 预检阻断）

## 背景

ADR-019 决策二已定回滚按批次规模分档：小批次靠事务、大批次靠 before-image 快照。但「如何用 before.parquet 把目标表还原回去」的触发路径、用户交互、与对账结论的关联一直未定义（backlog 第 5 条）。

当前代码事实（2026-11-29 取证）：

- before.parquet 在 dry-run 落盘到 `.ledger/write-back-snapshots/<extraction_id>/before.parquet`，抓的是 match-key 命中行在执行前的真实值。
- connector 侧只有 DryRun / Execute 两模式，**没有任何「反向写回」函数**。
- `WriteBackRecord` 已落盘但无「回滚血缘」字段，前端无回滚入口。

回滚不是接线，是一次新建的写动作。本 ADR 把它的语义、触发、记录方式定死。

## 三要素锁定

回滚请求必须改写为三要素再动手（经验教训：回滚语义不清会「执行成功但回错」）：

- **回退范围**：一次 write-back run 写坏的那些行，由其 `WriteBackRecord` 锁定。
- **回退基线**：dry-run 落盘的 before.parquet（这些行在执行前的真实值）。
- **保留项**：目标表里不在本次 match-key 集合内的行，一律不动。

## 决策一：回滚语义 = 按原策略反向重建（D1=A）

回滚不是单一 SQL，而是**按原 execute 的策略做镜像反向**：

| 原策略 | 回滚动作 | 依据 |
| --- | --- | --- |
| `UpdateListed` | 用 before.parquet 的旧值反向 UPDATE 回这些 match-key 行 | before 抓的就是这些行的旧值 |
| `InsertListed` | 按 before 中不存在的 match-key 反向 DELETE 这些行 | before 证明这些主键当时不存在 |
| `DeleteListed` | 用 before.parquet 的旧行反向 INSERT 回去 | before 存的就是被删行的旧值 |
| 复合策略（`...AndDeleteNotListed`） | 批次行按上表反向 + 「NotListed 删除」那批行按 before 反向 INSERT 回去 | before 同时抓了两批 |
| `Upsert*` | 按 before 中该行是否存在，走 Update 反向或 Insert 反向 | before 行即判定依据 |
| `DeleteAll` | before 全表快照反向整表恢复 | 唯一允许整表覆盖的场景 |

- wire 新增 `WriteBackMode::Rollback`。connector 收到 Rollback 时，**不读批次 Parquet，只读 before.parquet**。
- rollback 同样带 `RunKind::WriteBack` 戳记（写访问仍是 run 属性，不因反向而放宽）。
- `DeleteAll` 的 before-image 是全表快照；其余策略 before 只抓 match-key 命中行 + NotListed 删除行，范围精确、不碰他人数据。

**被否方案**：

| 方案 | 否决理由 |
| --- | --- |
| 依赖 execute 所在事务 rollback | execute 已 commit，事务早结束；只对「未 commit 失败」有意义，不解决「执行后发现写错」 |
| 用 before.parquet 整表覆盖目标 | before 只抓了 match-key 命中行，整表覆盖会删掉别人后来写的行 |

## 决策二：触发时机 = execute 成功后常驻按钮（D2=A）

- 一次 write-back execute 成功落盘 `WriteBackRecord` 后，该 record 旁常驻「回滚本次写入」按钮。
- 按钮常驻直到：该 record 被回滚（产生血缘），或被新 execute 覆盖同一 extraction_id。
- 不按对账 divergence 才出现——用户发现「写错了」往往是事后看数据，不一定是对账触发。
- 不允许回滚任意历史 record——回滚只针对「最近一次、尚未回滚的 execute」，避免把别人后来的正常修改冲掉。

## 决策三：回滚是独立 record，带血缘（D3=A）

- 回滚本身是一次真实写入动作，产生**自己的 `WriteBackRecord`**：
  - `second_gate_passed: None`（回滚不走第二道闸门，但走自己的预检，见决策四）；
  - 新增字段 `rolls_back_run_id: Option<String>` = 被回滚的原 execute record 的标识；
  - 新增字段 `is_rollback: bool = true` 标记这是回滚而非正向写入。
- 不把回滚塞进原 record 的附加字段——那样会丢失「回滚是谁、何时、写回了多少行」的审计证据。
- 两条 record 形成血缘链：原 execute → 回滚 record，都落盘在 `.ledger/write-back-runs/<extraction_id>/` 下（回滚 record 用 `rollback-<timestamp>.json` 区分）。

## 决策四：回滚前预检阻断（D4=A）

回滚不是盲目反向写回——执行前必须重读目标表当前 match-key 行，与 before.parquet 比对：

- **当前值 == before 值**：目标自 execute 后未被他人改动，放行回滚。
- **当前值 != before 值**：目标已被他人后续修改，阻断并提示「目标已被他人修改，强制回滚会覆盖他人改动」，由用户决定是否强制（本期不做强制覆盖选项，只阻断 + 展示当前 vs before 差异）。

这与第二道闸门同一不变量：执行前目标状态漂移必须显性阻断，否则回滚会把别人后来的正常修改当垃圾冲掉。

## 跨宿主检验

- 回滚不新增进程、不新增常驻服务：复用 connector-host 的写通道，只是模式枚举多一个值。
- before.parquet 是回滚的唯一基线来源，不依赖任何外部状态；目标表被他人改动由预检显性拦截。
- 回滚留痕复用既有 `WriteBackRecord` 体系，不另起审计通道（ADR-006）。
- 未上线系统无数据迁移包袱：`.ledger/write-back-runs/` 结构可直接重建。

## 影响

- `WriteBackMode` 新增 `Rollback` 变体（wire 契约变更，PROTOCOL_VERSION 相应升级）。
- `WriteBackRecord` 新增 `rolls_back_run_id: Option<String>` 与 `is_rollback: bool`。
- connector（postgres 优先，sqlite 跟随）新增 Rollback 分支：读 before.parquet → 按原策略反向重建。
- 控制面 `data.write_back` tool 新增 rollback 编排：预检阻断 + 独立 record + 血缘。
- 前端 execute 成功后常驻「回滚本次写入」按钮，调用 rollback 编排。
- backlog 第 5 条闭环。
