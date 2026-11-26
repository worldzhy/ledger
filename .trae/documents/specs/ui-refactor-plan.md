# UI 重设计 Implementation Plan

> 状态（2026-11-26）：主界面已落地。左栏拆为 `src/features/conversation/sidebar/`，异步状态收敛到 `useConversationSidebar`；右栏抽为 `src/features/inspector/inspector-panel.tsx`，props 按 lineage / runs / preview / review 分组。下文为实施时的历史方案。

## Repository Research

### 当前界面结构

App.tsx 定义了 5 个导航项，权重相等：

| 导航项 | 当前定位 | 最终定位是否成立 |
|---|---|---|
| 📁 项目 | 选目录 + 管理连接/策略/授权 | 降级到"项目设置"，不是一等入口 |
| 💬 会话 | 对话 + agent 工具调用 + 审批 | **主界面**，ADR-000 要求的核心循环 |
| 🗄️ 数据 | 批次 + SQL + Diff（本次新加） | 合并进会话界面的左栏/右栏 |
| ▶️ 执行 | 手动输入命令跑容器（脚手架） | **删除**，agent 内部运行，用户不直接用 |
| ⚙️ 设置 | 引擎 + 镜像端点 + 模型端点 | 挪到应用菜单，边角入口 |

三个 ViewShell 用法：
- ConversationView（会话）：左栏 256px + 中间 + 右栏 420px
- DataView（数据）：左栏 256px + 中间 + 右栏 420px
- ProjectsView / SettingsView：只有主区或主区+左栏

**关键发现**：ConversationSidePanel（会话左栏）已经有折叠的 Section：项目切换 / 会话列表 / 数据源 / 规则 / 技能 / 记录。数据源里已经包含工作区文件列表、对比结果、连接管理。这是天然的扩展点。

### ADR-000 产品定位约束

> 界面主体：会话、产物、审批三块。代码是 agent 的工作语言，是可展开的中间表示，不是主界面。

用户画像：**业务数据处理人员**（不是开发者）。用业务语言表达意图，agent 负责探查、写代码、执行、展示、迭代。

一个项目 = 一个客户的复杂业务系统，涉及多种数据源（Postgres、Snowflake、API、CSV、XLSX），需要清洗、合并、探索。

### 数据源清单

会话左栏目前已有：
- ✅ 连接管理（ConnectionsCard，Postgres/SQLite/S3/HTTP/Snowflake）
- ✅ 工作区文件（CSV/XLSX/JSON/Parquet 导入）
- ✅ 对比结果（DiffRecord 列表）
- ❌ 抽取批次列表（ExtractionBatchSummary）
- ❌ SQL 查询记录（QueryAttempt/QueryRecord）——本次新加但只在独立数据 Tab
- ❌ 目录发现结果（Catalog / resources）
- ❌ 产物溯源 / 依赖图（概念上需要，界面上不存在）

---

## 最终界面方案

### 导航重组

**顶层导航从 5 项砍到 1 项（会话）+ 边角菜单**：

```
┌──────┬────────────────────────────────────────────────────┐
│  L   │  ledger  ·  <当前项目名>  ·  ⚙️  📋                 │
│      ├────────────────────────────────────────────────────┤
│ 💬   │                                                    │
│      │                                                    │
│ (隐  │              会话主界面                             │
│  藏) │                                                    │
│      │                                                    │
│      │                                                    │
└──────┴────────────────────────────────────────────────────┘
```

- 左侧导航栏**只剩一个图标**（💬 会话），因为它是唯一的主界面
- 顶部 header 显示当前项目名 + 右上角两个图标：⚙️（设置）和 📋（运行记录/审计入口，折叠的执行 + 项目信息）
- 项目通过会话左栏的下拉切换，不需要独立导航项
- 设置是边角入口，不是 Tab

### 会话主界面（三栏，复用现有 ViewShell）

