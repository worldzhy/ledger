# 026 通过 Nightwatch OAuth 完成身份门禁

- 状态：已采纳
- 日期：2026-11-28

> 跨仓引用：nightwatch-backend ADR-081（Nightwatch 作为对外开放的身份提供者）是本 ADR 的契约上游。本 ADR 只描述 ledger 侧的接入实现与产品决策，不复制 nw 侧的协议细节。

## 背景

ledger 是 Tauri 单机桌面应用（见 ADR-000），当前没有账号体系。用户希望让 ledger 通过 nightwatch（以下简称 nw）完成授权登录，作为产品的"合法账号门禁"。

nw 侧的能力建设已由 nightwatch-backend ADR-081 拍板（新增最小化 OAuth 2.0 Authorization Server，Authorization Code + PKCE，第一版仅管理员后台创建 client）。

本 ADR 需要决定的是：**ledger 这一侧如何接入这套 OAuth 流程，以及离线场景下的产品形态**。

## 候选方案

### 方案 A：Tauri deep link + 完整 OAuth Authorization Code + PKCE

- ledger 启动时若本地无有效 token → 打开系统浏览器跳 nw `/oauth/authorize?client_id=ledger&redirect_uri=ledger://oauth/callback&...&code_challenge=...`。
- 用户在浏览器内登录/consent 后，nw 302 回 `ledger://oauth/callback?code=...`。
- macOS 由 LaunchServices 把 deep link 唤起 ledger 进程，进程内捕获 code → 换 token → 落到 keychain。
- 后续 ledger 主界面以"当前登录用户"为前提工作，token 过期时静默 refresh。

### 方案 B：手动粘贴 authorization code（无 deep link）

- ledger 引导用户在浏览器完成 authorize，拿到 code 后手动粘贴回 ledger 输入框。
- 实现最简单，但用户体验劣化明显，且 code TTL 只有 60 秒量级，粘贴窗口容易超时。

### 方案 C：API Key 粘贴（即 ADR-081 草案中的方案 A 路线）

- 已被 ADR-081 拍板否决（nw 升级为对外开放 IdP 的方向已定）。

## 决策

**选定方案 A：Tauri deep link + Authorization Code + PKCE。**

决定性理由：
1. deep link 是 Tauri 桌面应用接 OAuth 的行业惯例（VS Code、Slack Desktop、Notion Desktop 同形态），用户认知成本为零。
2. 手动粘贴 code 与"产品化门禁"的定位不符，且 60 秒 TTL 在真实使用中几乎必然失败。
3. nw 侧 ADR-081 已经把协议骨架定死，ledger 选择实现路径只是"是否按标准姿势接入"的问题，没有架构分叉。

### 范围声明（本篇拍死的边界）

- **deep link scheme**：`ledger://oauth/callback`，由 Tauri 在 macOS 的 Info.plist 注册 `CFBundleURLSchemes`。
- **PKCE method**：S256（标准），code_verifier 在 ledger 进程内随机生成并短期驻留内存，token 换取成功后立即销毁。
- **token 存储**：macOS keychain（`security find-generic-password`），键为 `nw-oauth-access-token` / `nw-oauth-refresh-token` / `nw-oauth-account-id`；不写入磁盘文件、不写入 SQLite。
- **token 过期行为**：access token 过期时 ledger 后台自动用 refresh token 静默换新（沿用 ADR-081 已定的"refresh 失败时阻塞主界面、强制重新登录"）。
- **离线场景**：已登录状态下 token 未过期 → 完全离线可用（符合 ADR-010"执行期默认离线"）；token 过期且无网络 → 阻塞在登录页，不允许"跳过登录进入只读模式"——避免门禁形同虚设。
- **不做**：
  - 不做"多账号切换"——第一版同一时刻只允许一个 nw 账号登录。
  - 不做"离线宽限期"（grace period）——token 过期即视为登录态失效，不做"N 天内允许离线继续用"这种妥协。
  - 不把 nw 账号信息（邮箱、头像）与 ledger 本地 project 做绑定——ledger 内 project 仍然是纯本地概念，nw 账号只是门禁，不参与业务数据归属。

