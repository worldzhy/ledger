# 未决事项

未决事项按优先级排列，每条都写明为什么不能随便补；已定事项附在末尾。

## 1. 上下文装配策略

送给模型什么数据，是产品的合规基线。默认建议：

- 只送 schema、列名、类型、少量脱敏样本
- 不送完整数据行、敏感字段、绝对路径
- 每次发送记录端点、上下文哈希、字节数
- 支持私有部署端点

为什么不能后补：装配器是模型唯一的数据出口。先有自由发送、后期再收紧，会让前期所有调用都不合规，且无法追溯。

状态（2026-11-23）：M4 已按 ADR-008 部分实现，只发送 L0 + L1 + L2（CSV 结构）；L3 样本、L4 原始数据与脱敏规则仍未定。（已被下条取代，仅作历史记录。）

状态（2026-11-24，L3/L4 落地）：项目策略新增 `context.samples`（默认关闭、列白名单、1–5 行、公网端点开关），敏感列名黑名单优先；`context.jsonl` 增加每文件 `details`，规则版本 `context-v1`；L4 收紧为仅本机/私网端点，公网一律拒绝。设置页可编辑并保存上下文策略。仍未做：XLSX/JSON 的 schema 与样本、按列敏感度识别、上下文压缩与 token 预算。

状态（2026-11-26，JSON 补齐）：XLSX 的 schema 与样本早在 M4 前已就绪；本次补上 JSON/JSONL 的列结构、行数与样本，沿用同一套白名单与敏感列名规则，规则版本为 `context-v1`。仍未做：按列敏感度识别、上下文压缩与 token 预算。

状态（2026-11-26，预算）：项目策略新增 `context.tokenBudget`（默认 12000，`0` 不限）。装配超限时先丢弃 L3 样本，再把文件元数据降级为 L1 单行，最后停止列出；`context.jsonl` 记录估算 token、预算与未列出文件数。

状态（2026-11-26，敏感与统计）：L3 白名单列增加内容敏感识别（邮箱、手机号、身份证、银行卡、地址、密钥样式），命中即整列剔除，只记列名；L2 增加唯一值数与 email/phone/date 格式合法率。仍未做：摘要式上下文压缩（当前是预算裁剪，不做重写）。

状态（2026-11-26，文档结构）：PDF 与 DOCX 纳入 L2，只记录页数、段落、字符、标题、表格与图片计数；不抽取正文，不进入 L3。损坏、加密或超限文件降级 L1 并提示，`ContextFileDetail` 增加 `document` 统计。

状态（2026-11-26，分层压缩）：预算不足时按完整 L2 → 仅列名 → L1 路径 → 目录聚合 → 未列出五级降级，并输出跨文件共享字段；`compressedFiles` 记录被降级文件数。仍不做 LLM 语义摘要。

## 2. 外测与发布阶段的网络口径

执行期默认口径已于 2026-11-23 确定（ADR-010）：默认离线，联网按运行显式开启并记录；应用不再保存全局网络策略。

外测与发布阶段仍未确认的是：是否允许项目级永久联网、对外承诺的措辞，以及执行期完全离线的验收方式。依赖预装配已实现 Python 部分，安装不再依赖执行期网络。这一条决定对外承诺的措辞，必须与能力同时到位。

## 3. 基础镜像的包清单

引导工具链的边界需要按首批业务场景确定。重点覆盖：中文编码探测、中文字体、Excel 与 PDF 处理、图片处理。

状态（2026-11-25）：已预装 pandas、openpyxl、pyarrow、pdfplumber、charset-normalizer 与 `fonts-noto-cjk`（图片处理由 Pillow 随 pdfplumber 带入）。

## 4. 产物清理策略

中间结果保留多久、按什么条件清理、与运行记录的关系。清理过早会让追溯断链，过晚会让磁盘失控。依赖缓存（应用缓存目录下的 `deps/`）也需要同样的清理策略与容量上限。

状态（2026-11-25）：快照已限制为最近 20 份并在设置页展示占用；`deps/` 缓存已按最近使用时间清理（上限 10 GiB，命中时刷新标记、新装配后回收）；抽取批次在每个「连接 + 资源」下保留最近 50 份，查询结果按项目保留最近 50 份，不做时间淘汰，被对比或查询引用的记录不删。

