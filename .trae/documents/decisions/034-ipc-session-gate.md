# 034 IPC 会话门禁：未登录时命令层 fail-closed

- 状态：已实施（2026-12-02；`cargo test -p ledger --lib` 7 passed）
- 日期：2026-12-02
- 相关：ADR-026（认证与登录）、ADR-018（错误码）、round16 专家评审 R16-04
- 依据：2026-12-02 用户拍板（采用最小版本：数据/连接/交付类命令需会话，登录相关与快照放行）

## 背景

round16 评审 R16-04 指出：72 个 Tauri 命令全部没有 Rust 侧的登录校验，"登录后才能用"只存在于 React 渲染层（`App.tsx` 根据 `oauth_status` 决定渲染登录页还是主界面）。渲染层不是安全边界：

- devtools、注入脚本、或任何能触达 `window.__TAURI_INTERNALS__.invoke` 的代码，可以绕过前端直接调用 `data_query`、`connections`、`task_run_start` 等命令；
- 前端的门禁是**建议性**的，命令层没有任何 `Unauthorized` 分支。

## 决策

### 决策一：门禁放在 IPC 分发层，按命令名 fail-closed

Tauri v2 没有命令中间件，但 `Builder::invoke_handler` 接受任意 `Fn(Invoke<R>) -> bool`。因此不用逐个命令加守卫（那样未来新增命令会默认放行），而是包住 `generate_handler!` 生成的表：

- 命令名命中放行清单 → 直接进原处理器；
- 其余一律在进入处理器前 `resolver.reject(AppError::new(ErrorCode::Unauthorized, ...))` 并返回 `true`；
- 状态不可得（`try_state` 为空）时同样拒绝——任何不确定都归入拒绝侧。

这样新增命令默认受保护，只有显式登记的命令才在未登录时可达。

### 决策二：放行清单只含登录必需项

`SESSION_FREE_COMMANDS`：

| 命令 | 理由 |
|---|---|
| `app_snapshot` | 应用启动即调用，提供语言与项目快照，决定首屏 |
| `oauth_start_login` | 登录入口 |
| `oauth_handle_callback` | 深链回调，登录完成前必须可达 |
| `oauth_status` | 登录态探测 |
| `oauth_logout` | 退出本身不能被登录态锁死 |

打开项目、读文件、连接、模型设置、对话、数据、任务、交付全部需要会话。前端已验证这些命令只在登录后的主导航中调用，门禁加在命令层不改变产品行为。

### 决策三：会话状态用进程内镜像，keychain 只做播种与校准

每次命令都读 OS keychain 会引入 syscall 级延迟（且 macOS 可能弹授权），因此：

- `oauth::Session` 用 `AtomicBool` 保存"是否存有 token set"；
- 启动时 `sync_from_keychain()` 播种一次；
- 登录回调持久化成功后置 true；登出清 token 后置 false；refresh / persist 失败（R16-03 已改为清 token）走 `deny_session(&AppHandle)` 置 false；
- `oauth_status` 仍以 keychain 为事实源，读到后回写镜像，保证两处一致。

镜像**只表达"有 token set"**，不表达 token 是否过期；过期由 refresher 的清 token 流程收敛（R16-03）。

## 不做什么

- 不做按角色/账户的细粒度授权：当前是单用户桌面、单账户，`account_id` 也未验签（R16-17 仍开放）。门禁只回答"有没有会话"。
- 不改前端：前端本来就以 `oauth_status` 为准，命令层拒绝是纵深防御，不是新的交互。
- 不把 `open_project` 放进放行清单：项目打开会改动最近项目列表并返回本地文件清单，未登录时没有必要可达。

## 后果

- 未登录时直接 invoke 任何受保护命令得到 `{code: "unauthorized", message, retryable: false}`，与其它命令错误同形状。
- 新增命令若不登记进放行清单，默认需要会话——符合 fail-closed。
- 已知限制：镜像在 `oauth_status` 被调用时才与 keychain 校准；若外部直接删除 keychain 条目且不触发 `oauth_status`，门禁会短暂保留旧的 true。该窗口不改变"必须曾有合法登录"的事实，且下一次状态轮询即收敛。
