# 未决事项

未决事项按优先级排列，每条都写明为什么不能随便补；已定事项附在末尾。
（2026-11-28 激进清理：已完成条目整条下沉到「已定」区，未决区只留真正未决项。）

## 1. 外测与发布阶段的网络口径（2026-12-04 已定）

执行期默认离线（ADR-010）不变。三项口径已定：

1. **不提供项目级永久联网**。`compute.run` 的 `network` 是 per-run 布尔且 `permanent_allowed=false`，联网每次单独批准、仅当次有效。永久授权会把一次误批变成长期敞口，而收益只是少点一次。
2. **对外措辞三段式**：「执行容器默认无网络；需要联网时由你逐次批准，仅对本次运行生效；依赖装配与外部数据源连接不受此限。」不得宣称「应用完全离线」——那与 `compute.run` 的能力不符。
3. **离线验收三步清单**（外测前执行，不建自动化）：断网后 ①打开已有项目 ②跑纯本地 DAG（含 transform 容器）③预览与导出产物；需要联网的步骤单列为「需授权用例」。

## 2. 四项预算（暂缓）

ADR-004 要求单次运行时长、命令数、磁盘写入量、网络请求数四项上限。当前只保留容器内存/CPU/时长兜底。

启用条件：出现真实失控迹象（循环重试、异常写盘、异常出站），或进入外测。启用时按分层归属实现：内存/CPU/时长由容器强制，命令数由镜像内包装器计数，磁盘写入按运行目录增量轮询，网络请求由 ADR-007 工具层计数；预算值放应用全局配置（AppConfig，ADR-021），不进项目策略文件。

附注：当前除容器三项兜底外，另有 agent 步级上限 max_steps=12（计工具调用轮次，非镜像内命令数）；ADR-004 决策表「超出预算→暂停并等待确认」一行随四项预算一并暂缓，容器超时当前只返回标记结束 run，无暂停确认交互。

## 3. 工具并发、取消与重试（暂缓）

当前工具调用串行、不可取消、无自动重试；失败由模型按结构化错误自行修正。需先有编排层的生命周期概念。

已闭环的两半：

1. 交付运行在 IPC 命令内同步执行，`task_run_cancel` 只接受 `awaiting_confirmation`，所以进程中途死亡会把行永久留在 `running`——启动与打开项目时 `ledger_workspace::workbench::settle_interrupted_runs` 会把它结算为 `cancelled` 并取消其待审批 sink。
2. 进程被强杀时 `--rm` 不会触发，容器会一直跑——所有容器（`ledger-run-*` / `ledger-deps-*` / `ledger-selfcheck-*` / `ledger-transform-*`）启动时都带 `com.worldzhy.ledger.owner` label，启动时 `ledger_agent_runtime::reclaim::reclaim_orphans` 按该 label `rm --force` 回收。回收按应用而非进程划线：同时开两个实例时，另一实例正在跑的容器也会被回收，而应用本就按「单实例、单工作区」假设运行。

仍未闭环：用户无法终止正在执行的运行（需先有节点级中断边界）。

## 4. task_run 合并遗留尾巴（2026-12-02 结案）

task_run 单表合并（commit `1cfbbe4`）已落地，2026-12-01 task state machine + DAG executor 重构后前两条已闭环，第三条于 2026-12-02 随 round16 R16-07 闭环：

1. ~~Tauri 查询命令缺失~~ → ✅ 已由 `task_run_list_pending`（commit `9b5c9a4`）+ 前端独立审批页（`f0ad2d4`）解决。
2. ~~agent 路由层 task_run_id 回填断链~~ → ✅ 随 DAG executor 落地失效：`PreparedCall.deliver_task_run_id` 字段已在 commit `a988ce9` 删除，整条链路重写为 task_id + frozen DAG 模式。
3. ~~backup 行 task_run_id 未回填~~ → ✅ 2026-12-02：`mirror_execute_to_db` 对 approved dry-run 与 second-gate rerun 两个 backup 调 `ledger_db::attach_run`，其他 run / 未批准 preview 的 backup 保持原样；测试 `finalize_attaches_only_approved_and_rerun_backups_to_task_run`。不再等 restore 真实跑过。