状态（2026-11-26）：分析结果按项目保留最近 50 份，仍被其它分析作为输入引用的记录不删；抽取批次与查询结果的清理、删除会把分析输入计入引用，避免下游记录断链。

## 5. 外部访问工具的最小集合

`db.query`、`data.fetch`、`model.infer` 三个是起点。需要按首批场景确认还要覆盖哪些：对象存储、邮件、企业内部系统接口。

状态（2026-11-23）：三个起点已实现。`db.query` 支持 SQLite 与 PostgreSQL 只读连接；`model.infer` 只允许显式入口且逐次审批。其余目标仍未定。

状态（2026-11-24）：数据集工具面已补齐 `data.discover`、`data.extract`、`data.diff`（P1），协议与编排就位。P2 已把 PostgreSQL 与 SQLite 连接器注册进宿主，控制面通过 `StdioConnectorClient` 接入；`db.query` 与连接测试均改走宿主并删除直连实现，不再保留进程内路径。SQLite 只映射明确的亲和性（INT/REAL/TEXT/BLOB/BOOLEAN），`NUMERIC`/`DECIMAL`、日期时间与无声明类型的表整表跳过。P3 已加入 S3 连接器：前缀下每个 Parquet 对象是一个资源，发现阶段只读 footer，抽取按单对象下载；静态凭证与区域/自定义端点都放在凭证 JSON。控制面已接入 S3/HTTP 连接的创建、编辑、删除与测试；连接测试对 S3/HTTP 执行 `Discover`。

状态（2026-11-24，P4）：HTTP 连接器已注册进宿主。一个连接对应一个端点，资源名为其路径与查询串；响应为 JSON 对象数组（可用 `dataPath` 指向嵌套数组），next-token 分页，游标为 `{"token": ...}`，`writeMode` 固定 `append`；支持 bearer/basic/固定头认证与可配 `primaryKey`。契约测试覆盖分页、游标、认证头、嵌套类型拒绝与状态码映射。控制面入口已补齐：`ConnectionProfile` 新增 `endpoint`，`DbDriver` 扩展为 SQLite/PostgreSQL/S3/HTTP；设置页可选择驱动、填写 endpoint 与凭证 JSON；S3/HTTP 测试走 `Discover`，HTTP 公开接口允许空凭证。

状态（2026-11-24，P5）：Snowflake 连接器已注册进宿主，走 REST SQL API + PAT，不引入原生驱动。一个连接对应一个 schema，发现读 `INFORMATION_SCHEMA`，抽取整表并用 `TO_VARCHAR` 统一取值；202 异步语句按 1 秒轮询，结果按分区顺序下载；`NUMBER`/时间戳/二进制等映射到规范类型，`TIME` 与半结构化类型降级为字符串，地理与向量类型整表跳过。`Query` 明确返回 `INVALID_REQUEST`。控制面已可选 Snowflake，连接测试走 `Discover`。契约测试用 wiremock 覆盖发现、分区、轮询、认证与对象不存在；没有真实 Snowflake 账号，未做真实环境验收。

状态（2026-11-24，验收）：P1–P4 已做验收补齐。新增 `ledger-tools` 端到端测试，经真实连接器宿主进程与真实 SQLite 跑通 `data.discover` → `data.extract`（两次抽取 `logicalHash` 一致）→ `data.diff`（重复执行 `logicalHash` 一致）。契约测试补上空表/零行抽取、schema 变化（SQLite 加列）、S3 空前缀与 403、HTTP 空样本页与类型漂移、PostgreSQL 空表与错误口令（Docker）。工具层补上“endpoint 变化使既有授权失效”的测试。真实 SIGKILL 崩溃仍以 `_staging` 清理与半成品删除的模拟测试覆盖。

## 6. 四项预算（暂缓）

ADR-004 要求单次运行时长、命令数、磁盘写入量、网络请求数四项上限。当前只保留容器已有的内存、CPU、时长上限作为进程级兜底，不升级为项目级配置。

暂缓理由：编排层尚未出现，四项预算暂无消费者；按「未上线系统禁止过度设计」先不做。

启用条件，满足任一即可：出现真实失控迹象（循环重试、异常写盘、异常出站）；或进入外测。

启用时按分层归属实现：内存、CPU、时长由容器强制；命令数由镜像内包装器计数；磁盘写入按运行目录增量轮询并中止；网络请求由 ADR-007 的工具层计数。预算值放入项目策略文件。