```
┌─────────────────┬──────────────────────────────┬──────────────────────┐
│ 左栏 280px      │ 中间主区（自适应）              │ 右栏 440px            │
│                 │                              │                      │
│ ┌─────────────┐ │ ┌────────────────────────┐   │ ┌──────────────────┐ │
│ │ 项目 ▾       │ │ │ 消息流（用户消息 +      │   │ │ [审批] [产物]     │ │
│ │ [新建] [临时]│ │ │ agent 回复 + 工具调用   │   │ │ [溯源] [数据预览] │ │
│ └─────────────┘ │ │   折叠块 + 产物卡片）   │   │ ├──────────────────┤ │
│                 │ │                        │   │ │                  │ │
│ 会话列表         │ │                        │   │ │ (根据选中的 Tab)  │ │
│ • Q1 对账 ...   │ │ ├────────────────────┤   │ │                  │ │
│ • Q2 客户画像   │ │ │ Composer 输入框      │   │ │                  │ │
│                 │ │ └────────────────────┘   │ │                  │ │
│                 │ │                        │   │ │                  │ │
│ ── 数据源 ──    │ │                        │   │ │                  │ │
│ 工作区文件      │ │                        │   │ │                  │ │
│ • upload.csv    │ │                        │   │ │                  │ │
│                 │ │                        │   │ │                  │ │
│ 数据库连接      │ │                        │   │ │                  │ │
│ • e2e-postgres  │ │                        │   │ │                  │ │
│                 │ │                        │   │ │                  │ │
│ 批次（新）      │ │                        │   │ │                  │ │
│ • customers 5行 │ │                        │   │ │                  │ │
│ • orders 6行    │ │                        │   │ │                  │ │
│ [发现/抽取]     │ │                        │   │ │                  │ │
│                 │ │                        │   │ │                  │ │
│ 查询（新）      │ │                        │   │ │                  │ │
│ • q1 3行 ✅     │ │                        │   │ │                  │ │
│ • q2 失败 ⚠️    │ │                        │   │ │                  │ │
│ [SQL 面板入口]  │ │                        │   │ │                  │ │
│                 │ │                        │   │ │                  │ │
│ 对比结果        │ │                        │   │ │                  │ │
│ ── 规则 ──      │ │                        │   │ │                  │ │
│ ── 技能 ──      │ │                        │   │ │                  │ │
│ ── 记录 ──      │ │                        │   │ │                  │ │
└─────────────────┴──────────────────────────────┴──────────────────────┘
```

### 右栏 Tab 方案（替代单一 Inspector）

把当前右栏的单一预览面板改成多 Tab 切换：

| Tab | 内容 | 来源 |
|---|---|---|
| **审批** | 待批准的工具调用（沿用 approvals 状态） | 现有，ConversationView 已有 approvals 逻辑 |
| **产物** | 最近生成的文件/表格/Diff 清单，点击可预览 | 合并 dataFiles + diffs + 批次 + 查询记录 |
| **溯源**（新） | 选中产物的依赖链：它来自哪个批次/哪个 SQL/哪个运行记录；向下展开它被谁消费 | 概念设计阶段，可能先做只读列表 |
| **数据预览** | 复用现有 ArtifactPreviewPanel，产物/批次/查询/Diff 点击后切换到这个 Tab 并展示 | 现有 |

右栏 Tab 切换状态由 ConversationView 管理，初始显示**审批**（有待处理时）或**产物**。

### 会话左栏新增 Section

在现有 Section 基础上增加 2 个折叠段：

#### 新增：批次 Section

合并自当前独立的数据 Tab + ConversationSidePanel 的隐式数据源：

```
── 批次 ──
ledger_demo.customers  · 5 行 · 已提交  [发现] [抽取]
ledger_demo.orders     · 6 行 · 已提交

点 [发现] → 弹窗：选择连接 → 读取 catalog → 列资源列表
点 [抽取] → 对选中的资源执行 extract → 新批次出现
点批次行 → 右侧切换到"数据预览"Tab 并展示 Parquet 内容
```

#### 新增：查询 Section

合并自本次新加的 QueryPanel：

```
── SQL 查询 ──

[+ 新建查询]        ← 点开一个内联/抽屉式 SQL 编辑面板

最近查询：
q1  customers  JOIN  orders   6 行 ✅    ← 点一下载入结果到预览
q2  语法错误 INTERNAL           ❌

(如果 agent 在会话中自动跑了查询，这里自动追加记录)
```

新建查询面板是当前 QueryPanel 的精简版：输入 SQL + 勾选批次/指定别名 + 运行按钮，**但内嵌在左栏 section 展开后**，不是独立页面。

### 删除的界面

| 删除 | 原因 |
|---|---|
| ▶️ 执行 Tab | 手动命令执行是脚手架；agent 在容器内运行，用户不直接操作 |
| 🗄️ 数据 Tab | 功能全部合并进会话左栏的批次/查询 section |
| 📁 项目 Tab（独立） | 项目切换降为左栏下拉；项目设置（连接/策略/授权）合并进左栏对应 section |

### 设置（⚙️ 图标弹出菜单）

点击 header 右上角 ⚙️ 打开一个 popover，内容按类别分组：