## 5. Restore 落地（原"Rollback 触发流程与 UI"）

**最新设计（2026-11-30 用户定稿）**：Restore 不是独立系统层命令，也不是独立 task 类型——它是**业务层预填标签**。系统层只有一个通用执行单位 Deliver；恢复 = 一次 Deliver，只是「输入产物」不是 DAG 产物，而是某次 deliver dry-run 拍的 backup blob。

已就绪的地基：
- backup 在 deliver dry-run 阶段自动拍 before-image（内容寻址 blob）。
- ADR-032 `backup` 表（`file_hash` / `rows_hash` / `task_run_id` / `target_table` / `started_at` / `finished_at`）已实施（migration 0006，2026-12-01；哈希对齐 extraction 双哈希、时间字段由 `created_at` 拆为真实备份窗口，2026-12-01 修订）。
- `backup.connection_id` 软引用列已落地（migration 0008，commit `331f1d6`）：restore 默认预填原连接，用户可改选。

落地状态（2026-12-01）：
1. ✅ 系统层：Deliver 的输入产物源除 DAG 产物外，能引用一个 backup blob（`DatasetRef::Backup` 变体 + dry_run/execute 放行，commit `473b669` 之前已就绪）。
2. ✅ 数据层：实施 `backup` 表（ADR-032 决策二；migration 0006 落地）。
3. ✅ 前端：`/restore` slash 命令在会话流内弹出 RestoreCard，列出 backup 快照（时间 / 来源连接 / 目标表），点"创建"生成 deliverable task（推荐写策略 `UpsertAndDeleteNotListed`），创建成功后该行原地显示"已创建"状态（commit `6d07dc4` `d97c79a` `adfa82b` `8a71439`）。

不做：不建 `data.restore` 命令、不建 RestoreTask 实体、不建 task 类型标记、不做派生血缘入口。

启用条件：写回链路在真实客户环境跑过一次之后。

## 6. 类型映射抽共享

postgres / sqlite / snowflake 三个 encode.rs 各自维护 ADR-015 类型映射。decode 路径无法统一（driver 类型不同：`PgRow` / `SqliteRow` / HTTP JSON），只有"类型集合是否支持"这种元数据可集中到 `ledger-core`。抽错粒度会引入跨 crate 共享耦合。

启用条件：新增 ADR-015 类型时（如 Decimal 扩展）。

## 7. ~~Declarative SQL transform channel~~（2026-12-02 删除）

原设计 TransformSpec::Declarative + 六种 Op + 模板化引擎，意图让 agent 输出结构化意图而不是完整 SQL。2026-12-02 用户拍板**永远不需要**：列引用校验（`read_schema` + sqlparser 提取 + 差集）+ AST 白名单（单 COPY SELECT-only）+ 容器隔离三条轻量修复已覆盖"静默错误 + 纵深防御"全部问题，且真正的正确性靠审核闭环。边际收益为负。

## 8. task_run 审批撤销通道（2026-12-02 结案）

pending JSON 文件已废弃（commit `1cfbbe4`），审批状态直接落 `task_run` 行（`status=awaiting_confirmation`）。撤销通道前后端均已闭环：

