# 039 登录对齐 OIDC 最小集：让 nw 成为 OP，ledger 只认验签过的 id_token

- 状态：已接受（四阶段均已落地；token wire 与派生传输口径已被部分取代，其余决策继续有效）
- 日期：2026-12-04
- Superseded by（部分）：ADR-041，仅取代第 5 项“不改 token 端点的 wire 格式”及派生 camelCase/envelope 实施口径
- 承接：ADR-034（IPC 会话门禁）、ADR-026（OAuth keychain 与明文回环）
- 相关：ledger `naming-registry.md` §1 `resource / oauth`、§4 事件表；nw `devbie ADR-040`（浏览器会话）、`devbie ADR-051`（`sid` claim）
- 依据：对 nw 后端与前端逐点取证（见「背景与取证」），并对 ledger 侧现有登录链路逐一核对

## 背景与取证

### 现状一：nw 不是 OIDC Provider

| 项 | 现状 | 证据 |
|---|---|---|
| 签名算法 | HS256，对称密钥 `userAccess.secret` | `nightwatch-backend/src/modules/security/token/token.service.ts:120-150` |
| 身份凭证 | 只有 access token；无 `id_token` | `oauth.service.ts:340-380` 只返回 access/refresh/expiresIn/scope |
| 密钥发现 | 无 JWKS、无 `.well-known/openid-configuration` | 全仓 grep `jwks` 零命中 |
| 身份端点 | 无 `/userinfo`；业务接口 `GET /account/me` 返回完整档案 | `account.controller.ts:33-40`、`account.dto.ts:17-35` |
| token 端点 wire | camelCase 字段 + `{data}` 信封，非 RFC 6749 §4.1.3/§5.1 | ledger `crates/ledger-oauth/src/transport.rs:52-73` |

授权码 + PKCE(S256) + state + 系统浏览器 + 自定义 scheme 回调这一层是标准的（RFC 6749 §4.1、RFC 7636、RFC 8252）。**不标准的是协议线格式与身份契约。**

### 现状二：ledger 的身份来源是权宜

2026-12-04 之前：从 access token 载荷 base64url 解码 `userId`，不验签。之后改为 `GET /account/me` 让 nw 的服务端 guard 验签（commit `de82857`）。后者在安全性上正确，但仍是**用业务接口兜身份**，且每次登录把 `email` / `phone` / `roles` / `permissionGroups` 等敏感字段拉进桌面进程，而 ledger 只取 `id`。

### 现状三：OAuth 客户端的 token 在 nw 后端等于该用户的全权会话

- JWT strategy 只校验签名与 `subject`，随后加载该用户的 roles（`account.service.ts:14-18` 注释明示）。
- `@RequireScope` / `ScopeGuard` 已实现，但**全仓没有任何 module 注册它，也没有一处生产路由声明 `@RequireScope`**。ledger 的 session 虽带 `oauthScope="account.read"`，没有任何代码读取。
- 结论：ledger 的 token 与 nw 网页端 token 在后端眼中无差别——该用户角色允许的读写接口全部可达，包括改资料、改密码（`RequireOwner` 校验通过，因为确实是本人）。**不是越权成管理员，而是「该用户的全权会话被搬到桌面端」。**
- 凭证寿命：access token 10 分钟，但 refresh token 可在 keychain 中持续续期（nw 有轮换与 reuse detection，客户端不绑定设备）。

这三条决定了本次改造要同时解决三件事：**身份可验签、身份不靠业务接口、token 能力受 scope 约束。**

## 决策

1. **nw 成为 OIDC Provider 的最小集**：RS256 签名 + JWKS + discovery + `openid` scope + `id_token`（`iss`/`sub`/`aud`/`exp`/`iat`/`nonce`），并提供可选 `/userinfo`。
2. **ledger 的身份只来自验签过的 `id_token` 的 `sub`**；删除对 `GET /account/me` 的调用，不保留双路径。
3. **OAuth 会话默认拒绝**：会话带 `oauthScope`（即第三方客户端）时，只允许访问显式声明 `@RequireScope` 的路由；同时给 access token 增加 `aud`，签发时填 client_id、校验时比对。
4. **nw 第一方前端不走授权码流程、不改代码**：同一个 OP 同时服务第一方密码登录与第三方授权码流程，OIDC 不要求第一方跳 authorize。
5. **不改 token 端点的 wire 格式**（camelCase + `{data}` 信封）：改它只有形似标准的好处，没有任何消费者受益。
6. **不留 HS256 兼容层**：access token 一律 RS256，HS256 令牌直接拒绝，不存在双读窗口。实施时确认 refresh token 无需第三方验签，保持对称签名，因此切换只让存量 access token 失效（寿命 10 分钟），不会强制全量重登。