```
┌─────────────────────────┐
│  项目设置                │  ← 当前项目的连接/策略/授权（原 projects-view 主区内容）
│    数据源连接            │
│    上下文策略            │
│    授权规则              │
│                         │
│  执行环境                │  ← 原 settings-view
│    容器引擎              │
│    环境自检              │
│                         │
│  模型端点                │  ← 原 settings-view
│                         │
│  管理项目...             │  ← 打开原项目列表（添加/删除目录）
│  关于 Ledger             │
└─────────────────────────┘
```

---

## Files and Modules

### 第一阶段：导航砍半 + 主界面合并

| 文件 | 变更 |
|---|---|
| `src/App.tsx` | 砍掉 projects/data/run/settings 四个 Tab 路由；只保留 conversation；header 显示项目名 + 右上角 ⚙️ 和 📋 图标；侧边栏只剩一个 💬 按钮；删除 ProjectsView/RunView/SettingsView 条件分支 |
| `src/features/shell/view-shell.tsx` | 考虑加宽 default side 到 280px、inspector 到 440px；其余不变（三个 view 都在用） |

### 第二阶段：会话左栏扩展

| 文件 | 变更 |
|---|---|
| `src/features/conversation/context-side-panel.tsx` | 新增 2 个 Section：批次（CatalogPanel + BatchPanel 的精简版）、SQL 查询（QueryPanel 的精简版 + 最近查询列表）；数据源 Section 重命名并加入连接管理入口 |
| `src/features/data/use-data-workbench.ts` | 抽取 `useDataBatchQueries` hook（批次 + catalog + query 记录），被会话左栏复用 |
| `src/features/data/batch-panel.tsx` | 精简为左栏折叠内可用的紧凑版本（去掉大表格，改成按钮列表） |
| `src/features/data/catalog-panel.tsx` | 同上，精简为发现 + 资源列表 |
| `src/features/data/query-panel.tsx` | 精简为内联 SQL 编辑 + 运行 + 最近查询列表 |

### 第三阶段：右栏 Tab 化

| 文件 | 变更 |
|---|---|
| `src/features/conversation/conversation-view.tsx` | 把当前单一的 inspector（contextOpen / preview / diffPreview / diffError / previewError 多个状态互斥）改成 Tab 驱动；审批 Tab 显示 approvals 列表；产物 Tab 汇总 dataFiles + diffs + 批次 + 查询；溯源 Tab 先占位；数据预览 Tab 复用 ArtifactPreviewPanel |
| `src/features/run/artifact-preview-panel.tsx` | 不动，被右栏"数据预览"Tab 复用 |

### 第四阶段：设置弹层 + 清理

| 文件 | 变更 |
|---|---|
| 新增 `src/features/settings/settings-popover.tsx` | Popover 组件，内容分组：项目设置（ConnectionsCard + ContextPolicyCard + GrantsCard）、执行环境（EngineCard + EnvironmentCard）、模型端点（ModelEndpointsCard） |
| 新增 `src/features/projects/project-selector.tsx` | 项目列表（添加/删除/切换）的紧凑版本，塞进 popover 或左栏 |
| 删除/废弃 | `src/features/data/data-view.tsx`、`src/features/run/run-view.tsx`、`src/features/projects/projects-view.tsx`、`src/features/settings/settings-view.tsx` — 内容已全部吸收到左栏和 popover |

### 不动的文件

- 所有 Rust 后端代码（Tauri command、connector、query worker）
- `src/lib/api.ts`、`src/lib/generated/*`（类型和 API 层）
- `src/components/ui/*`（Card/Badge/Button/Input/Textarea/Separator 基础组件）
- `src/index.css`（样式 token）
- `src/features/run/artifact-preview-panel.tsx`（被右栏复用）
- `src/features/conversation/message-list.tsx`、`composer.tsx`、`use-conversation.ts` 等核心对话组件
- 本次新加的 `src/features/data/diff-panel.tsx`（保留给内联使用，但不再是独立卡片）
- `src/features/settings/connections-card.tsx`、`context-policy-card.tsx`、`grants-card.tsx`（被 popover 复用）

---

## Implementation Steps

### Phase 1 — 导航砍半，只保留会话主界面

1. `App.tsx`：导航数组砍到只剩一个 💬；header 右侧加 ⚙️ 和 📋 图标按钮；所有 view 条件分支替换为单一 ConversationView 渲染；props 把原 snapshot/workspace/onRefresh 等透传进去
2. 删除 data-view / run-view / settings-view / projects-view 的 import 和渲染
3. 确认 `npm run verify` 和 `npm run build` 通过
4. 手动启动 Tauri 验证：界面只显示会话，项目切换在左栏下拉里工作

### Phase 2 — 会话左栏吸收数据源/批次/SQL

