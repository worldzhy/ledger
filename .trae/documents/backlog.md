# 未决事项

未决事项按优先级排列，每条都写明为什么不能随便补；已定事项附在末尾。
（2026-11-28 激进清理：已完成条目整条下沉到「已定」区，未决区只留真正未决项。）

## 1. 外测与发布阶段的网络口径

执行期默认离线（ADR-010）已定。未确认：是否允许项目级永久联网、对外承诺措辞、执行期完全离线的验收方式。这一条决定对外承诺的措辞，必须与能力同时到位。

## 2. 四项预算（暂缓）

ADR-004 要求单次运行时长、命令数、磁盘写入量、网络请求数四项上限。当前只保留容器内存/CPU/时长兜底。

启用条件：出现真实失控迹象（循环重试、异常写盘、异常出站），或进入外测。启用时按分层归属实现：内存/CPU/时长由容器强制，命令数由镜像内包装器计数，磁盘写入按运行目录增量轮询，网络请求由 ADR-007 工具层计数；预算值放应用全局配置（AppConfig，ADR-021），不进项目策略文件。

附注：当前除容器三项兜底外，另有 agent 步级上限 max_steps=12（计工具调用轮次，非镜像内命令数）；ADR-004 决策表「超出预算→暂停并等待确认」一行随四项预算一并暂缓，容器超时当前只返回标记结束 run，无暂停确认交互。

## 3. 工具并发、取消与重试（暂缓）

当前工具调用串行、不可取消、无自动重试；失败由模型按结构化错误自行修正。需先有编排层的生命周期概念。

## 4. 前端审批卡按 BatchStrategy 渲染数字子集（已定，ADR-022）

已落地：WriteBackOutcome / WriteBackResponse / WriteBackPreview 三契约拆 `inserted_rows`/`updated_rows`/`deleted_rows`（Option&lt;u64&gt;）；upsert 类不可计算字段填 `None`，前端不渲染该行；其余 6 策略填精确分项；postgres 8 策略 + sqlite 2 策略全量填值；snowflake 不实现 write_back。

## 5. Restore 落地（原"Rollback 触发流程与 UI"）

**最新设计（2026-11-30 用户定稿）**：Restore 不是独立系统层命令，也不是独立 task 类型——它是**业务层预填标签**。系统层只有一个通用执行单位 Deliver；恢复 = 一次 Deliver，只是「输入产物」不是 DAG 产物，而是某次 deliver dry-run 拍的 backup blob。

已就绪的地基：
- backup 在 deliver dry-run 阶段自动拍 before-image（内容寻址 blob）。
- ADR-032 `backup` 表（`parquet_hash` / `task_run_id` / `target_table` / `created_at`）已实施（migration 0006，2026-12-01）。

落地状态（2026-12-01）：
1. ✅ 系统层：Deliver 的输入产物源除 DAG 产物外，能引用一个 backup blob（`DataSetRef::Backup` 变体 + dry_run/execute 放行，commit `473b669` 之前已就绪）。
2. ✅ 数据层：实施 `backup` 表（ADR-032 决策二；migration 0006 落地）。
3. ⏳ 前端：一个选 backup 的列表入口（时间 / 来源 task_run / 目标表），选中即当 Deliver 输入；restore 作为预填该选择的业务标签快捷方式（推荐写策略 `UpsertAndDeleteNotListed`）。

不做：不建 `data.restore` 命令、不建 RestoreTask 实体、不建 task 类型标记、不做派生血缘入口。

启用条件：写回链路在真实客户环境跑过一次之后。

## 6. sqlite upsert / delete 策略的角色定位

`sqlite/write_back.rs` 只实现 `UpdateListed` / `InsertListed`，其余 6 个策略返回 `InvalidRequest` stub。

为什么不能随便补：sqlite 目标的角色未拍板——如果只是本地工作区，永久 stub 是对的；如果用户真的会从 sqlite 做回写（导出到本地 sqlite 再分发），6 个 stub 都要补。这是产品决策，不是代码补全。

## 7. 类型映射抽共享

postgres / sqlite / snowflake 三个 encode.rs 各自维护 ADR-015 类型映射。decode 路径无法统一（driver 类型不同：`PgRow` / `SqliteRow` / HTTP JSON），只有"类型集合是否支持"这种元数据可集中到 `ledger-core`。抽错粒度会引入跨 crate 共享耦合。

启用条件：新增 ADR-015 类型时（如 Decimal 扩展）。

## 8. Declarative SQL transform channel（未立项）

跨 row 聚合场景的声明式 SQL transform 通道，与 write-back 无关的独立 milestone。未立项，待排期。

## 9. Deliver pending 撤销通道（R13-P2-01）

finalize_execute 崩溃在 `delete_pending` 之前时，`deliver-pending/<extraction_id>.json` 残留，delete/prune 守卫会永久拒绝该 batch（无 revoke/cancel 通道）。未上线系统可手工删文件，属已知遗留。启用条件：出现真实卡死案例或进入外测。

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