- ✅ **命令层** `task_run_cancel`（[data.rs:1416](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L1416)）：仅允许 `awaiting_confirmation` run 改为 `cancelled`，并联动 cancel sinks。
- ✅ **前端入口** [task-approval-panel.tsx](file:///Users/worldzhy/src/ledger/src/features/run/task-approval-panel.tsx) 的取消按钮调 `api.taskRunCancel`。
- 原"关闭卡片后卡死"的场景不再成立——待审批列表 + 审批卡上都有撤销入口。

## 9. round16 遗留安全项（2026-12-02）

round16 评审（[报告](reviews/expert-review-2026-12-02-round16.md) §13）已修完 P1（R16-01/02/03）与多数 P2。以下为核实后仍开放项，均记录过「为什么现在不补」：

- **R16-17 未验签 JWT 身份（2026-12-04 已修）**：身份不再从 token 载荷解码。登录与刷新拿到 access token 后调 `GET /account/me`（nw 的 JWT guard 验签），只有 2xx 且带非空 `id` 才写入 keychain；伪造 token 无法通过登录。之所以不在客户端验签：nw 用对称密钥（HS256）签发，客户端持有密钥即可伪造，验签能力与签发能力必须分开。剩余边界：IPC 门禁用 `Session` 镜像只判「有没有 token」（ADR-034 有意设计），真实授权由 nw API 侧裁决。**对齐 OIDC 的完整方案见 [ADR-039](decisions/039-oidc-alignment.md)**（nw 成 OP + ledger 只认 id_token + OAuth 会话默认拒绝）。
- **R16-14 明文 HTTP 回环（2026-12-04 决定等域名）**：ADR-026 定位为开发态；`NW_BASE_URL = "http://localhost:3000"` 是代码常量，切换是 code change。决定：生产 HTTPS 域名就绪后改常量，本轮不加 release 守卫。
- **R16-19 运行命令明文落盘**：仅在用户把 secret 直接写进命令时涉及；改为脱敏落盘会破坏「run.json 可复现」语义，需与 restore 一起设计。
- **R16-20 装配容器可联网取不可信源**：ADR-002 有意允许装配联网；收紧需先有私有源/镜像方案。

## 已定

- 上下文装配分层（ADR-008）：L0+L1+L2 结构发送；L3 样本列白名单 + 内容敏感识别（邮箱/手机号/身份证/银行卡/地址/密钥，命中整列剔除只记列名）；L4 仅本机/私网端点，公网拒绝；token 预算默认 12000（`0` 不限），超限按完整 L2→仅列名→L1 路径→目录聚合→未列出五级降级；PDF/DOCX 只记结构计数不抽正文；JSON/JSONL 已补齐 schema 与样本。规则版本 `context-v1`。**摘要式上下文压缩（LLM 重写）明确不做**，预算裁剪为最终口径。
- 基础镜像包清单：pandas、openpyxl、pyarrow、pdfplumber、charset-normalizer、`fonts-noto-cjk`；镜像标签带 Dockerfile 内容指纹，内容变化自动重建。
- 产物清理：快照留最近 20 份、超 5 GiB 告警；`deps/` 缓存上限 10 GiB 按 mtime 回收、当前运行条目永不删；抽取批次按「连接+资源」留 50 份，查询/分析结果按项目各留 50 份，被引用不删，清理失败不阻断。
- 外部访问工具面：`db.query`（SQLite/PostgreSQL 只读）、`data.discover/extract/diff`、`model.infer`（显式入口逐次审批）；连接器宿主注册 SQLite/PostgreSQL/S3/HTTP/Snowflake（REST SQL API + PAT）；控制面支持连接创建/编辑/删除/测试，S3/HTTP 测试走 `Discover`。
- 工具类别语义：`ToolCategory` 新增 `LocalRead`/`LocalWrite`，`workspace.read/write` 归本地类别；策略版本升 4，旧授权就地迁移不要求重新授权。
- Connector sink 统一（原第 9 条）：trait `read`→`extract` 改名完成；`RowStream::push_batch/finish_batch` 抽取共用 flush，snowflake/postgres/sqlite/mcp 四个 extract 路径迁移为一行调用；`BatchSink`/`QuerySink` 取证判定为封装关系（不合并）。
- protocol dry-run 测试断言已修正为当前 camelCase 契约（`"strategy":"updateListed"`），snapshot_dir 契约从未被证伪。
- 大文件物理拆分：`analysis/tests`、`server/tests`、`query-worker/sql`、`engine/deps`、`ledger-batch lib`、`data/extraction` 均已拆为 `mod.rs` + 独立 `tests.rs`；`agent/lib.rs`（边界模糊）与 `postgres/write_back.rs`（内聚度高）判定为不拆。
- 模型出口字节按实际序列化请求体统计（含 system 提示、历史消息、工具 schema）；被拒调用记 0 字节。（ADR-007）
- 快照粒度全量：整工作区复制到 `.ledger/snapshots/<run-id>`，跳过 `.ledger` 与 `.git`，容器对 `.ledger` 只读挂载。（ADR-004）
- 无产物的运行不执行校验，记为「不适用」，仍可固化为可重复任务。（ADR-009 补充）
- 运行面只有 Python：基础镜像只带 Python/uv 与预装数据依赖，Node 运行时及其包管理器已移除。
- 前端审批卡按 WriteStrategy 渲染数字子集（ADR-022，原 backlog #4）：RowImpact 拆 `inserted_rows` / `updated_rows` / `deleted_rows`（Option<u64>）；upsert 类不可计算字段填 `None`，前端不渲染该行；其余 6 策略填精确分项；postgres 8 策略全量填值；snowflake 不实现 write_back。原 `BatchStrategy` 命名已于 ADR-028 改为 `WriteStrategy`。
- sqlite 连接器收回写入能力（ADR-019 2026-12-01 修订，原 backlog #6）：真实客户系统不会使用 sqlite 作为写回目标。删除 `sqlite/mutate.rs`（原 UpdateListed/InsertListed 实现 + 6 个 stub），deliver 走 trait 默认的 `UnsupportedType` 拒绝路径。sqlite 保留为只读数据源（query/extract/discover 不变）。
- 一键 Run 授权语义（2026-12-02，round16 D-1 已定）：点击 Run 即视为用户同意系统先执行 dry-run 预检，再以该预检结果作为批准依据继续写回；不要求 Run 之后再单独展示行影响并二次点击批准。second-gate 重测与 N/M 漂移阻断保留。
- IPC 会话门禁（2026-12-02，ADR-034，修 round16 R16-04 最小版本）：`invoke_handler` 层按命令名 fail-closed，仅 `app_snapshot` + 4 个 oauth 命令在未登录时放行；`oauth::Session` 用 `AtomicBool` 镜像 keychain，启动播种、登录/登出/refresh 失败三处更新。按角色授权与未验签 JWT 仍开放（见 §9）。
- CI 门禁补齐 dev（2026-12-02，修 round16 R16-15）：`verify.yml` 的 push 触发由仅 `main` 扩为 `main` + `dev`；为使门禁真有约束力，先清空 clippy 基线（`Ok(...?)` 冗余、`io::Error::other`、needless borrow、too_many_arguments 等 40+ 条）并统一 `cargo fmt`，`clippy -D warnings` + `fmt --check` + `test --workspace` + `npm run verify` 本地全绿后才开启。
- Transform 沙箱化（2026-12-02，ADR-033 已定，修 round16 R16-02）：DAG transform 节点（SQL + Python）从宿主进程 / 宿主 python3 子进程下沉到逐节点容器执行；base 镜像预装 DuckDB；宿主 DuckDB 保留但只执行宿主生成的可信 SQL，agent 生成的 SQL 永不进宿主 DuckDB。容器禁网、最小挂载、零凭证；配置锁定与单语句校验搬入容器入口；宿主侧保留输出独立校验防投毒，与 second-gate 互补。已实施（经注入 TransformRunner trait 落地；单元/契约测试 + 真实容器 E2E 4/4 通过）。
- Transform 纵深防御（2026-12-02，落地，**ADR-035 删除**）：TransformSpec::Sql 路径在宿主侧加两道 AST 检查，容器启动前终止——`ast_whitelist_check`（单 COPY SELECT-only，拒绝 DML/DDL/PRAGMA/多语句/SELECT INTO）+ `validate_columns_against_upstream`（sqlparser 提取列引用 vs 上游 parquet schema 差集，豁免 SELECT alias）。新增 `ledger-workspace/src/sql_safety.rs`，12 单测全通过。这两道检查替代了本 ADR-035 的 TransformOp 管道——用户拍板永远不需要那种意图→执行分离的重型方案，列引用校验 + AST 白名单 + 容器隔离三条轻量修复 + 审核闭环已覆盖全部问题。
