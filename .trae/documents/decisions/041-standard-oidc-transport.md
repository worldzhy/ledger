# 041 标准 OIDC transport：对齐 snake_case、扁平响应与 public client revoke

- Status: accepted
- Date: 2026-12-07
- Related: ADR-039, newbie-modules ADR-076, nightwatch-backend ADR-086
- Supersedes: ADR-039 decision five and the derived camelCase/envelope transport guidance only

## Background

ADR-039 让 ledger 成为 Nightwatch 的直接 OIDC Relying Party：Authorization Code + PKCE、系统浏览器/deep link、ID Token/JWKS 验签、keychain、自动刷新和离线策略均已成立。当时同时决定 token 端点继续消费 camelCase + `{code,error,data}` 业务信封，并让 revoke 使用 JSON、camelCase 和额外 Bearer access token。

Nightwatch 现按 newbie-modules ADR-076 切换为标准 OAuth/OIDC wire，且不再保留旧格式双读。ledger 必须同期修改 HTTP transport，否则登录、刷新和登出会在 Provider 切换后失败。

本次只解决协议传输，不重新设计 ledger 登录架构。

## Decision

### 1. Token 与 refresh 使用标准 form 和顶层 JSON

`crates/ledger-oauth/src/transport.rs` 删除 `Envelope<T>` 与 camelCase wire struct：

- authorization code grant 发送 form `grant_type`、`client_id`、`code`、`redirect_uri`、`code_verifier`；
- refresh grant 发送 form `grant_type`、`client_id`、`refresh_token`；
- 成功响应直接解析顶层 `access_token`、`refresh_token`、`token_type`、`expires_in`、`scope`、`id_token`；
- 错误直接解析顶层 `error`、`error_description`，不再读取业务 `{code,error,data}` 信封。

不保留旧字段或信封 fallback。旧 Provider 响应应明确失败，而不是被误判为合法 token。

### 2. Revoke 按 RFC 7009 使用 public client 语义

revoke 改为 `application/x-www-form-urlencoded`，发送 `token`、`token_type_hint`、`client_id`。删除额外 Bearer access token 参数以及调用方传参，不再发送 JSON 或 camelCase `tokenTypeHint`。

空 HTTP 200 为成功；未知或已吊销 token 的 200 同样视为成功。transport 测试覆盖 client_id 被发送、无 Authorization Bearer、标准错误解析以及旧信封拒绝。跨 client 归属校验由 Provider 执行，ledger 不尝试撤销其他 client 的 token。

### 3. 直接 RP 架构与既有安全边界不变

ledger 不引入 newbie account、宿主 Web Session 或桌面 BFF。以下保持不变：

- 系统浏览器、自定义 scheme deep link、state、PKCE(S256)；
- discovery、RS256/JWKS、ID Token 的 `iss`/`aud`/`exp`/`nonce` 校验与 `sub` 身份来源；
- keychain、自动刷新、刷新验签失败策略、离线策略；
- `scope=openid`、UI、业务数据和数据库结构。

ADR-039 除 wire 决策外的内容继续有效，尤其是“不保留 HS256 双读”“身份只来自验签过的 ID Token”“OAuth 会话默认拒绝业务 API”。

## Rejected alternatives

| Alternative             | Rejection reason                                                                                        |
| ----------------------- | ------------------------------------------------------------------------------------------------------- |
| 同时解析新旧 wire       | 延长不标准协议寿命，并可能把旧业务信封误当成标准 OIDC 响应                                              |
| 保留 Bearer revoke      | public client 不应为了撤销 refresh token 额外依赖 access token；新 Provider 已按 client 归属保护 revoke |
| 改为装配 newbie account | ledger 是直接桌面 RP，没有网站宿主账户会话需求，会扩大架构而不产生收益                                  |
| 不改 transport          | Provider 切换后 authorize 虽可完成，但 token exchange、refresh 和 revoke 会失败                         |

## Impact

- 修改 `ledger-oauth` transport、调用方 revoke 参数和相关单元测试；不改变 TokenSet 的领域语义。
- 执行现有 `cargo fmt --all --check`、`cargo check`、`cargo clippy` 与相关 `cargo test`。
- 对真实 Nightwatch 完成 authorize → token → ID Token 验签 → refresh → revoke，并单独确认 revoke 请求无 Bearer、包含正确 `client_id`。
- 本 ADR 不重写 ADR-039 的实施记录与历史证据；仅取代其第五项及派生 wire 口径。
