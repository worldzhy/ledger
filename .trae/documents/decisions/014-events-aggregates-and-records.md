# 014 事件、聚合与审计记录

- 状态：已接受
- 日期：2026-11-24
- 相关：ADR-011、ADR-012、ADR-013

## 背景

`RunRecord` 是容器执行记录，`Extraction` 是数据事件，`Diff` 是分析结果。曾考虑用一个统一的 `RunRecord` 承载三者，但数据事件会因此依赖可归档的执行记录，违反 ADR-011 决策二；用父类型或标签联合同样会掩盖三者的生命周期差异。

## 决策一：三个独立聚合

| 聚合 | 是什么 | 产出 | 生命周期 | 可重算 |
| --- | --- | --- | --- | --- |
| `RunRecord` | 执行事件 | 日志、工件、退出码、快照 | 可归档 | 是 |
| `Extraction` | 数据事件 | 不可变批次、schema、水位 | 长于运行记录 | 否，重跑产生新批次 |
| `Diff` | 分析结果 | 差异结果、两侧输入引用 | 独立保留 | 是，由输入重算 |

- 不设共同父类型，不使用标签联合。
- 跨聚合只通过 id 引用，不共享生命周期。

## 决策二：共享来源用值对象

```
Provenance {
  trigger: agent | manual | retry,
  sessionId?: string,
  runId?: string,
  toolCallId?: string,
  sourceExtractionId?: string,
  startedAt: timestamp,
  finishedAt: timestamp,
}
```

- `trigger = agent`：`sessionId` 与 `toolCallId` 必填
- `trigger = manual`：`sessionId` / `runId` / `toolCallId` 可空
- `trigger = retry`：`sourceExtractionId` 必填
- `runId` 可选，仅当该操作在容器运行中被触发
- `Provenance` 内嵌在 `RunRecord` 之外的两类记录中，不继承

## 决策三：运行历史是投影

- Activity 视图按 `startedAt` 合并三类记录，只在读取时生成，不落统一表。
- 每类记录自己的 id 是权威身份，不引入公共 `runId`。
- 清理策略各自独立：`RunRecord` 可归档；`Extraction` 与 `Diff` 按保留策略清理，互不牵连。

## 决策四：输入必须内容固定

- `ExtractionBatch` 天然不可变，直接以 `extractionId` 引用。
- `WorkspaceFile` 必须记录 `sha256`；执行前校验，内容变化报 `INPUT_CHANGED`。
- `QueryResult` 必须先物化为不可变结果文件，再作为输入引用。
- `Dataset` 不作为 diff 输入；执行前解析为具体 `extractionId` 并写入记录。

## 被否方案

| 方案 | 否决理由 |
| --- | --- |
| 统一 `RunRecord`（标签联合） | 数据事件依赖可归档记录，违反 ADR-011 决策二 |
| `OperationRecord` 父类型 | 多一层结构，没有新增语义 |
| 不记录 manual 操作 | 无法追溯，也不满足零容忍三件套 |

## 影响

- `ledger-core` 新增 `Provenance`；`ExtractionRecord` 与 `DiffRecord` 内嵌该值对象。
- 界面新增 Activity 视图，合并三个数据源，不新增存储。
- 错误码新增 `INPUT_CHANGED`。
- `RunRecord` 保持容器语义，不扩宽为通用记录。
