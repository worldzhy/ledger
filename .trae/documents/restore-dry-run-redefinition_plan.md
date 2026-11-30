# Task 状态机与 task_run 合并实施计划

> 状态：已实施（2026-12-01，commit `1cfbbe4`）。设计决策与落地代码均已对齐。
> 关联：ADR-028（task 方向性）、ADR-029（SQLite 元数据存储）、ADR-030（Deliver 系统命令）、ADR-032（parquet 统一存储 + backup 表）。

## 一、本轮核心设计决策（2026-12-01 定稿）

### 1. analysis_run 与 deliver_run 合并为 task_run

**理由**：用户感知的一次动作（「用这版跑一遍」）本是一件事——原 ADR-029 的「analysis_run + apply/deliver_run 两表拆分」是技术实现顺手切的，造成用户感知割裂。

**形态**：一个 `task_run` 实体（一次执行一行留痕），带 `phase` 字段区分两种用法：

| phase | 发生在 task 的哪个状态 | 链路 |
|-------|---------------------|------|
| `exploring` | task = exploring（DAG 未定稿） | 跑候选 DAG + 假跑预览 → 等用户审阅 |
| `deliverable` | task = deliverable（DAG 已定稿） | 真跑定稿 DAG + 真写回客户库 |

### 2. task 层状态机（3 状态）

| 状态 | 含义 |
|------|------|
| `exploring` | DAG 未定稿——会话在探索，试 DAG 假跑中 |
| `deliverable` | DAG 已定稿——可反复真跑写回 |
| `archived` | 用户主动归档，历史保留 |

### 3. task_run 状态机（按 phase 分叉）

```
exploring 期（DAG 未定稿，全部假跑）：
  dry_running（跑候选 DAG + 假跑预览，含用户对 DAG 的审阅决定）
    ├── ready（用户采纳 → task: exploring → deliverable）
    └── cancelled（用户放弃这版，重新探索）

deliverable 期（DAG 已定稿，全部真运行）：
  running（真跑定稿 DAG + 真写回执行中）
    → awaiting_confirmation（写回前把影响行数摆给用户，等授权）
         ├── completed（用户授权并写回成功）
         ├── failed（用户授权后写回失败）
         └── cancelled（用户撤回授权）
```

**状态清单（7 个）**：

| 状态 | 轴 | 出现阶段 |
|------|-----|---------|
| `dry_running` | 运行中分词 | 仅 exploring（假跑） |
| `ready` | 形容词 | exploring 终态（DAG 就绪，从未真执行） |
| `running` | 运行中分词 | 仅 deliverable（真跑 + 真写） |
| `awaiting_confirmation` | 处境 | deliverable（等授权真写回） |
| `completed` | 过去分词 | deliverable 终态（生产执行完成） |
| `failed` | 过去分词 | deliverable 终态 |
| `cancelled` | 过去分词 | 两期共用终态（放弃） |

**关键不变量**：
- `ready` ≠ `completed`：ready = 探索出的 DAG 就绪（没真执行）；completed = 生产写回完成（真执行了）
- exploring 期永远不会走到 running / completed / failed（这些涉及真写客户库）
- deliverable 期没有 dry_running（进入 deliverable 后一切都是真运行）

### 4. dry-run 概念泛化

**不再专属于 deliver**。dry-run 是通用的「假跑预览」动作：
- exploring 期 task_run 的 dry_running = 假跑试 DAG（看效果，不真写）
- deliverable 期的「两道闸门」中：第一道闸门（用户授权前的预览）属 deliverable 期的 running 阶段产物；第二道闸门（写回前比对）是 awaiting_confirmation 到 running 之间的校验

### 5. RowImpact 命名

原 `DeliverPreview`（行数影响分解：affected/插/更/删/backup_id/taken_at）→ `RowImpact`。

## 二、backup 表（沿用 ADR-032，本轮不变）

- 每次 task_run 的假跑/真跑若触及客户库，都拍一张 backup（客户表当前状态）
- `deliver_run_id` 外键问题已随「task_run 合并」消解：backup 行的 `task_run_id` 外键在 task_run 建行时即存在，NOT NULL 成立
- 同一 task_run 重跑：UPDATE 同一行 + 覆盖 backup 表行（ref_count 联动旧 blob gc）

## 三、连锁改动清单（待实施）

| 改动 | 说明 |
|------|------|
| analysis_run + apply_run 两表 → task_run 单表 | 新 migration；phase 字段 |
| task 表加 status 列 | exploring / deliverable / archived（现表无 status） |
| `DeliverPreview` → `RowImpact` | Rust + 生成 TS/schema |
| 取消 `deliver-pending/*.json` | 审批状态收敛进 task_run 表 |
| deliver tool 入口 | 从「强制 ExtractionBatch」放开为「phase 判定后接受 Backup 为 source」 |
| 前端审批卡片 | 改读 task_run 表（Tauri command 查询 phase=deliverable & status=awaiting_confirmation） |

## 四、已交付对照

| 连锁清单项 | 落地 commit | 状态 |
|-----------|-------------|------|
| analysis_run + apply_run 两表 → task_run 单表 | `1cfbbe4`（migration 0007） | ✅ |
| task 表加 status 列（exploring/deliverable/archived） | `1cfbbe4`（migration 0007 ALTER TABLE） | ✅ |
| `DeliverPreview` → `RowImpact` 全局改名 | `1cfbbe4` | ✅ |
| 取消 `deliver-pending/*.json` 审批快照路径 | `1cfbbe4`（审批状态落 task_run 行） | ✅ |
| deliver tool 入口放行 ExtractionBatch\|Backup | 上一会话 `473b669` 之前已就绪 | ✅ |
| 前端审批卡改读 task_run 表 | `1cfbbe4`（`ApprovalRequest.deliverTaskRunId` 字段 + 审批卡透传） | ⚠️ 部分——Tauri 查询命令（`data_list_pending_delivers`）尚未提供；前端卡片只从 agent 推送事件触发 |

**遗留尾巴**（下一会话）：
- Tauri 命令查询 `phase=deliverable & status=awaiting_confirmation` 的 task_run 列表
- agent 路由层 task_run_id 回填（`PreparedCall.deliver_task_run_id` 当前恒 None）
- `backup.task_run_id` 在 finalize_execute 时通过 `attach_run` 回填
