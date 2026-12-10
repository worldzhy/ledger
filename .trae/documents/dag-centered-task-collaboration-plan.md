# 以候选 DAG 为中心的任务协作设计

## Context

当前任务会话只提供 `dataset.transform` 作为探索期转换入口，候选 DAG 没有写入工具，导致模型反复执行临时转换，而没有围绕最终交付物设计 Extract → Transform → Load 节点。`Transform local dataset` 后出现的 `(no text output)` 来自空 assistant 消息的占位文案，并非转换没有产生数据集。

目标是把任务协作改为：Agent 与用户持续讨论并修改同一份候选 DAG，中间 SQL/Python 脚本直接属于 Transform 节点；用户确认候选图后再定稿并走现有 DAG 运行链路。非任务会话的临时转换保持可用。不区分首轮，不新增逐次转换审批或新的状态机。

## 严格评审结论

评审锚点：`dev@4215281`，2026-12-10 CST，plan scope。`src/features/conversation/conversation-view.tsx`、`message-list.tsx` 和中英文 i18n 文件存在未提交修改，因此前端相关结论为 provisional，实施时必须保留这些在途改动。

原方案评审结果为**不通过**，已据此修订：

| 主张 | 判定 | 修订 |
| --- | --- | --- |
| `task.dag` 与 `load_stored` 可复用于候选图存储和展示 | 成立 | 保持，不新增候选图表 |
| 仅使用 description revision 即可安全完整换图 | 不成立：同描述的两次写会丢更新 | 增加 DAG 哈希 CAS |
| finalize 先比较 stored graph 再 confirm 即可防止偷换图 | 不成立：比较与确认之间存在 TOCTOU | 确认事务原子绑定 expected DAG 哈希 |
| 现有活动运行保护足以防止运行期间混图 | 不成立：run 创建与图加载之间存在竞态 | 创建 run 时校验预期 DAG 哈希，可恢复运行期间禁止换图 |
| 所有 importedFile 都按 `/work/inputs/<index>.parquet` 读取 | 不成立：CSV 保留原文件及文件名 | SQL 按 Parquet/CSV 分别使用稳定路径与读取函数 |
| `script.write → PythonScript.scriptHash` 可复用 | 成立 | 补充容器输入/输出环境变量契约 |
| 仅过滤 `dataset.transform` 就等于只能围绕 DAG 行动 | 部分成立：`compute.run` 可直接执行转换旁路 | 任务会话同步过滤并拒绝 `compute.run` |
| 不区分首轮、不新增逐次转换审批 | 成立 | 保持不变 |
| 隐藏空 assistant 占位可消除 `(no text output)` | 成立，但 UI 为 provisional | 保留结构化工具结果，补前端测试 |

复核覆盖候选图写入/确认、run 创建与续跑、SQL/Python 容器契约、任务工具隔离、UI 刷新及脚本展示；未执行真实容器，容器结论必须在 E2E 中验收。

## 实施方案

### 1. 用 DAG 哈希保证候选图协作一致

- 定义共享的 DAG 哈希：对当前存储的 DAG JSON 计算 SHA-256；无图为 null。哈希只作为并发令牌，不新增数据库列。
- 在 `crates/ledger-db/src/task.rs` 增加事务化 `update_dag`：参数包含 `expectedDescriptionRevision + expectedDagHash`，从会话绑定任务完整替换 `task.dag`，保持 `exploring`。实际换图时清空 `dag_description_revision`；相同图 no-op；归档任务、陈旧描述或陈旧 DAG 哈希拒绝写入。
- 更新与确认都在数据库条件写入中绑定旧图，禁止“预读相等、随后写入”的非原子实现。
- 抽取并复用换图保护：不同图存在 running、awaiting_confirmation、failed 等可恢复运行时禁止覆盖，同图确认不受影响；若存在 exploring dry run，也纳入保护。
- 在 `crates/ledger-workspace/src/dag.rs` 增加候选图保存函数，复用 `TaskGraph::validate`、Load 校验及 imported-file 哈希校验。继续通过 `load_stored` 向现有图面板提供候选图。

### 2. 将确认和运行绑定到用户所见图版本

- 在 DAG 图 DTO 和任务提示上下文中暴露当前 `dagHash`；`task.update_dag` 成功结果也返回新哈希。
- `ledger_workspace::task::confirm_dag` 与底层 DB 确认同时接受 expected DAG 哈希。UI 的“确认 DAG”携带当前已展示图的哈希；若 Agent 已换成另一版图，确认返回冲突而不是确认用户未看到的图。
- `task.finalize` 参数收窄为 `expectedDescriptionRevision + expectedDagHash`，不再接收一张新图；它只确认当前已保存候选图，并与 UI 复用同一确认函数。无候选图时提示先调用 `task.update_dag`。
- `task_run_start` 把刚加载图的哈希传入 runnable-run 创建事务，创建时校验任务当前图仍具有相同哈希。结合可恢复运行期间的换图保护，保证 full/stepwise 续跑不会混用不同图；不扩大到底层 restore 模板的既有直接 finalize 流程。

