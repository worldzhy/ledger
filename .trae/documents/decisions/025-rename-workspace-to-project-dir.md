# 025 workspace 参数改名 project_dir

- 状态：已接受（设计定稿，未实施）
- 日期：2026-11-28

## 背景

代码中用户打开的项目目录参数普遍命名为 `workspace: &Path`（如 `store::ledger_dir(workspace)`、`fn extract(workspace, ...)`）。但 workspace 本义是"工作空间/工作台"，不是"项目目录"——这个命名把"操作域"和"文件系统路径"两个概念混在一个词里。

ADR-024 把操作域 crate 命名为 `ledger-workspace`（数据操作的工作空间）。这与"项目目录"的 `workspace` 参数形成命名冲突：同一个词在代码里既表示"操作域 crate"又表示"项目目录路径"。

## 决策：项目目录改名 project_dir

`workspace: &Path` → `project_dir: &Path`，全局 sed。

| 现名 | 改后 | 语义 |
|------|------|------|
| `workspace: &Path` | `project_dir: &Path` | 项目根目录（用户打开的目录） |
| `store::ledger_dir(workspace)` | `store::ledger_dir(project_dir)` | 从项目目录定位 `.ledger/` |
| 函数内局部变量 `workspace` | `project_dir` | 同上 |

### 命名理由

1. **workspace 归还给操作域**：`ledger-workspace` crate 是数据操作的工作空间，不再跟项目目录撞名
2. **project_dir 直白**：项目目录就是 project_dir，不伪装
3. **不引入新概念**：project 这个词在代码里已有（ProjectPolicy），project_dir 是它的目录形态

## 影响

- **全 workspace sed**：`workspace` 参数名 → `project_dir`（不含 `ledger_workspace` crate 名）
- **TS  bindings 不受影响**：这是 Rust 参数名，不跨语言
- **`.ledger/` 目录名不变**：仍是 `.ledger/`
- **`ledger_workspace` crate 名不变**：这是 crate 名，不是参数名

## 迁移

全局 sed 后 `cargo test --workspace` + `fmt:check` 验证。
