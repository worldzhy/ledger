# Restore slash 命令 + 会话卡片 实施计划

## 设计

- **入口**：composer 输入 `/restore`，slash 菜单里出现"Restore backup"内置命令（与 `create-task` / `create-skill` 并列）。
- **选中行为**：跟现有 builtin 命令**不同**——restore 不是"预填草稿让用户发给 agent"，而是"立即在会话流里插一张交互卡片"。因为 restore 是本地工具，不需要 agent 中转。
- **卡片形态**：在消息流底部（approvals 同级）渲染 `<RestoreCard />`，内嵌一个精简版 backup 列表（不是独立 RestorePage）。
- **关闭**：卡片右上角关闭按钮，或用户完成一次 restore 后自动关闭。

## 文件改动

- [composer.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/composer.tsx):
  - `builtinCommands` 加一项 `builtin:restore-backup`。
  - `selectCommand` 特判：restore 命令不调用 `onChange(content)`，而是通过新增 prop `onRestoreCard` 通知上层"打开 restore 卡片"。
- [use-conversation.ts](file:///Users/worldzhy/src/ledger/src/features/conversation/use-conversation.ts):
  - 加 `restoreCardOpen: boolean` state + `openRestoreCard()` / `closeRestoreCard()`。
- [conversation-view.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/conversation-view.tsx):
  - 把 `restoreCardOpen` + `closeRestoreCard` 透传到 MessageList。
- [message-list.tsx](file:///Users/worldzhy/src/ledger/src/features/conversation/message-list.tsx):
  - 收到 restoreCardOpen 时，在 approvals 列表下面渲染 `<RestoreCard onClose={...} />`。
- **新建** `src/features/conversation/restore-card.tsx`：
  - 复用 RestorePage 的数据加载 + restore 调用逻辑，但用紧凑卡片布局（列表行内联、无独立标题）。
  - 顶部一行小字标题 + 关闭按钮。
  - 列表展示 backup 行（拍摄时间 / 连接 / 来源 task_run / 目标表）+ 每行恢复按钮。
  - 旧 backup 行内下拉选连接。

## i18n

- composer.builtin 命名空间加 `restoreName / restoreDescription / restoreContent`。
- restore 命名空间加 `cardCloseAria / cardTitle`。

## 不在范围

- 不改 RestorePage（它仍可作为独立页保留，将来挂载到别处）。
- 不动 agent 工具协议（restore 不进入 agent 消息流，纯前端卡片）。

## 验证

- `npx tsc --noEmit` 干净。
- `npx vitest run` 全绿（use-conversation.test 不破坏）。
- `cargo test --workspace` 不需要跑（纯前端）。