5. 新增 `useDataBatchQueries` hook（从 useDataWorkbench 拆分出批次/catalog/query 三个 state + 对应 actions）
6. ConversationSidePanel 新增"批次"Section：CatalogPanel 精简（发现按钮 + 资源按钮列表）+ BatchPanel 精简（批次按钮列表，带"抽取"按钮）
7. ConversationSidePanel 新增"SQL 查询"Section：QueryPanel 精简（SQL textarea + 运行 + 最近查询列表）
8. 批次和查询行点击 → 右栏切换到数据预览 Tab（Phase 3 先做 placeholder）
9. 验证：手动走一遍 Join + 预览 + Diff 流程，从左栏入口全部可达

### Phase 3 — 右栏 Tab 化

10. 新增 `InspectorTabs` 组件：四个 Tab 切换，每个 Tab 是 slot
11. 审批 Tab：显示 approvals（审批请求列表 + 允许/拒绝按钮）
12. 产物 Tab：汇总 dataFiles + diffs + 批次 + 查询为统一产物列表
13. 溯源 Tab：先占位（标题 + "溯源视图设计中"提示），不阻塞整体 UI 重构
14. 数据预览 Tab：复用 ArtifactPreviewPanel；任何产物/批次/查询点击都切到这里
15. 验证：所有预览路径（批次行、查询结果、Diff 结果、工作区文件）都正确切 Tab + 展示

### Phase 4 — 设置弹层 + 废弃旧文件

16. 新增 `settings-popover.tsx`：用 @/components/ui 的 Popover（需要先添加 shadcn Popover 组件），分组展示项目设置 + 执行环境 + 模型端点
17. 确认项目设置的连接/策略/授权改动仍然保存生效（ConnectionsCard 等组件不改，只是换了父容器）
18. 删除废弃文件：data-view / run-view / projects-view / settings-view
19. 全局 Grep 确认没有残留 import
20. `npm run verify` + `npm run build` + `npm run types:generate` + 格式检查

---

## Dependencies and Considerations

- **Popover 组件**：当前 `src/components/ui/` 只有 card/badge/separator/button/textarea/input。需要先添加 shadcn 的 Popover（Dialog/Popover/ScrollArea）才能做设置弹层。Phase 4 依赖它。
- **DiffPanel 当前位置**：DiffPanel 目前在独立的数据 Tab。会话左栏的数据源 Section 已有"对比结果"列表，但只有查看/预览入口。Phase 2 或后续需要加内联 Diff 运行能力（选择两个批次 + keyColumns → 跑 Diff）。
- **snapshot / workspace / projects 透传**：当前 App.tsx 里这些 props 分发给不同 view，Phase 1 后要集中传给 ConversationView。
- **busy 全局状态**：App.tsx 里 `perform` 设置的 busy 状态会锁定 UI。Phase 1 后只剩一个 view，busy 传递更简单。
- **ADR 不冲突**：本次不改 Rust 后端、不改 API schema、不改 ADR 001-016 任何决策，只改前端壳层和组件组合。

---

## Validation

- `npm run verify`（tsc 类型 + Prettier 格式 + generated check）
- `npm run build`（Vite + tsc --noEmit）
- `cargo test --workspace`（后端回归）
- 启动 Tauri dev，手动走一遍：
  1. 打开应用 → 只有一个 💬 导航图标 ✓
  2. 左栏项目下拉能切换项目 ✓
  3. 左栏批次 Section 能发现 + 抽取 Postgres 表 ✓
  4. 左栏 SQL Section 能写 SQL + 运行 + 预览 ✓
  5. 右栏 Tab 切换：审批 / 产物 / 溯源(占位) / 数据预览 ✓
  6. ⚙️ 弹出设置，能编辑连接 + 保存 ✓
  7. 📋 弹出运行记录列表 ✓
  8. 会话正常发消息 + agent 正常执行工具调用 ✓

---

## Risks

- **Popover 组件缺失**：Phase 4 需要 shadcn Popover。如果添加 popover 组件引入额外依赖或有兼容性问题，可降级为简化的 Dialog（点击设置图标打开全屏模态框）。
- **useDataBatchQueries hook 状态隔离**：批次/SQL/Diff 的 state 当前用 useDataWorkbench 聚合在一起。拆分出独立 hook 时要确保 API 层调用不走错路径。可接受 Phase 2 直接在 ConversationView 里组合两个 hook，不强行拆分。
- **删除独立 view 后的渐进迁移**：某些 view 可能有隐式依赖（例如 RunView 的 RunRecordView 可能被别处引用）。删除前全局 Grep 确认引用。
- **溯源 Tab 先占位**：这是一个已知的后续功能，明确标注"设计中"比空着好。