## nw 侧改动

### 阶段 1：RS256 + JWKS + discovery

- `security/token/token.service.ts`：访问令牌的 `sign` / `verify` 从 `secret` 改为私钥/公钥，`algorithms: ["RS256"]`，令牌头带 `kid`；公钥由私钥派生，不单独配置，避免私钥轮换后 JWKS 与新签发的令牌不匹配。refresh token 保持对称签名（不出本进程、无第三方验签需求），因此本阶段**不触发全量重登**：现存 access token 因算法切换失效（10 分钟内自然过期或刷新换新），refresh token 仍可续期。
- 新增公开控制器（`@NoGuard`）：
  - `GET /.well-known/openid-configuration`：`issuer`、`jwks_uri`、`authorization_endpoint`、`token_endpoint`、`revocation_endpoint`、`scopes_supported`、`response_types_supported`、`grant_types_supported`、`id_token_signing_alg_values_supported`、`code_challenge_methods_supported: ["S256"]`、`token_endpoint_auth_methods_supported: ["none"]`。`openid` scope 与 `userinfo_endpoint` 随阶段 2 出现，阶段 1 不发布（discovery 只写当下为真的事实）。
  - `GET /.well-known/jwks.json`：导出当前公钥，带 `kid`；轮换期保留旧 `kid` 的窗口。
- 密钥管理：私钥进 secret manager，不进仓库；开发态用本地生成的一对密钥。JWKS 支持多 `kid` 是轮换的前提，不是可选优化。
- 网关/反向代理放行 `.well-known/*`。
- 验收：ledger 仍用 `/account/me` 登录成功；nw 前端登录与刷新无异常；现存 access token 失效后由 refresh 续期或重登一次。

### 阶段 2：`openid` scope + `id_token` + `nonce`（已落地）

**实现**

- `OAuthAuthorizationCode` 表新增可空 `nonce` 列（迁移 `20261204000000_oauth_authorization_code_nonce`）。SQL 经 `prisma migrate diff` 离线 + shadow DB 双重核对，确认为 `ALTER TABLE "module/oauth"."OAuthAuthorizationCode" ADD COLUMN "nonce" TEXT;`。
- `authorize` / `approveConsent` / `issueCode` 全链路透传 `nonce`：authorize 的 query → 授权码记录 → `exchangeCodeForToken`。
- **`nonce` 强制**：请求 scope 含 `openid` 时 `nonce` 必传，否则 `invalid_request`。原计划只写「透传」，实际收紧为必填——OIDC 对 code flow 的 nonce 虽是推荐，但本生态内 ledger 总会带，强制可防 id_token 重放且不增加合规负担。
- `TokenService.signIdToken`：与 access token 共用同一把 RS256 密钥与 `kid`（依赖方经 `/.well-known/jwks.json` 验签）。claims 严格按 OIDC Core：`iss`（取自 `modules.security.oidc.issuer`，阶段 1 已配）、`sub`=userId、`aud`=clientId、`exp`、`iat`、`nonce`（有则带）。**关键实现点**：未用 jsonwebtoken 的 `subject` 选项——它会覆盖 payload 的 `sub`，而 id_token 的 `sub` 必须是用户 id。
- token 响应：授予 scope 含 `openid` 时在 `data` 内返回 `idToken`（camelCase，沿用信封，不改 wire 格式）；不含时该字段缺省。
- 新增 `GET /userinfo`：Bearer access token 鉴权；OAuth 会话必须带 `openid` scope，否则 403 `insufficient_scope`；普通 Web 会话（`oauthScope` 为空）视为用户自取自身信息，放行。返回 `{sub, email?, name?}`。ledger 不依赖此端点。
- discovery 更新：`scopes_supported` 增加 `"openid"`，新增 `userinfo_endpoint` 与 `claims_supported: ["sub","iss","aud","exp","iat","nonce","email","name"]`。

**与原计划的偏差**

