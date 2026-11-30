# Deliver Dry-Run 重定义实施计划（DeliverRun 生命周期前置）

> 状态：待实施。本轮会话已完成全部设计决策，此文档为落地依据。
> 关联：ADR-019（两道闸门）、ADR-029（deliver_run 表）、ADR-032（backup）。

## 一、命名定稿（本轮拍板）

| 旧名 | 新名 | 含义 |
|------|------|------|
| `DeliverPreview` | `RowImpact` | 行数影响分解（affected/插/更/删/backup_id/taken_at） |
| `DeliverPending` | `DeliverDryRun` | 一次 dry-run 的全部结果容器（plan + row_impact + source + 状态） |
| `deliver-pending/<id>.json` 文件 | 取消，收敛进 deliver_run 表 | 不再落文件 |

## 二、核心概念重定义

**dry-run 第一跑 = deliver 动机形成 = deliver_run 行诞生。**

deliver_run 从「execute 后的审计记录」重定义为「一次写回意图的全生命周期」：

```
status: dry_run  →  approved  →  executed
（dry-run 第一跑建行）（用户批准）（执行完成）
```

## 三、状态机定稿（2026-11-30 用户拍板）

### 状态清单（6 个，全部在「系统此刻在干嘛」这条轴上）

| 状态 | 含义 | 类别 |
|------|------|------|
| `dry_running` | 正在跑 dry-run（假跑，含第二道闸门那次） | 运行中 |
| `awaiting_confirmation` | dry-run 跑完，停着等用户确认改动预估 | 运行中 |
| `running` | 正在真写客户库 | 运行中 |
| `completed` | 真写完了 | 终态 |
| `failed` | 真写失败 | 终态 |
| `cancelled` | 用户放弃了这次执行 | 终态 |

### 流转

```
dry_running ──跑完──> awaiting_confirmation
   ↑                      │
   │                      ├──批准+第二道闸门比对通过──> running
   │                      │                              │
   │                      │                              ├──成功──> completed
   │                      │                              └──失败──> failed
   │                      │
   │                      ├──批准+第二道闸门比对失败──> dry_running（退回重跑，用户重看）
   │                      │
   │                      └──放弃──> cancelled
   │
   └── 用户改映射重跑 ── 循环（UPDATE 同一行）
```

**关键设计决策（本轮拍板）**：
- `awaiting_confirmation` 不是 `open`/`awaiting_review`/`dry_run_finished`——描述「等用户确认改动预估」这个处境，不是「票据开着」也不是「动作完成」
- 「批准」是瞬间动作不是独立状态（用户点按钮 → 系统背地里跑第二道闸门 → 直接 completed/failed/stale）
- `stale`（比对失败）不是独立状态——退回 awaiting_confirmation 让用户重看，用户界面上无变化

### cancelled 的触发（待定）

用户在审批卡片上「放弃」按钮。**当前代码无此按钮**——是否加、何时加，待实施时拍。未上线系统可先不加，run 停在 awaiting_confirmation 允许一直等。

## 四、结构

```rust
pub struct RowImpact {
    pub affected_rows: u64,
    pub inserted_rows: Option<u64>,
    pub updated_rows: Option<u64>,
    pub deleted_rows: Option<u64>,
    pub backup_id: Option<String>,   // 本次 dry-run 拍的 backup
    pub taken_at: String,
}

pub struct DeliverDryRun {          // = deliver_run 行
    pub deliver_run_id: String,
    pub plan: DeliverPlan,
    pub row_impact: RowImpact,
    pub source: DataSetRef,          // ExtractionBatch 或 Backup（恢复）
    pub status: String,               // dry_running / awaiting_confirmation / running / completed / failed / cancelled
    pub created_at: String,
    pub confirmed_at: Option<String>, // 用户确认时刻（原 approved_at 改名）
    pub executed_at: Option<String>,
    pub written_rows: Option<i64>,
    pub second_gate_passed: Option<bool>,
}
```

## 五、与 task 的关系（ADR-028 最新设计）

