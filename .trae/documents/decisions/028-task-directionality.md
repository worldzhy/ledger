# 028 任务单向性：执行任务与还原任务是两种独立 task

- 状态：已采纳
- 日期：2026-11-29
- **supersedes：ADR-027**（027 把回滚当成 write_back 的 mode 变体与 execute 的影子，本 ADR 推翻该模型）
- 相关：ADR-019（回滚分档与两道闸门）、ADR-023（编排归位）、ADR-006（运行留痕）
- 依据：2026-11-29 用户四次澄清拍板

## 背景

ADR-027 把「回滚」设计为 `WriteBackMode::Rollback`——同一个 write_back 操作的反向模式，且 `finalize_rollback` 强制「必须先有 forward execute record 才能 rollback」，并以 `rolls_back_run_id` 把还原锚定在「被撤销的那次执行」上。

用户四次澄清推翻了这个隐含前提：**回滚不是执行的影子，也不是同一个操作的变体**。

## 决策：task 是单向、一件事、可独立存在

一个 task 只做一件事，要么执行成功、要么执行失败。它**单向**，不存在「同一个 task 有两个方向」：

| task 类型 | 业务含义 | 数据方向 | 可否独立存在 |
| --- | --- | --- | --- |
| **执行任务（execute task）** | 把数据传回业务系统数据库 | 正向写回 | 是 |
| **还原任务（restore task）** | 把数据库某些记录**还原到某个还原点** | 用还原点恢复 | 是 |

**两者是不同的 task 类型**，不是同一个操作的两个 mode。一个 task 可以只有执行、可以只有还原、也可以两者都有——但「都有」是指**两个独立 task 的松散分组**，不是一个 task 内部两个方向。

## 决策：配对 = 松散分组，非强制血缘

执行任务和还原任务**可以有关联，也可以没关联**。关联是广义的、松散的分组：

- 不是系统自动配对。
- 不是 record 内嵌的强制血缘字段。
- 用户可以把任意执行任务和任意还原任务归为一组，也可以不归。

## 决策：还原点是独立实体，两种产生方式

还原任务的输入是「一个还原点引用 + 目标库」。还原点**独立于任何 execute 历史**，产生方式：

1. **用户自己写逻辑脚本产生**的还原点。
2. **借用执行任务的 before-image**（execute 时自动落的 before.parquet）。

方式二是方式一的特例：before.parquet 只是「众多还原点来源之一」，不是还原任务的唯一前置。还原任务**不依赖「之前有没有 execute」**。

## 对已实施代码的返工判定（2026-11-29 取证）

以下已推送内容（`9cbe8e8` 契约层、`c3a093c` 控制面编排）方向错误，待重构：

| 已实施 | 错误根因 | 返工方向 |
| --- | --- | --- |
| `WriteBackMode::Rollback` 枚举变体 | 把还原锁成 write_back 的 mode | 删除该变体；还原是独立 task 类型 |
| tools 层 `data.write_back` 的 `mode=rollback` 分支 | 同一个 tool 处理两种 task | 另起独立 restore tool（如 `data.restore`） |
| `finalize_rollback` 复用 forward.plan | 还原任务输入是还原点引用，不读 forward record | 重写为「读还原点 → 还原目标库」 |
| `WriteBackRecord.is_rollback` / `rolls_back_run_id` | 还原是独立 task，不该嵌在 write_back record | 归 restore 侧独立留痕；删除强制血缘字段 |
| `read_last_record` 强制「必须有 forward record」 | 还原任务可独立存在 | 删除前置依赖 |

## 跨宿主检验

- 还原任务复用 connector 的写通道（目标库恢复），但 wire 上是独立操作，不经过 write_back 的两道闸门——还原点本身已是「用户确认过的快照」。
- 松散分组是视图层概念（把相关 task 归组展示），不侵入 wire 契约与留痕模型。
- 未上线系统无数据迁移包袱：上述已推送代码可直接重构，不做兼容。

## 影响

- ADR-027 正文保留（历史快照），但其决策一/三/四被本 ADR 推翻。
- 下一里程碑：按本 ADR 重构契约层与控制面编排；新增独立 restore task 类型与 tool；前端提供「还原任务」独立入口，执行任务与还原任务在视图层松散分组。