- nw 前端 consent 页需透传 `nonce`：首次授权走 consent 页时，`nonce` 必须经前端回传到 `approveConsent`，否则 id_token 缺 nonce、ledger 比对失败。因此「阶段 2 零前端改动」不准确——实际有 1 处 5 行的 consent 页改动（仅在 nonce 非空时附带字段，非 OIDC 流程不受影响）。阶段 1 / 阶段 4 仍零前端改动。
- `/userinfo` 从「可选但建议」改为「已实现」。

**验证证据**（容器内 `worldzhy/node:v2.0` 执行）

- `npm run format:check` / `lint` / `build` 全绿。
- 单测：本次涉及的 oauth / token / oidc / userinfo 共 44 项全过（新增 12 项：nonce 必填、standing-consent 存 nonce、approveConsent 存 nonce、openid 换 token 返回 id_token 并校验签发参数、signIdToken 真实 RS256 签名 + 公钥验签 + sub=用户 id、无 nonce 时缺省 claim、issuer 缺失 fail-closed、userinfo 4 项行为、discovery 断言）。
- 全量 `npm test`：1470 通过 / 1 失败。唯一失败是 `penetration-testing-authorization` 的 ISO-8601 日期断言——已在干净树（stash 本次改动后）复现，确认预存、与本阶段无关。

**落地 commit**

- newbie-modules `dev` @ `fb550b4`（oauth + security 模块回灌）。
- nightwatch-backend `dev` @ `b1a47b55`（含迁移、lock 刷新到 `fb550b4`，`newbie modules apply --check` 绿）。
- nightwatch-frontend `dev` @ `472d89c1`（consent 页 nonce 透传）。

**上线前数据步骤**（非代码）

- ledger 客户端记录的 `scopes` 白名单需包含 `openid`（管理后台 IAM 接口维护），否则 authorize 以 `invalid_scope` 拒绝。阶段 3 曾同时请求 `account.read`，阶段 4 权限面复核后已移除；客户端记录中保留该历史 scope 不影响仅请求 `openid` 的新授权。
- 执行迁移 `20261204000000_oauth_authorization_code_nonce`。
- `SECURITY_OIDC_ISSUER` / `SECURITY_USER_ACCESS_TOKEN_*` 等 env 阶段 1 已就位，本阶段无新增 env。

- 验收：用标准 OIDC 调试器/手工请求可完成 discovery → authorize（带 nonce）→ token → 用 JWKS 验签 id_token → userinfo 全链路。

### 阶段 4：OAuth 会话默认拒绝 + scope + `aud`（已落地）

**实现**

- `ScopeGuard` 已注册为全局第 3 道 guard（认证之后、权限与属主检查之前），并改为**默认拒绝**：`oauthScope != null` 时，路由没有 `@RequireScope` 且未显式标 `@AllowOAuth` → 403 `insufficient_scope`；web 会话（`oauthScope == null`）保持放行。
- `GET /account/me` 不声明 `@RequireScope`：阶段 3 后 ledger 不再调用，也没有其他已确认的 OAuth 消费者，因此保持默认拒绝，Web 会话不受影响。显式白名单仅用于两个 OAuth/OIDC 协议端点：`GET /userinfo` 与 `POST /oauth/revoke`。`/userinfo` 控制器内原有的 `openid` scope 检查仍保留，白名单只豁免「未声明业务 scope 即拒绝」，不会放宽 openid 要求；revoke 按 RFC 7009 允许持有 OAuth token 的客户端撤销自身会话。
- ledger 的 `NW_SCOPE` 同步从 `openid account.read` 收紧为 `openid`：身份只需要 id_token，ledger 不调用 `/userinfo`，revoke 也不要求业务 scope。已有会话的存储 scope 不强行改写，新授权才使用最小 scope。
- access token 签发增加 `aud`：第一方 Web 会话固定 `nw-web`，OAuth 会话固定 `client_id`。`SessionService.generate` / `generateWithTransaction` 接收 OAuth 上下文并在创建会话时一次写入；刷新从会话行读取 `oauthClientId`，因此续签不会退化成 Web audience。
- `AccessTokenSessionResolver` 额外返回实时会话的 `oauthClientId`；JWT strategy 在签名、`sub`、`sid` 校验及会话解析之后，将 token 的 `aud` 与 `session.oauthClientId ?? "nw-web"` 精确比对。缺失或不匹配统一抛 `Session_Revoked`（HTTP 401），没有旧 token 双读或缺失 `aud` 的兼容窗口。