## 7. 工具并发、取消与重试（暂缓）

当前工具调用串行、不可取消，也没有自动重试；失败由模型根据结构化错误自行修正。

暂缓理由：单会话串行已能覆盖首批场景，并发与取消需要先有编排层的生命周期概念。

## 8. 工具类别语义（已定）

`ToolCategory` 缺少"本地写入"语义，`workspace.write` 目前归入 `outboundWrite`，与枚举定义"写入外部系统或送出数据"不符。新增类别会触及策略文件与界面文案，需与迁移一起做。

启用条件：引入新的出站工具，或需要按类别收紧策略时。

状态（2026-11-26）：新增 `LocalRead`/`LocalWrite`，`workspace.read` 与 `workspace.write` 改用本地类别，审批卡片不再把本地文件操作显示为出入站。策略版本升到 4，加载 v3 策略时把这两类旧授权就地迁移，不要求用户重新授权。其余工具类别不变。

## 9. ~~Connector extract/query 的 sink 统一~~（已关闭，2026-11-28）

当前 `Connector` trait 的 `extract` 与 `query` 各自手写「行流式写入」管道：buffer → `record_batch` → `sink.write`（见 snowflake.rs 188-214）。同时存在两套几乎同形的写入抽象：`BatchSink`（流式分批，面向落地批次）与 `QuerySink`（`begin/write/finish`，面向单次结果）。

为什么不能随便补：这是纯结构重构但触及所有第一方 connector 的内部实现路径，必须在测试全绿下逐 connector 迁移，不能一刀切。

重构方向（2026-11-27 评审）：
- **保留两个方法签名**：`read`（资源名 + 控制面已提交 schema + cursor，connector 内部生成 SQL）与 `query`（自由 SQL + 参数，connector 执行）输入语义不同，不合并。
- **抽取共用行流式写入器**：buffer → `record_batch` → sink.write 这段管道抽成 helper，read/query 都调它。
- **统一 sink**：`BatchSink` 与 `QuerySink` 的 begin/write/finish 形态合并为一个带「分批上限」参数的 sink；落地批次默认按 `WRITE_BATCH` 分批，单次查询按整结果一次性 finish。
- 命名对齐：评估 trait 方法 `read` 是否改名 `extract`，与线协议命令 `extract` 对齐（当前跨层错开：协议叫 extract、trait 叫 read）。命名取向单独拍板，不夹带在重构里。

启用条件：开始动 Snowflake MCP 后端（ADR-020）之前完成，避免在旧管道上叠加 MCP transport 后再回头重构。

状态（2026-11-28，命名已落地）：trait 方法 `read` 已改名为 `extract`，`ReadOutcome` 改名 `ExtractOutcome`，postgres / sqlite / snowflake 三模块文件 `read.rs` → `extract.rs`，http / s3 / mcp / server dispatch 与测试调用点同步更新（commit `fc31391`）。

状态（2026-11-28，共用 flush 已抽取）：取证后修正了第 9 条的剩余范围——`RowStream` + `WRITE_BATCH` 早已存在，`BatchSink` 与 `QuerySink` 也已是封装关系（QuerySink 内部 wrap BatchSink），并非两套并行抽象。真正剩余的重复是每个 connector 在 flush 闭包里手写 `record_batch(schema, rows) → sink.write(&batch)` 这段两行管道。已在 `RowStream` 上新增 `push_batch` / `finish_batch` 两个自带 flush helper（接收 `&[ColumnSchema]` + `&mut BatchSink`），snowflake / postgres / sqlite / mcp 四个 extract 路径全部迁移为一行调用；write_back 路径的 sink 是 `&mut Option<BatchSink>`（option 解包），与 extract 不同形，保持现状不动。纯结构重构，全仓 44 个测试套件全绿。

状态（2026-11-28，本条关闭）：重构方向四条全部落地或判定为无需做——①保留 extract/query 两签名（输入语义不同，未合并）②共用行流式写入器（RowStream 早已存在，本轮把 flush 闭包也抽进去）③BatchSink/QuerySink 合并（取证判定二者是封装关系而非并行抽象，强行合并会压扁 QuerySink 的 schema 延迟声明语义，不做）④read→extract 命名（commit `fc31391` 已完成）。本条关闭，ADR-020 的前置依赖解除。

## 10. ~~预存的 protocol test 失败~~（已修复，2026-11-28）

