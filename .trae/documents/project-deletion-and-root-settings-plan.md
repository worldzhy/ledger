# Context

当前项目选择器只能创建和切换项目，不能删除项目；创建时还允许编辑完整路径并选择任意目录。General 设置只有语言选项，后端也没有项目根目录配置。

本次交付两个相互关联的能力：

1. 项目支持删除。删除前必须输入列表展示的完整项目名进行二次确认；确认后将项目文件夹归档，而不是仅移除配置或永久删除数据。归档会释放原路径，之后创建同名项目会得到全新的空项目，旧数据只保留在归档目录中。
2. 创建项目只输入项目名，不再展示可编辑路径或目录选择器；项目统一创建在系统设置 General 配置的根目录下，后端不再接受调用方传入任意项目路径。

当前工作树已有大量在途修改，实施时以当前文件内容为基础做最小编辑，不覆盖或回退无关改动。

## 1. 持久化项目根目录并收紧创建契约

- 在 `src-tauri/src/lib.rs` 的 `AppConfig` 增加 `projects_root: String`，显式实现默认值 `~`，并处理旧配置反序列化缺省值。
- 在 `crates/ledger-types/src/app.rs` 的 `AppSnapshot`、`crates/ledger-agent-runtime/src/snapshot_lifecycle.rs` 的 `SnapshotRequest` 和快照组装中传递 `projectsRoot`。
- 在 `src-tauri/src/commands.rs` 增加 `app_set_projects_root`：展开 `~`，要求目标是已存在的真实目录，保存规范化路径并返回新快照；该设置只影响后续创建，不迁移已有项目。
- 将 `project_create` 的参数从完整 `project_dir` 改为 `project_name`。后端从配置读取根目录并拼接目标路径；校验项目名为非空的单个普通路径段，拒绝路径分隔符、绝对路径、`.`、`..` 和保留名 `.ledger-archive`，防止绕过根目录或占用归档目录。
- 示例项目同样由根目录和固定示例名生成，继续使用 `next_available_target` 防止覆盖。
- 在 `src-tauri/src/bindings.rs`、`src-tauri/src/lib.rs` 注册新命令，并通过 `npm run types:generate` 更新生成绑定、TypeScript 类型和 JSON Schema，不手工编辑生成文件。

## 2. 调整创建入口与 General 设置

- 修改 `src/features/conversation/project-selector.tsx`：创建表单仅保留项目名输入；删除 `parent`、`pathInput`、路径编辑框和该文件内的目录选择器调用。`onCreate` 改为传递项目名，生成示例也走同一契约。
- 修改 `src/features/settings/system-settings.tsx`：General 在语言设置外增加项目根目录区域，展示当前 `snapshot.projectsRoot`，仅在此处提供目录选择按钮；选择后通过回调保存。沿用现有 Card 内容排版、Button/Input 样式和全局 busy/error 机制。
- 修改 `src/features/conversation/conversation-view.tsx` 和 `src/App.tsx`：透传根目录保存回调，经现有 `perform` 调用 API 并更新快照；创建回调改为传递项目名。
- 修改 `src/lib/api.ts`：创建方法接收项目名，新增 `setProjectsRoot` 封装。

## 3. 删除时归档项目文件夹

继续使用现有 `app_remove_project(path)` 和 `api.removeProject(path)`，不新增删除命令：

- 仅允许归档精确存在于 `config.projects` 的路径；拒绝未登记路径、符号链接、非目录和文件系统根目录。有会话回合仍在运行时拒绝删除，避免移动正在使用的工作区。
- 在原项目父目录下创建并校验 `.ledger-archive`，目标命名为 `<project-name>-<unix-timestamp-ms>`；若已占用则追加递增数字后缀。归档目录与原项目位于同一文件系统，使用 `rename` 原子移动，不做跨文件系统复制或永久删除。
- 只有归档成功后才从 `projects` 移除原路径，并在删除当前项目时清空 `project_dir`，随后保存配置并返回新快照。
- 配置保存失败时恢复原内存配置并尝试将目录移动回原路径；若回滚也失败，错误必须同时包含原路径、实际归档路径和失败原因，不能静默丢失归档位置。
- 归档成功后原路径不再存在，因此同名创建会在 `projectsRoot` 下生成空白项目。归档内容不在项目列表中展示，本次不增加恢复界面。

## 4. 增加输入完整项目名的删除确认

- 在 `ProjectSelector` 的每个项目行增加删除按钮，按钮与项目选择按钮并列，避免嵌套交互元素。
- 点击删除后，在当前弹层内展示与创建表单一致的内联确认区，不新增通用 Dialog 组件。确认区展示项目全名和完整路径，并明确说明文件夹将移动到 `.ledger-archive`，同名新项目不会复用旧数据。
- 只有输入与 `projectName(path)` 完全一致时才允许确认；不做 trim、忽略大小写或部分匹配。Enter 提交也必须经过相同条件。实际调用始终使用目标行的原始完整路径，因此同名项目不会误删。
- 删除期间禁用重复操作；取消、点击外部和成功后清理确认状态，失败时保留输入并通过现有全局错误横幅反馈。
- 复用 `src/lib/labels.ts` 的共享 `projectName`，删除选择器内的重复实现。
- `ConversationView` 透传 `onRemoveProject`，`App.tsx` 通过 `perform(..., () => api.removeProject(path))` 更新快照；删除当前项目后由现有 `ConversationView` key 机制清理项目会话状态。

## 5. 中英文文案

同步修改 `src/i18n/types.ts`、`src/i18n/en.ts`、`src/i18n/zh.ts`：

- 移除创建表单不再使用的路径选择文案，新增根目录设置和创建说明。
- 新增删除入口无障碍名称、归档确认标题/说明、项目名输入、确认/取消和删除进行中文案。
- 应用级 busy 文案补充 `removingProject` 与根目录保存状态。

## 6. 行为测试与验证

- 新增 `project-selector.test.tsx`：验证创建只提交项目名；名称不匹配、完整路径或大小写不符时不能删除；精确匹配后仅调用目标完整路径且不触发项目切换；覆盖同名项目、取消、pending 和失败保留表单。
- 更新 `conversation-view-runs.test.tsx` 的 props/mock，验证删除与根目录回调正确透传。
- 新增 General 设置行为测试：展示当前根目录，目录选择仅在此触发并提交所选路径。
- 为后端补充单元测试，覆盖项目名校验、归档后原路径释放、同名空白重建、归档名冲突、非法/未登记路径、当前项目选择清理，以及配置保存失败后的目录与配置回滚。
- 依次运行：
  - `npm run types:generate`
  - `npm test -- src/features/conversation/project-selector.test.tsx src/features/conversation/conversation-view-runs.test.tsx src/features/settings/system-settings.test.tsx`
  - `cargo test -p ledger`
  - `npm run verify`
- 如本地环境可启动 Tauri，再手工验证：General 修改根目录 → 按名称创建项目 → 错误全名不能删除 → 正确全名删除后原路径已释放、归档内容完整 → 创建同名项目后得到不含旧数据的空项目。