**关键实现点**

- 原授权码交换顺序是「先创建会话并签 token，再 update `oauthClientId` / `oauthScope`」。若只改签名逻辑，首张 OAuth access token 会被错签成 `aud=nw-web`。现已把 OAuth 上下文前移到 `sessionService.generate`，删除事后 update，首次签发与后续刷新走同一条 audience 推导链路。
- 风险闸已由行为测试覆盖：Web 首次签发生成 `aud=nw-web`；OAuth 首次签发向会话创建传入 client/scope，refresh 后的新 token 仍带原 `client_id`；JWT strategy 接受匹配 audience，拒绝缺失 audience、Web/OAuth 混用及跨 client audience。

**验证证据**（容器内 `worldzhy/node:v2.0` 执行）

- `npm run format:check` / `lint` / `build` 全绿。
- 本次涉及的 scope guard / JWT strategy / token / session / oauth / userinfo 共 65 项测试全过；其中新增 12 项，覆盖默认拒绝、scope 缺失、显式白名单、Web 会话放行、两类 audience 签发与刷新、缺失/错误 audience 401。
- 直接读取 Nest 路由 metadata，确认 `/account/me` 没有 `OAUTH_SCOPE_KEY` 声明、会命中默认拒绝，同时确认 `/userinfo`、`/oauth/revoke` 的白名单声明存在。
- 权限面修正后，ledger 的 `cargo fmt --all --check`、`cargo clippy -p ledger-oauth -p ledger -- -D warnings` 与 `cargo test -p ledger-oauth -p ledger` 全绿，共 23 项 Rust 测试通过。
- 全量 `npm test`：1488 通过 / 1 失败。唯一失败仍是 `penetration-testing-authorization` 的 ISO-8601 日期断言，与此前干净树复现的预存问题相同，本阶段未触及该模块。

**落地 commit**

- newbie-modules `dev` @ `f7d9816`（account + oauth + security 模块回灌）。
- nightwatch-backend `dev` @ `675a4685`（模块锁定刷新到 `f7d9816`，`newbie modules apply --check` 绿）。
- `/account/me` 权限面修正：newbie-modules `dev` @ `fae21c4`、nightwatch-backend `dev` @ `a9b064c2`（移除无已确认消费者的 scope 放行，模块锁定与 `apply --check` 已刷新）。
- ledger `dev` @ `6b73376`：`NW_SCOPE` 移除已无用途的 `account.read`，新授权只请求 `openid`。
- 真实链路 wire 修正：newbie-modules `dev` @ `4793a4f`、nightwatch-backend `dev` @ `d306cdc8`（discovery、JWKS、userinfo 改为标准顶层 JSON，模块锁定与 `apply --check` 已刷新）。

**部署注意**

- 签发与校验在同一 commit 上线，不能单独先部署校验。存量无 `aud` 的 access token 会立即 401，客户端走既有 refresh 获取带 audience 的新 token；refresh token 的签名与存储未改，不因此强制全量重登。
- nw 前端无代码改动；本地浏览器已完成登录、刷新与登出，Copilot SSE 已用真实模型在 API 层验证（见下一节）。部署环境仍需按下方清单做运行时回归。

### 本地真实链路验收（2026-12-05）

**数据与服务前提**

- 本地开发库最初缺少 `20261204000000_oauth_authorization_code_nonce`，已实际执行 `prisma migrate deploy`；35 个迁移全部应用。
- 本地 ledger OAuth client 的 `redirectUris` 为 `ledger://oauth/callback`，状态 active；原白名单只有 `account.read`，已追加 `openid`。新授权实际只请求 `openid`。
- RS256 私钥、`kid` 与 `SECURITY_OIDC_ISSUER=http://localhost:3000` 使用本地既有配置。

**真实服务暴露并修复的 wire 缺口**

- Newbie 全局 `HttpResponseInterceptor` 把 discovery、JWKS 与 userinfo 都包成了 `{code,error,data}`。前两者导致 ledger 的 discovery/JWKS JSON 解析失败，后者不符合 OIDC UserInfo 的顶层 claims 契约；此前控制器单测只调用方法，未覆盖全局 interceptor。
- 三个控制器现通过 Express `@Res()` 输出标准顶层 JSON；业务 API 与 token 端点的既有信封不变。真实 HTTP 已确认 discovery/JWKS 不再带信封且 `Cache-Control: public, max-age=300` 保留，userinfo 直接返回 `sub`/`email`/`name`。