`ledger-connector-protocol::tests::write_back_dry_run_never_mutates_and_keeps_the_snapshot_path` 的真实根因并非 snapshot 丢失——panic 发生在断言 `"operation":"update"`，而 `BatchStrategy` 早已按 ADR-015 序列化为 camelCase `"strategy":"updateListed"`，断言停留在旧契约上（字段曾叫 `operation`、值曾叫 `update`）。snapshot_dir 契约本身从未被证伪。修复：断言改为 `"strategy":"updateListed"`，cargo test 9/9 绿。

## 11. 前端 N/M 状态机适配 8 个 BatchStrategy

当前审批卡对所有策略统一显示三数字同步（insert / update / delete）。8 个策略各自只影响其中一个子集（`DeleteListed` 只产生 delete 影响、`InsertListed` 只产生 insert 影响、`UpsertAndDeleteNotListed` 三者都有），但 UI 不区分。

为什么不能随便补：用户面对一个 `DeleteListed` 回写时，看到「insert 0、update 0、delete N」三行是认知负担——UI 应该只渲染该策略真正产生的数字子集。但策略→数字子集映射是设计决策，不是顺手改的事。

启用条件：下一次前端审批卡迭代时。

## 12. Rollback 触发流程与 UI

before-image snapshot 已经在 dry-run 阶段落盘到 `.ledger/write-back-runs/<extraction_id>/before.parquet`，但"如何用这个 snapshot 回滚"的触发路径、用户交互、与对账结论的关联都未定义。

为什么不能随便补：回滚是写生产的反向操作，比写回本身更敏感。需要先回答：回滚按钮何时出现（成功后？失败后？任何时候？）、回滚是独立 run 还是附加 run、回滚后是否需要再次 N/M 预检。在写回尚未在真实客户环境使用前，这些决策可以先不拍板，但文档要明确"回滚未做"。

启用条件：写回链路在真实客户环境跑过一次之后。

## 13. sqlite upsert / delete 策略的角色定位

`sqlite/write_back.rs` 当前只实现 `UpdateListed` / `InsertListed`，其余 6 个策略返回 `InvalidRequest` stub。

为什么不能随便补：sqlite 目标的角色未拍板——如果 sqlite 只是本地工作区，永久 stub 是对的；如果用户真的会从 sqlite 做回写（比如导出到本地 sqlite 再分发），6 个 stub 都要补。这是产品决策，不是代码补全。

启用条件：跟用户确认 sqlite 目标在业务中的角色。

## 14. 类型映射抽共享

postgres / sqlite / snowflake 三个 encode.rs 各自维护 ADR-015 类型映射。SQLite 类型集比 PG 小，无法完全共用，但"哪些类型支持"这种元数据可以集中到 `ledger-core`。

为什么不能随便补：三个 connector 的 driver 类型不同（`PgRow` / `SqliteRow` / HTTP JSON），decode 路径无法完全统一——只有"类型集合是否支持"这种元数据能集中。抽错粒度会引入跨 crate 的共享耦合。

启用条件：新增 ADR-015 类型时（比如加 Decimal 扩展）再考虑集中。

## 15. 剩余大文件物理拆分

截至 2026-11-28 的候选清单（按行数降序）：

- `crates/ledger-agent/src/lib.rs`（1027，边界模糊，需设计 session）
- ~~`crates/ledger-query-worker/src/sql.rs`（942）~~（已拆分，2026-11-28，commit `f206e7e`：生产代码留 `sql/mod.rs` 543 行，测试抽到 `sql/tests.rs` 396 行）
- `crates/ledger-connector-host/src/connectors/postgres/write_back.rs`（885，内聚度高）
- ~~`crates/ledger-data/src/analysis/tests.rs`（884）~~（已拆分，2026-11-28，commit `7e0255b`：转为 `tests/mod.rs` + `review.rs` / `inputs.rs` / `retention.rs` 子模块）
- ~~`crates/ledger-connector-host/src/server/tests.rs`（830）~~（已拆分，2026-11-28，commit `1cac61f`：转为 `tests/mod.rs` + `protocol.rs` / `extract_staging.rs` / `query.rs` / `host_resilience.rs` / `concurrency.rs` 子模块，共享 `Harness` fixture 留在 mod.rs）
- ~~`crates/ledger-engine/src/deps.rs`（817）~~（已拆分，2026-11-28，commit `a24476f`+`83edfbf`：生产代码留 `deps/mod.rs` 580 行，测试抽到 `deps/tests.rs` 237 行）
- ~~`crates/ledger-batch/src/lib.rs`（809）~~（已拆分，2026-11-28，commit `b8e3588`：lib.rs 留 640 行公开 API，inline 测试抽到 `tests.rs` 167 行）
- ~~`crates/ledger-data/src/extraction.rs`（753）~~（已拆分，2026-11-28，commit `f801564`：生产代码留 `extraction/mod.rs` 420 行，测试抽到 `extraction/tests.rs` 332 行）

