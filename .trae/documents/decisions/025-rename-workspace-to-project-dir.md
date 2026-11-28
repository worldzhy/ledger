# 025 workspace 改名 project_dir

- 状态：已实施
- 日期：2026-11-28

## 背景

代码中用户打开的项目目录在参数、字段、类型、命令、模块等多个边界上普遍沿用 `workspace` 一词（`workspace: &Path`、`ToolContext.workspace`、`RunRequest.workspace`、`WorkspaceSummary`、`WorkspaceReadTool`、`set_workspace` IPC 命令等）。但 `workspace` 本义是"工作空间/操作域"，不是"项目目录路径"——同一个词在代码里同时承担两个语义：

1. **操作域概念**：ADR-024 命名的 `ledger-workspace` crate（数据操作的工作空间）
2. **项目目录值**：用户打开的磁盘目录路径

两个语义撞在同一个标识符上，违反"同一个值只能有一种拼法"的命名规则。

## 决策：按语义维度划边界，项目目录一侧全改 project_dir

改名不按"出现位置"粗暴全局 sed，而按**语义维度**划边界：

- **值维度**（路径参数、结构体字段、React props、IPC 命令名）：项目目录 → `project_dir` / `projectDir`
- **概念维度**（`ledger-workspace` crate 名）：操作域 → 保留 `workspace`

### 改名清单

| 类别 | 现名 | 新名 |
|------|------|------|
| 函数参数 | `workspace: &Path` | `project_dir: &Path` |
| 非序列化结构体字段 | `ToolContext.workspace` / `AgentRuntime.workspace` / `RuntimePaths.workspace` / `SnapshotRequest.workspace` / `WorkspaceService.workspace` | `project_dir` |
| 序列化结构体字段（跨语言） | `RunRequest.workspace` / `AppSnapshot.workspace` / `AppConfig.workspace` | `project_dir`（wire → `projectDir`，TS 自动重生成） |
| React 组件 props | `workspace: string \| null` | `projectDir` |
| 类型名 | `WorkspaceDataFile` | `ProjectFile` |
| 类型名 | `WorkspaceSummary` | `ProjectDirSummary` |
| 类型名 | `WorkspaceService`（crates/ledger-app） | `ProjectService` |
| 类型名 | `WorkspaceReadTool` / `WorkspaceWriteTool` | `ProjectReadTool` / `ProjectWriteTool` |
| Tool wire 名 | `workspace.read` / `workspace.write` | `project.read` / `project.write`（LLM prompt 文案同步） |
| 函数名 | `list_data_files()` | `list_project_files()` |
| Tauri IPC 命令 | `set_workspace` | `open_project` |
| Tauri IPC 命令 | `workspace_data_files` | `list_project_files` |
| 模块名（src-tauri） | `crate::workspace`（解析活动项目） | `crate::project` |
| 模块名（agent-runtime） | `crate::workspace`（summarize/scan 模块） | `crate::project_dir_summary` |

### 类型命名判据

`ProjectFile` 命名推理：旧名 `WorkspaceDataFile` 把"数据"和"文件"两个同义反复的词堆在一起——文件本来就是字节集合。这个类型的本质是"项目目录下、可被数据管线引用的外部文件条目"，最朴素的命名是 `ProjectFile`（项目里的文件），不引入"原材料"等抽象隐喻。

`ProjectDirSummary` 命名推理：该类型字段为 `{ path, file_count, total_bytes }`，全部是目录级聚合，不是整个项目状态的摘要。命名血缘直接对齐参数 `project_dir` 的 PascalCase 形式。

## 不改的硬边界

| 项 | 保留理由 |
|----|---------|
| `ledger-workspace` crate 名 | ADR-024 已定的"操作域"概念 |
| `.ledger/` 磁盘目录名 | 持久布局不变 |
| 容器挂载点 `/workspace` | 基础设施层 mount 路径，非产品命名 |
| LLM prompt 自然语言 "the workspace" | 英文文案，非代码标识符 |
| connector `source` 概念（远端库表） | 与 `ProjectFile`（磁盘文件）并列输入源，不撞 |
| `deps/mod.rs::workspace_root` | 语义不同：Python/Node 项目根（uv sync 的 `--project`） |

## 影响

- **跨语言 wire 契约变更**：`RunRequest.workspace` → `projectDir`、`AppSnapshot.workspace` → `projectDir`、`AppSnapshot.workspaceSummary` → `projectDirSummary`（camelCase 自动推导）。`#[derive(TS, JsonSchema)]` 类型需重新生成 `src/lib/generated/`。
- **Tauri IPC 命令名变更**：`set_workspace` → `open_project`、`workspace_data_files` → `list_project_files`。`src-tauri/src/bindings.rs` 与前端 `src/lib/bindings.ts`、`src/lib/api.ts` 同步改。
- **磁盘配置兼容**：`AppConfig.workspace` 是落盘 JSON 字段。改名后旧配置文件的 `"workspace"` key 读不到，用户活动项目目录丢成 `None`。按"未上线系统禁止考虑迁移问题"规则，**不加 serde alias 兼容**，用户重新打开项目即可。

## 迁移

1. Rust 端：按清单逐文件改名，避免全局 sed 误伤 `ledger_workspace::` 引用、`/workspace` mount 字面量、`workspace_root` 依赖装配参数。
2. 重新生成 TS 类型：`cargo run --bin export-types`（或同等命令）覆盖 `src/lib/generated/` 与 `schemas/`。
3. 前端：扫 `src/` 下所有 `.workspace` 读点改为 `.projectDir`，所有 `workspace:` props 改为 `projectDir:`，所有 `commands.workspaceXxx` 调用改为新命令名。
4. 验证：`cargo test --workspace` + `cargo fmt --check` + 前端 `tsc`。