**验收证据**

- Web API：密码登录、refresh、`/account/me`、logout 全通过；首次与刷新后的 access token 均为 `aud=nw-web`，logout 后 access 与 refresh 都被拒绝。
- nw 浏览器 UI：真实表单登录进入 `/projects`；整页重载后实际发出 `POST /auth/refresh-session`（201），随后 `/account/me`（200）且用户仍登录；账户菜单退出后返回登录页，数据库确认会话行已删除。临时账号已禁用，未使用真实账号密码做浏览器自动化。
- OAuth/OIDC：authorize、consent、state 回调、PKCE token exchange、`scope=openid`、raw userinfo、refresh_token 轮换和 revoke 全通过；OAuth access token 的 `aud=ledger`，`/account/me` 返回 403，revoke 后 refresh 返回 400、access 请求返回 401。
- 用实时 JWKS 对本轮 4 个 access token 与 2 个 id_token 做了 RS256 验签；id_token 的 `iss`/`aud`/`sub`/`exp`/首次 nonce 及刷新时不带 nonce 均符合预期。
- 直接调用 ledger 生产 `ledger-oauth` crate 对真实 nw 再跑一遍：`exchange_code` → `OidcVerifier`（真实 discovery/JWKS/RS256/nonce）→ `refresh_token` → 新 id_token 验签 → `/account/me` 403 / userinfo `sub` → `revoke` 全通过。
- Copilot SSE：以 `aud=nw-web` 的 Web 会话 bearer 调用 `POST /copilot/chat` 返回 200，响应头为 `Content-Type: text/event-stream`、`Cache-Control: no-cache, no-transform`、`X-Accel-Buffering: no`、chunked；事件序列为 `run-started` → 2 个 `text-delta`（拼出 `pong`）→ `run-finished`（`finishReason=stop`，usage 7934/2/7936），全程无 401、无 409 `no_active_model`。同端点去掉 bearer 返回 401，鉴权未被旁路。
- 模型侧前置：`POST /llm/connections/test` 对 DeepSeek 真实上游返回 `Connection successful.`；`PATCH /llm/scopes/copilot` 绑定后 `GET /llm/scopes` 显示 copilot → `deepseek-chat`。验收完成后连接与绑定已删除，本地库恢复 0 行。
- 失败路径实测：用一把被 DeepSeek 判定无效（上游 401）的旧 key 时，流内发出 `failed`（`code=model_auth`），错误分类与终态事件正常；换成有效 key 后同一路径转绿。
- 修复后 `format:check` / `lint` / `build` 全绿；全量 `npm test` 为 1488 通过 / 1 失败，唯一失败仍是预存的 penetration-testing ISO-8601 断言。

**桌面壳（Tauri）原生链路**

- 构建方式：`cargo build -p ledger --features tauri/custom-protocol` 生成内嵌前端资源的 debug 二进制（不带该 feature 时 `tauri` 处于 dev 模式，会去连 `devUrl`，本机表现为空白窗）；按 bundle 结构组装 `.app`，Info.plist 声明 `ledger` scheme 并放行本地网络。macOS 不对 `/tmp` 下的 app 解析 URL scheme（`open ledger://` 报 `kLSApplicationNotFoundErr`），因此落到 `~/Applications` 后再 `lsregister -f` 注册。
- 真实 UI 点击：启动后真实登录页渲染“使用 nightwatch 登录”；验收脚本只在 DOM 层点击该按钮（等价用户点击），随后实际走 `oauth_start_login`。
- 系统浏览器打开：nw 实际收到浏览器请求 `GET /oauth/authorize?response_type=code&client_id=ledger&redirect_uri=ledger%3A%2F%2Foauth%2Fcallback&scope=openid&code_challenge_method=S256&state=…&nonce=…`（请求 URL 由临时 `NODE_OPTIONS` 预加载日志捕获，只记录 method 与 url）。
- 原生深链：`open "ledger://oauth/callback?code=…&state=…"` 由 LaunchServices 投递给运行中的同一进程（pid 未变），前端 `oauth://deep-link` 事件收到完整回调 URL，`state` 与 pending 一致。
- 换 token 与验签：应用随后实际发出 `POST /oauth/token`；UI 从登录页切到主界面，说明 `exchange_code` + `OidcVerifier`（真实 discovery/JWKS/RS256/`aud=ledger`/nonce）全部通过。
- keychain 写入与持久化：nw 侧 ledger OAuth 会话 +1；终止进程重启后应用直接就绪于主界面（`oauth_get_status` 从 OS keychain 读回 token），不再出现登录页。
- 登出：应用调用真实 `oauth_logout`，nw 收到 `POST /oauth/revoke`；UI 回到登录页；会话行 -1 回到基线；`oauth-access-token`、`oauth-refresh-token`、`oauth-id-token`、`oauth-expires-at`、`oauth-account-id`、`oauth-scope` 六个 keychain 账户全部不存在；再次重启仍停在登录页。
- 验收后清理：卸载并删除临时 app bundle、撤销 LaunchServices 注册、还原被临时移走的本地 `config.json` 与 `dist`、移除预加载与临时脚本；nw 恢复为不带预加载的运行参数。