为什么不能随便补：`agent/lib.rs` 内聚度高但边界模糊，拆错会引入跨模块耦合；`write_back.rs` 内聚度高，拆出去反而要跨模块传一堆参数。其他测试文件拆分是纯物理移动，可以独立 commit。

启用条件：每个文件独立触发，不一次性动全部。

附带清理项（跟拆分同 session 顺手做，不单独立项）：
- 预存的 cargo fmt drift（`ledger-agent/src/lib.rs`、`ledger-data/*`、`ledger-tools/*`）：一次 `cargo fmt` 命令清掉，独立 commit。
- sqlite `bind_scalar` / `bind_param` 的 doc 互相关联：postgres 已做，sqlite 同位置没做，纯注释级改动。
- Declarative SQL transform channel（跨 row 聚合场景）：跟 write-back 无关的独立 milestone，未立项。

## 已定

- 模型出口字节按实际序列化的请求体统计，包含 system 提示、历史消息与工具 schema；被用户拒绝的调用记为 0 字节。（ADR-007）
- 快照粒度：全量快照。每次运行前把整个工作区复制到 `.ledger/snapshots/<run-id>`，跳过 `.ledger` 与 `.git`，保留空目录，不跟随符号链接。运行记录写入快照目录、粒度与体量；恢复以运行记录为准，删除工作区其余内容后写回快照，仍保留 `.ledger` 与 `.git`。容器对 `.ledger` 只读覆盖挂载，运行无法删除快照与记录。增量快照只有在工作区规模成为瓶颈时才需要重新评估。（ADR-004）
- 快照保留与磁盘告警：每个工作区只保留最近 20 份快照，创建新快照后按目录 mtime 清理更早的；设置页展示快照数量与占用，超过 5 GiB 给出告警。清理失败不阻断运行。
- 无产物的运行不执行校验：运行没有新增或修改工作区文件时，校验记为「不适用」，运行仍可固化为可重复任务；有产物但项目无校验清单时仍是「无可信判定」。（ADR-009 补充）
- 基础镜像预装常用数据依赖：pandas、openpyxl、pyarrow、pdfplumber、charset-normalizer 与 `fonts-noto-cjk`；镜像标签携带 Dockerfile 内容指纹，内容变化时自动重建，避免旧镜像长期沿用。
- 中间结果留存：抽取批次按「连接 + 资源」保留最近 50 份，查询结果与分析结果按项目各保留最近 50 份；不做时间淘汰。被对比、查询或分析记录引用的批次/结果不删，删除失败不影响已完成的抽取或查询。
- 依赖缓存回收：装配命中时刷新 `deps.json` mtime，新环境发布后按最近使用时间删除超出 10 GiB 的旧条目；当前运行使用的条目永不删除。
- 运行面只有 Python：基础镜像只带 Python/uv 与预装数据依赖，Node 运行时及其包管理器已移除；不支持 JS 项目依赖装配。（2026-11-26）
- ADR-020（统一数据访问层：Source 抽象与 MCP adapter）已完整落地（2026-11-28 取证）：`Connection.transport`（`Direct` / `Mcp { url }`）已实现；`Connector::call_tool` 默认 fail-closed 已就位；`McpSource`（HTTPS JSON-RPC + `list_tools` 语义推断 Data/Action + 数据行集走 `RowStream → BatchSink`、动作型透传）已实现；dispatch 层按 transport 路由（`Mcp` 一律委派 `McpSource`，`Direct` 才走 native connector），Snowflake 取行不在 connector 内分叉而在 dispatch 层收敛；wire 协议 `Request::CallTool` 已定义。本条此前未在 backlog 登记，故被连续误判为"未开工大方向"，现补记为已定。