- **task（会话=任务窗口）** 是比 deliver_run 更高一层的实体——一次会话内可能多次 analysis_run（探索）→ 多次 deliver_run（写回）。注：业务活动层的 "Apply"（把数据产物作用到客户系统）语义保留，但系统层命令名一律用 `Deliver`（ADR-030 定稿）
- **deliver_run 是 task 内的一次具体写回执行**——不是 task 本身
- **cancelled 是 deliver_run 层的状态**（用户放弃了这次写回执行），不是 task 层的状态
- **客户确认成功是某一次 deliver_run 的结果**，不是 task 层的事——task 层不体现「客户确认」
- **「可重复执行」不是实体化模板**——由同一 task 内反复发起新的 analysis_run + deliver_run 交替迭代实现，不产生 repeatable task 实体

### task 层状态机（2026-11-30 用户拍板，词性统一）

| 状态 | 含义 | 类别 |
|------|------|------|
| `analyzing` | 分析期——会话在探索，analysis_run 试算中，DAG 未定稿 | 运行中（现在分词） |
| `deliverable` | DAG 已定稿——task 可以被交付了，可反复 deliver_run | 处境（形容词） |
| `archived` | 用户主动归档，历史保留 | 终态（过去分词） |

**轴对齐**：与 deliver_run 层同一套轴——运行中分词（dry_running/analyzing）→ 处境（awaiting_confirmation/deliverable）→ 终态（completed/failed/cancelled/archived）。

**关键不变量**：
- task 层只看「DAG 定没定稿」——不关心某一次 deliver_run 的客户确认结果
- DAG 定稿那一刻 = task 从 `analyzing` → `deliverable`
- 客户确认成功是某一次 deliver_run 的事，不改变 task 状态

## 六、不变量（同一 deliver_run 内）

重跑 dry-run（用户改映射后）：
1. **UPDATE 同一行** DeliverDryRun（row_impact/taken_at 换新），绝不 INSERT 新行
2. **backup 表行**：先 DELETE 该 run 旧 backup 行（ref_count--），再 INSERT 新 backup 行（ref_count++）
3. **实体 parquet 文件**：旧 backup 行删后 ref_count=0 → `parquet_store.gc()` 扫到 → `remove_file` 回收

**结果**：同一 run 对外永远只呈现「最新一次 dry-run」状态——一行 DeliverDryRun + 一行 backup。

**不同 deliver_run**：各自保留 backup（不同时间点的真实快照）。

## 五、source=Backup（恢复）的正确关系

- `row_impact.backup_id` 永远指「本次 dry-run 新拍的 backup」，挂本次 deliver_run_id
- `source = DataSetRef::Backup { backup_id, sha256 }` 指「输入数据来自某张旧 backup」
- 两者不混：输入来自哪，记在 source 字段；本次拍了哪张新 backup，记在 row_impact.backup_id

## 六、连锁改动清单

| 改动 | 说明 |
|------|------|
| `DeliverPreview`→`RowImpact` | 结构体改名（Rust + 生成 TS/schema） |
| `DeliverPending`→`DeliverDryRun` | 结构体改名，收敛进 deliver_run 表 |
| deliver_run 提前到 dry-run 建 | dry-run 第一跑 insert 行；execute 只 UPDATE |
| 取消 `deliver-pending/*.json` | 前端审批卡片改读 deliver_run 表（Tauri command） |
| backup 外键回滚 NOT NULL | 时序通了（dry-run 建行时 deliver_run_id 就存在）；本轮已先做的可空补丁(backup.rs Option)回滚 |
| Backup 放开为 deliver source | deliver tool 入口已 match 放行（本轮已做一半） |
| 重跑 dry-run 覆盖逻辑 | UPDATE 行 + DELETE/INSERT backup 行（ref_count 联动） |

## 七、已完成 vs 待做

**本轮已提交（未推送）**：
- `535544b` TableRef→DataSetRef 纯重命名
- `473b669` DataSetRef::Backup 变体 + backup.rs CRUD + resolve 路径
- `0cb8d54` resolve_table_ref→resolve_data_set_ref
- `backup.rs` deliver_run_id 改 Option（A 方案补丁，待本计划落地后回滚）
- deliver tool 入口 dry_run match 放行 ExtractionBatch|Backup

**待新会话实施**：
1. RowImpact / DeliverDryRun 改名 + 重新生成 TS/schema
2. deliver_run 状态机前置（dry-run 建行）
3. 取消 pending 文件，前端审批改读 deliver_run 表
4. 重跑覆盖逻辑（UPDATE 行 + backup 行覆盖 + ref_count 联动）
5. backup 外键回滚 NOT NULL，回滚 backup.rs Option 补丁
6. execute 入口放开 source=Backup（pending 键问题随「收敛进表」自然消解）