**未覆盖边界**

- 桌面壳验收只在 macOS 完成；Windows/Linux 的 scheme 注册与 keychain 后端差异、以及目标环境实际签名发布包未覆盖。
- Copilot SSE 的浏览器层未重复点测：本次用与前端同一类 `aud=nw-web` Web 会话 token 直接打 `/copilot/chat` 验证事件流；前端自身的登录、刷新、`/account/me` 已在上一轮浏览器 UI 中验证过。

### 顺序依赖

阶段 4 在阶段 3 之后执行：ledger 先完成 id_token 切换，再收紧。`/account/me` 最初按旧计划标了 `@RequireScope("account.read")`，实施复核确认该计划只基于阶段 3 前的历史调用，没有当前消费者依据，已在 `fae21c4` / `a9b064c2` 撤回，不保留假设性授权面。

## ledger 侧改动（阶段 3，已落地）

- `NW_SCOPE`：`account.read` → `openid account.read`；阶段 4 权限面复核后进一步收紧为 `openid`。
- `oauth::PendingAuth` 增加 `nonce`；`build_authorize_url` 增加 `nonce` 参数；回调时比对 id_token 的 `nonce`。
- token 响应解析：`data.idToken`（`TokenSet` 增加 `id_token: Option<String>`）。
- 新增 JWKS 客户端：拉取 `jwks_uri`、按 `kid` 选公钥、缓存并在 `kid` 未命中时重取（轮换窗口）；缓存缺失且网络不可达时登录失败（fail-closed，与现有语义一致）。
- 引入验签实现：RS256 验签 + `iss`/`aud`/`exp`/`nonce` 校验。依赖选择在实施时定（`jsonwebtoken` 或 `ring` 自实现），原则是不引入与现有体积不成比例的重型依赖。
- 删除：`verify_access_token`、`NW_ACCOUNT_PATH`、`account_url`、`account_id_from_me` 及其对应的 4 个测试；账号 id 改为写入 id_token 的 `sub`。
- 刷新链路：同样验签新 id_token 的 `sub` 并更新 keychain；验签失败只告警不登出（token 本身由 nw 签发）。

### 阶段 3 实施记录（已落地）

**实现**

- 验签落在 provider-agnostic 的 `crates/ledger-oauth` 新模块 `oidc.rs`：`OidcVerifier` 经 `{base}/.well-known/openid-configuration` 发现 `issuer`/`jwks_uri`，按 `kid` 选 RSA 公钥并缓存、`kid` 未命中重取一次；RS256 验签 + `iss`/`aud`/`exp` 校验，首次回调额外比对 `nonce`，返回 `sub`。`iss` 期望值直接取 discovery 返回的 `issuer`——nw 签 id_token 的 `iss` 与 discovery 的 `issuer` 同源（同一 config），因此天然对齐，ledger 无需硬编码 issuer。
- 依赖选 `jsonwebtoken`（9.x，底层 ring）：用 `DecodingKey::from_rsa_components(n, e)` 直接从 JWKS 构造验签密钥，避免手写 RSA/JWT。
- `TokenSet` 增加 `id_token: Option<String>`；transport 解析 `data.idToken`；`build_authorize_url` 增加 `nonce` 参数 + `generate_nonce()`。
- `src-tauri/oauth.rs`：`NW_SCOPE` 改为 `openid account.read`；`PendingAuth` 增加 `nonce`；登录回调与后台刷新都改为验签 id_token 的 `sub` 作为账号 id；`OidcVerifier` 以 `OnceLock` 进程内单例共享缓存。刷新验签失败只告警不登出。
- 删除 `verify_access_token` / `account_url` / `account_id_from_me` / `NW_ACCOUNT_PATH` 及 4 个测试，无兼容层、无双读。

