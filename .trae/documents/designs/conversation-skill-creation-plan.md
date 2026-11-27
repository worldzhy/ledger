# 会话内创建技能实施计划

## 背景

当前 `/` 浮窗只有内置“创建任务”，技能只能在设置页手工编写。本次新增内置“创建技能”命令，让用户仅在会话中描述需求，由 Agent 生成并保存技能，随后可在 `/` 浮窗和对应设置页使用、查看。

## 已确认决策

1. **目录和 Markdown 文件是唯一事实源**。沿用 Trae 式目录扫描思路，不引入数据库、内存注册表或第二套技能体系，也不要求与 Trae 文件互通。
2. **命令和技能都保留全局/项目两级**。项目同名定义继续覆盖全局同名定义，不按类型限制来源。
3. **命名统一为 `global` / `project`**。界面显示“全局 / 项目”，Agent 参数、Rust 枚举、技能 ID 和 runtime 字段使用同一套名称。`global` 指当前用户的所有项目共享，不指跨操作系统用户共享。
4. **Agent 通过专用 `skill.create` 工具写入**。该工具只负责受限创建，负责校验、审批和防覆盖；设置页与 Agent 管理同一批文件。
5. **不做无关重构**。保持现有 Agent 循环、`workspace.write` 和文件加载机制不变。

## 目标创建流程

1. 用户在 `/` 浮窗选择“创建技能”，输入框只预填指令，不自动发送。
2. 用户补充需求；Agent 生成技能名称、slug、描述和完整 Markdown 正文。
3. 用户未明确“全局技能”或“项目技能”时，Agent 必须先询问，不得自行默认。
4. Agent 调用 `skill_create`；审批卡展示来源、名称、slug、目标路径和大小，用户确认后才写入。
5. 保存成功后，Agent 在会话中说明结果；`/` 浮窗与对应设置页刷新，新技能立即可见。

## 实现步骤

### 1. 统一来源命名与路径

| source | 界面名称 | 保存位置 |
| --- | --- | --- |
| `global` | 全局 | `<global_root>/skills/<slug>/SKILL.md` |
| `project` | 项目 | `<workspace>/.ledger/skills/<slug>/SKILL.md` |

- 在 `crates/ledger-core/src/capabilities.rs` 将 `PromptCapabilitySource::Personal` 直接改为 `Global`，技能 ID 前缀改为 `global:`；不保留 `personal` 兼容别名。
- 更新 Tauri、loader、测试和前端 source 值，重新生成 TypeScript bindings 与 JSON Schema；现有文件目录不变。
- 系统设置管理全局定义，项目设置管理项目定义；所有来源标签和设置文案统一为“全局 / 项目”。

### 2. 传入可信的全局根目录

- `src-tauri/src/runtime.rs` 通过现有 `storage::config_dir(&app)` 获取 `global_root`，经 `src-tauri/src/agent.rs` 传入 `AgentRuntime`。
- `AgentRuntime` 和 `ToolContext` 增加 `global_root`；两处 `ToolContext::load` 显式传递，模型不能提供或修改该路径。
- 项目根继续使用 `ctx.workspace/.ledger`。现有测试改用临时全局目录，不写真实用户配置。

### 3. 实现 `skill.create`

- 新增 `crates/ledger-tools/src/tools/skill.rs` 并在 Registry 注册；内部名 `skill.create`，模型 wire 名为 `skill_create`。
- 参数仅为 `source`、`slug`、`name`、`description`、`content`；固定创建技能，不开放任意路径、覆盖、重命名或删除。
- `prepare` 使用 capabilities 暴露的新建校验入口，在审批前检查 slug、必填内容、64 KiB 限制和重名；返回 `LocalWrite` 审批计划，`permanent_allowed=false`。
- `execute` 再调用现有 `capabilities::save`，以最终校验处理竞态；同名技能一律拒绝，不覆盖。
- 成功结果返回 source、技能 ID 和路径，供 Agent 告知创建结果；失败或拒绝审批不得留下文件。

### 4. 接入内置命令与 Agent 提示

- 在 `composer.tsx` 的 `BUILTIN_COMMANDS` 增加“创建技能”，预填需求引导及范围询问规则。
- 在 `system_prompt` 说明 `skill_create` 仅在用户明确要求创建技能时使用；范围不明确先询问；`content` 只传 Markdown body，由保存层生成 frontmatter。
- 沿用现有 `run_tool_call` 分派、审批、审计和工具结果消息，不新增 Agent 分支流程。

### 5. 保存后刷新界面

- `use-conversation.ts` 监听 `skill.create` 且 `status === "succeeded"` 的记录，增加 `capabilitiesRevision`。
- `conversation-view.tsx` 将 revision 传给 Composer 和 SettingsPanel；Composer 重新加载合并目录，设置页按当前 source 重新加载。
- revision 刷新只更新 catalog，不清空正在编辑的草稿；source 切换仍按现有逻辑重置。
- `/` 浮窗选项、已选技能标签和设置页列表均显示全局/项目来源；不自动打开设置页。

## 关键文件

- 核心与保存：`crates/ledger-core/src/capabilities.rs`、`crates/ledger-tools/src/workspace/capabilities.rs`
- 工具与 Agent：`crates/ledger-tools/src/tools/skill.rs`（新增）、`crates/ledger-tools/src/tools/mod.rs`、`crates/ledger-agent/src/lib.rs`
- Tauri：`src-tauri/src/runtime.rs`、`src-tauri/src/agent.rs`、`src-tauri/src/conversation.rs`
- 会话 UI：`composer.tsx`、`use-conversation.ts`、`conversation-view.tsx`
- 设置 UI：`settings-panel.tsx`、`prompt-capabilities-card.tsx`
- 测试：`crates/ledger-agent/tests/agent_loop.rs` 及 capabilities/tool 单元测试

## 验证

1. **工具测试**：分别创建全局和项目技能，验证实际路径、frontmatter、正文及 `load_scope` 可见性。
2. **边界测试**：覆盖非法 slug、空正文、超长内容、重名不覆盖、重复执行拒绝、审批前不落盘。
3. **审批测试**：验证来源、路径、大小字段及 `permanent_allowed=false`。
4. **回归验证**：更新并运行 Agent 集成测试；执行 `cargo test --workspace`、`npm run build`、`npm run fmt:check`。
5. **手工验收**：确认命令只预填、不自动发送；范围不明确会先询问；审批后全局技能出现在系统设置、项目技能出现在项目设置，`/` 浮窗与已选标签来源正确，同名技能不会被覆盖。