### 3. 新增 DAG 草案工具并约束任务工具面

- 在 `crates/ledger-agent-tools/src/tools/task.rs` 增加自动审批的 `task.update_dag`，参数为完整 `TaskGraph + expectedDescriptionRevision + expectedDagHash`，通过 `schemars` 暴露完整节点契约；返回任务、节点数、边数和新 DAG 哈希。
- 在 `crates/ledger-agent-tools/src/tools/mod.rs` 注册工具及 wire name，并补充中英文工具标签。
- 在 `crates/ledger-agent-runtime/src/conversation/mod.rs` 中，凡是绑定任务的会话都持续从模型 schema 移除 `dataset.transform` 和 `compute.run`，并在 `run_tool_call` 参数解析/审批前拒绝这些调用；非任务会话不变。不新增审批，不修改现有 `script.write` 规则。
- 在 `conversation/prompt.rs` 的中英文提示中注入当前候选 DAG JSON 和哈希，要求 Agent 根据用户反馈持续完整更新节点和边，先对齐链路及转换脚本，用户确认后才 `task.finalize`。删除“直接执行一次最终 SQL”和“finalize 前先临时 dry-run”的矛盾提示。

### 4. 明确可重放节点脚本契约

- importedFile 在任务内写成 Extract.connector：`kind=importedFile + importedFileId + sha256`；`output.datasetRef` 为 null 或相同 DatasetRef。Transform 通过 edge 消费上游，不预绑尚未产生的输出。
- SQL 必须是单条 `COPY (只读 SELECT) TO '/work/output.parquet' (FORMAT PARQUET)`。Parquet 输入按入边/声明顺序使用 `read_parquet('/work/inputs/<index>.parquet')`；CSV 输入使用 `read_csv('/work/inputs/<index>/<原文件名>')`，不得把原始 CSV 当成 Parquet。其他格式若现有 runner 无 SQL 读取支持，使用 Python，不臆造路径。
- Python 继续通过 `script.write` 得到 `PythonScript.scriptHash`，提示中写明容器提供的 `LEDGER_INPUT_PATHS` 与 `LEDGER_OUTPUT_PATH`；脚本不得假设项目依赖或网络可用。

### 5. 修正界面反馈与脚本新鲜度

- 在 `src/features/conversation/use-conversation.ts` 将 `task.update_dag` 成功纳入现有 `onTasksChanged` 刷新，失败/冲突不刷新为成功。
- 候选图更新后，按 taskId/nodeId 失效当前已打开的 declared-script 选择，避免同节点 SQL/Python 从 A 改为 B 后仍展示旧源码。
- 在 `src/features/conversation/message-list.tsx` 中，空 assistant 且包含工具调用时不再渲染 `(no text output)`；工具卡继续显示现有 rowCount、columns、artifact 等结构化结果。
- 保留并基于当前工作区已有的前端/i18n 修改实施，不覆盖在途工作。

## 验证

- Rust 单元/集成测试：同描述两个写者只有一个成功；同图 no-op；陈旧描述/DAG 哈希、归档及可恢复运行保护；UI 展示 A 后写入 B 的确认必须冲突；run 加载 A 后换图 B 的创建必须失败；full/stepwise 不混图。
- 工具与提示词测试：完整 schema；finalize 不带新图且与 UI 确认一致；后续每一轮任务会话都过滤并硬拒绝 `dataset.transform`/`compute.run`；连续 `task.update_dag` 不新增审批；非任务会话工具保持不变。
- 脚本执行测试：imported CSV Extract → `read_csv` SQL Transform → 非空 Parquet TransformResult；Parquet 输入、Python 环境变量、脚本刷新及哈希校验分别覆盖。
- 前端测试：新工具成功刷新、失败不刷新；旧图确认冲突；同节点脚本更新后展示新源码；空 assistant 工具消息不显示占位。现有 mock 掉 DagPanel 的测试不能替代集成确认测试。
- 运行相关 crate 测试、Rust fmt/check，以及前端 test、types:check、fmt:check。
- 用真实模型新建 exploring 任务并引用 `example01-billing-accounts.csv`：Agent 应通过 `task.update_dag` 产出 Extract → Transform 候选图和手机号标准化 SQL；用户提出修改后更新同一候选图，全程无 `dataset.transform`/`compute.run`。确认后以真实容器分别验证 full 与 stepwise，检查手机号格式、行数和输出数据集。