**关键发现与回补（nw 侧缺口）**

- 阶段 3 暴露：nw 的 `/oauth/token` 此前只实现 `authorization_code`，`refresh_token` grant 直接 `unsupported_grant_type`，而 discovery 却宣称支持 `refresh_token`——ledger 的 OAuth 刷新打该端点本就无法成功。已回补：新增 `refreshTokenGrant`，复用 `SessionService.refresh` 的 CAS 旋转/幂等重放/重用即吊销，要求 refresh token 属于该 client 的 OAuth 会话（web 会话拒绝），scope 含 `openid` 时返回 id_token（按 OIDC Core §12.2 刷新 id_token 不带 nonce）。
- 回灌 registry 并推送：newbie-modules `dda3e73`、nightwatch-backend `5605d171`。

**验证证据**

- `cargo check -p ledger` / `cargo clippy -p ledger-oauth -p ledger`（无 warning）/ `cargo fmt --all --check` 全绿。
- `cargo test -p ledger-oauth`：16 项全过，其中 OIDC 验签 7 项端到端用真实 RSA 密钥 + mock discovery/JWKS 覆盖：正确验签返回 sub、nonce 不匹配、过期、错 aud、错 iss、HS256 算法混淆、kid 不在 JWKS。

**落地 commit**

- ledger `dev` @ `727ac28`（本阶段全部改动）。
- 前置回补：newbie-modules `dda3e73`、nightwatch-backend `5605d171`。

**部署注意**

- ledger 客户端的 `scopes` 白名单须含 `openid`（见阶段 2「上线前数据步骤」）。
- nw 的 `SECURITY_OIDC_ISSUER` 必须与 discovery/JWKS 实际可访问的 origin 一致：dev 通常 `http://localhost:3000`，prod 为带 `/api` 的公开源。ledger 信任 discovery 返回的 `issuer`/`jwks_uri`，该值若与实际路由不符会导致 JWKS 拉取 404。

## nw 前端影响：零代码改动的验证清单

nw 前端把 access token 当作不透明字符串：只在内存持有、只读 `expiresIn`（`src/lib/api-client/session-store.ts:29-105`），从不解析 JWT，refresh 走 httpOnly cookie（devbie ADR-040）。因此阶段 1、4 不要求前端改代码；阶段 2 仅有 consent 页一处 nonce 透传改动（见阶段 2「偏差」），不触及登录/会话主链路。上线前按以下清单验证：

1. 登录、刷新、登出全流程正常（access token 仍是 Bearer 字符串）。
2. 任意带 `aud=nw-web` 的请求全部 200；若出现 401，说明 `aud` 校验先于签发落地，回退阶段 4。
3. SSE / EventSource 路径正常（该路径不解析 token）。
4. web 会话（`oauthScope === null`）不被 `ScopeGuard` 拦截。
5. 冷启动由 httpOnly refresh cookie 重新换取 token 的行为不变。

## 不做

- 不把 token 端点改成 RFC 6749 snake_case / 扁平响应：无消费者受益。
- 不让 nw 第一方前端改走 `/oauth/authorize`：收益为零，成本是重写登录与会话。
- 不做 opaque token + introspection：id_token 已覆盖身份需求。
- 不保留 HS256 双读或旧 `sub` 兼容层。
- 不把 id_token 的 `sub` 改成 opaque id：会波及 nw 后端与审计映射，且没有收益。

## 后果

- ledger 的身份只有一个来源：验签过的 `id_token` 的 `sub`。`/account/me`、`/userinfo` 都不参与身份判定。
- 桌面端 token 的爆炸半径从「该用户全部权限」收窄到 `/userinfo` 与 `/oauth/revoke` 等显式协议端点；`/account/me` 不再对 OAuth 会话开放。
- nw 前端零改动；代价是 access token 算法与 `aud` 切换时的短时效凭证失效及刷新窗口管理，refresh token 保持有效，不要求全量重登。
- 四阶段落地后，scope 设施不再是死代码；未来新增给第三方客户端开放的业务接口必须显式声明 `@RequireScope`，否则默认 403。