## 跨宿主 / 演进检验

- 本 ADR 仅治理 ledger 这一个消费方的接入形态，不沉淀为通用模板。若未来 Tauri 生态里出现第二个走 nw OAuth 的桌面应用，再抽象共享代码。
- deep link scheme `ledger://` 是 ledger 自身的命名空间，不与 nw 或其他宿主冲突。

## 影响

### ledger 侧新增工作量（首个里程碑范围）

1. **Tauri 侧**：
   - `tauri.conf.json` 注册 `ledger://` deep link。
   - Rust 命令：`oauth_start_login()`（生成 PKCE、构造 authorize URL、唤起浏览器、暂存 code_verifier 到内存）。
   - Rust 命令：`oauth_handle_callback(code)`（换 token、写 keychain、返回账号摘要）。
   - Rust 命令：`oauth_logout()`（调 nw `/oauth/revoke`、清 keychain）。
   - macOS 事件监听：deep link 唤起时把 code 通过 Tauri event 推给前端。
2. **前端侧**：
   - 新增登录页路由（未登录时唯一可见页面）。
   - 新增 keychain 状态探测：启动时读 keychain，有 token → 探活 → 进入主界面；无 token 或探活失败 → 跳登录页。
   - 设置面板新增"账号"卡片：显示当前 nw 账号邮箱、退出登录按钮。
3. **与现有架构的衔接**：
   - 不改动 ADR-000 的"业务数据默认不出设备"——token 只用于向 nw 验证身份，不携带任何 ledger 数据回 nw。
   - 不改动现有 project / workbench / connector 体系——nw 账号与 ledger 内部数据归属完全解耦。

### 关键路径行为级测试（按硬规则）

- 完整 flow：登录 → 主界面 → 重启 → keychain 自动恢复 → 退出登录 → keychain 清空。
- 攻击面回归：deep link 收到伪造 code / 过期 code / 非本进程发起的 code（防跨进程劫持）。
- 网络异常：换 token 时断网 / nw 返回 401 / refresh token 被吊销。

### 跨仓协同

- nw 侧 ADR-081 已定稿；两边协议以 ADR-081 的端点定义为唯一真源，ledger 侧不重复定义。
- ledger 接入完成后，nw 管理员需在后台手工创建 `client_id=ledger` 的 OAuth Client（redirect_uri 白名单 = `ledger://oauth/callback`）——这是发布前置条件，不是代码任务。

### 已知妥协

- deep link 在 macOS 上的唤起依赖 LaunchServices 已注册该 scheme；首次安装后未注册完成前用户点登录会失败——安装流程需保证 Info.plist 已写入，文档侧说明"首次打开后请等待安装完成"。

---

## Dated Addendum（2026-12-03，NRM-05a）

L47 的 keychain account 命名从 `nw-oauth-*` 更改为 `oauth-*`。

**原因**：keychain service 已固定为 `ledger`，account 前缀 `nw-` 引入了一个不必要的额外轴——同一个凭证在同一个 service 下不需要再区分"是 nw 的"。应用未来若接第二个 provider（如 Google），其 account 会自然地命名为 `google-oauth-*`，比当前 `nw-oauth-*` 更符合直觉。

**动作**：`src-tauri/src/oauth.rs` 的五个常量改为：
- `oauth-access-token` / `oauth-refresh-token` / `oauth-scope` / `oauth-expires-at-ms` / `oauth-account-id`

**影响**：未上线，无迁移脚本或兼容层；本机已安装 ledger 的开发者升级后需要重新登录一次（旧 keychain entry 不再被读取）。

**对应 registry 条目**：NRM-05(a)。ADR-035 §决策三确认 NRM-05 三项整体结论。
