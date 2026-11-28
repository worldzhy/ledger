# Expert Review — 2026-11-28 round 7

## 1. 锚点

| 字段 | 值 |
|---|---|
| 仓 | /Users/worldzhy/src/ledger |
| branch | dev |
| HEAD | 15ed950 |
| 工作树 | 25 文件 dirty（本会话 5 项任务改动） |
| 时间 | 2026-11-28 21:50 CST |
| scope | workspace（本会话全部未提交改动） |

## 2. 范围与方法

被审改动：
1. 文件预览 loading 动画（use-conversation-sidebar / inspector-panel）
2. 左右面板去掉宽度上限（view-shell）
3. example01 去中文（csv / README）
4. ErrorNotice 组件美化
5. rerun 异步化（Rust spawn + runId + run://finished 事件；前端 fire-and-forget）

方法：双角度并行——Rust 域 1 代理、前端域 1 代理；同基础模型（部分独立）。

## 3. 结论摘要

| 维度 | 评分 |
|---|---|
| 架构 | B |
| 契约 | C+ |
| 正确性 | B- |
| 健壮性 | B |
| 测试 | B |

## 4. P1（契约级）

### R1. 失败 runId 不落盘歧义

- 证据：`src-tauri/src/commands.rs:308-312` — spawn 内 `resolve` 失败（task 不存在 / analysis 找不到）时 emit `ok:false`，但 runId 是 spawn 前预生成的，从未落盘。
- 不变量：「用户拿到 runId = 该 run 已被系统接受」被打破。
- 修复方向：快速失败（resolve 之前）提到命令层同步执行；spawn 只包 execution.run。

### R2. 排队静默（原同步 busy 契约丢失）

- 证据：`crates/ledger-app/src/run.rs:179-194` — 两个 spawn future 共享同一 `Arc<Mutex<()>>`；第二个 spawn 在 lock 前完成 resolve（IO + Docker），才排队等第一个。前端看到 busy 转态而非立即 busy。
- 不变量：「并发触发立刻失败」被打破。
- 修复方向：spawn 前先 `try_lock`，拿不到立刻返回 busy。

## 5. P2（健壮性 / 视觉）

### F1. 成功 message 丢失

- 后端 `Ok` 分支也塞 message（如"结果需人工复核"）；前端只在 `!ok` 时弹错，review-panel 内无 analysis.message 展示出口。
- 修复方向：成功 + message 时走 notice 或 inspector 内提示。

### F2. main 区无 min-width 保护

- `view-shell.tsx:32,53` — 两侧 shrink-0 固定 width，中间 flex-1 无 min-width。side=800 + inspector=800 时 main 被压成细条，面板溢出。
- 修复方向：main 加 `min-w-[280px]`。

### F3. previewLoading 竞态

- `use-conversation-sidebar.ts:61-81` — 无 requestId / Abort。快速点 A→B，A 后返回覆盖 B 的内容；B 的 finally 提前转 false。
- 修复方向：加 requestId 或 path 校验。

### F4. ErrorNotice banner 布局漂移（预期内）

- 从贴边顶条变为悬浮圆角卡片，不再"压住"内容顶部。属设计意图，待用户确认。

## 6. 待运行时验证

### E1. 事件白名单

- `src-tauri/capabilities/default.json` 仅 `core:default` + dialog。Tauri v2 `core:default` 通常含 `event:default`，但未实测 — 需启动应用验证 `run://finished` 是否真能收到。

## 7. 误报剔除

- 无（两代理结论均经主会话读码复核）。

## 8. 已核验通过的不变量

- spawn future 满足 Send + 'static（`cargo check` 通过）。
- runId 在 Some 路径下必然相等（preferred_run_id 原样塞入 RunRequest.run_id）。
- `perform` 收窄安全（void 进入仅跳过 setSnapshot，不误写）。
- `setInspectorTab("runs")` 时序正确（同步先执行）。
- example01 tasks.json 与 scripts/ 目录一致。

## 9. 覆盖率清单

- 审了：本会话 25 个 dirty 文件的全部改动。
- 没审：未提交改动之外的既有代码、Rust 运行时行为（E1 待验证）、Docker sidecar。

## 10. 修复优先级

R1 + R2（契约级）→ F1（message 丢失）→ F2/F3（健壮性）→ E1（运行时验证）。

## 11. 台账指针

本报告 findings 即台账；无既有 findings.md 需 carry-over。
