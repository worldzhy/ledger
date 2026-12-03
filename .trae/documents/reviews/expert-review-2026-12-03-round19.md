# Expert Review Round 19 — 命名规范自身的闭合性与可执行性

- **Round**: 19（前一轮 [expert-review-2026-12-02-round18.md](expert-review-2026-12-02-round18.md)）
- **Scope**: `plan` — 审查当前命名规范，不扩审整个工作区
- **规范载体**: `/Users/worldzhy/src/worldzhy-knowledge/memory/projects/-Users-worldzhy-src-ledger--p2-a8af98d8514124396286/project_memory.md:113-130`
- **性质**: 只读评审；不修改业务代码、不执行重命名、不改 backlog

## §1 锚点

| 字段 | 值 |
|---|---|
| 分支 | `dev`（非 main） |
| HEAD | `8055ab1` |
| 评审开始时工作树 | clean；`git status --short` 无输出 |
| 评审开始 | 2026-12-03 00:00:43 CST |
| 评审结束 | 2026-12-03 00:09:46 CST |
| 并行会话 / 在途改动 | 评审范围内未发现；规范记忆文件在评审前已定稿 |

锚点命令：`git branch --show-current && git rev-parse --short HEAD && git status --short && date '+%Y-%m-%d %H:%M:%S %Z'`。

## §2 范围、主张清单与方法

**审查范围**：规范 L113-L130，以及验证其主张所需的 ADR-014、IPC/事件/工具示例、持久化聚合、进程入口、前端适配层与模块布局。

**明确排除**：全量命令逐条改名映射、运行时行为、安全漏洞、前端视觉、`ledger-website`、第三方依赖内部实现。未运行构建或测试，因为本次判据是规范自洽性与边界覆盖，不是代码行为正确性。

| ID | 规范主张 | 依赖证据 | 判定 |
|---|---|---|---|
| C1 | 命名面由跨边界消费推导，当前分类闭合 | 规范 L113、L116-L127；进程入口反例 | **不成立**：遗漏应用自定义的 OS/进程入口契约，见 R19-03 |
| C2 | 聚合根所有权 + CRUD 判据可稳定决定归属 | 规范 L114-L115、L129；ADR-014 L11-L20；Run/Extraction/Diff record | **证据不足**：没有聚合到域的完整所有权表；`app` 还是聚合根规则的显式例外，见 R19-02 |
| C3 | 资源域与能力命名空间闭合，且同一面不混轴 | 规范 L115、L119、L130 | **不成立**：工具面同时允许两轴，却又禁止同面混轴，见 R19-01 |
| C4 | 各面格式规则彼此一致且可执行 | 规范 L116-L124；`src-tauri/src/*.rs` | **部分成立**：IPC/工具/序列化格式清楚；模块「同层不混轴」不可操作，见 R19-06 |
| C5 | 派生面只由真源生成或消费，无需独立治理 | 规范 L125；`src/lib/api.ts:83-99` | **部分成立**：生成物判断成立，手写 API adapter 被误归为生成派生物，见 R19-05 |
| C6 | 外部协议与历史文档豁免、ErrorCode 附着于实际边界面 | 规范 L126-L127 | **成立**：避免了外部标准词内部化和快照改写 |
| C7 | 唯一真源 + 消费者清单 + 契约测试可让非法命名 CI 红 | 规范 L128；IPC 反例 `conversation_run_model_infer` / `model_run_infer` | **证据不足**：机制原则上可行，但缺少所有权感知的精确映射注册表，见 R19-04 |
| C8 | 当前 R18 工具改名符合命名空间规则 | 规范 L130 与 L115 | **不成立**：`data.query` 与 `compute.run` 等同面并存直接触发 C3 矛盾 |

**方法**：主会话逐条 Read/Grep 取证；一路无共享推理过程的独立代理专门反驳候选 P1。该代理与主会话使用同一基础模型，属于**部分独立**复核。反驳结果：R19-01/R19-02/R19-03 保留；「契约测试原则上不能强制语义归属」被推翻并降为 R19-04 P2。

## §3 结论摘要与评分

| 维度 | 评分（1–5） | 结论 |
|---|---|---|
| 架构分类 | 3/5 | 从边界演绎面的方向正确，但 OS/进程入口未闭合 |
| 领域模型 | 2/5 | 资源域、聚合根、系统兜底空间和能力通道尚未分成一致模型 |
| 契约规则 | 2/5 | 工具面存在直接自相矛盾，不能据此批量改名 |
| 测试与门禁 | 2/5 | 前缀词表可测试，语义归属测试所需注册表未定义 |
| 治理与派生物 | 3/5 | 外部协议豁免、ADR 不可变、生成物防漂移方向正确；adapter 分类需修正 |

**总评**：这是一份方向正确、但尚未达到「闭合且可机械执行」的草案。批 2a 的孤儿 prompt 删除不受这些结论影响；IPC 与工具的批量改名应先关闭 R19-01、R19-02、R19-03，否则会把规范内部的歧义扩散到 wire 契约。

## §4 P0

无。本评审对象为命名规范，不涉及生产数据、凭证或权限边界。

## §5 P1

### R19-01　工具面同时允许资源轴与能力轴，却又禁止同面混轴

- **Severity**: P1（核心命名规则自相矛盾）
- **暴露面**: plan/docs；若执行将扩散到模型 wire 契约与 policy grant
- **可达性**: 所有维护模型工具命名的调用方；非安全可达性
- **证据级别**: static + 独立反驳保留

**证据**：

- 规范 L115：模型工具首段可取资源域或能力命名空间，同时规定「禁止在同一面混用资源轴与能力轴」。
- 规范 L119：所有模型工具属于同一个「模型工具面」。
- 规范 L130：`data.query` 使用资源轴，`compute.run` / `http.fetch` / `mcp.call` 使用能力轴。

这些条款不能同时成立。「当前 R18 执行决定不是永久规范」不能消除矛盾，因为永久规范声称可以约束当前决定，而当前决定恰好违反它。

**修复方向**：二选一，不要保留双重要求：

1. 明确模型工具面允许两种命名轴，为每个工具记录 `axis = resource | capability`，删除「同面不混轴」；或
2. 把模型工具面拆成资源工具与能力工具两个子面，各自使用闭合词集。

### R19-02　聚合根所有权表不闭合，CRUD 判据不能独立承担机械归属

- **Severity**: P1（规范的核心归属算法缺少必要输入）
- **暴露面**: plan/docs；影响 IPC、事件、schema 与模块的统一归属
- **可达性**: 所有需要新增或改名边界符号的维护者
- **证据级别**: static + 独立反驳保留

**证据**：

- 规范 L114 将域定义为聚合根所有者，并把无单一属主视图归入 `app`；L115 又称资源域由聚合根定义。`app` 因而不是资源域规则内的普通成员，而是未声明的系统兜底命名空间。
- [ADR-014](../decisions/014-events-aggregates-and-records.md) L11-L20 明确 `RunRecord`、`Extraction`、`Diff` 是三个独立聚合，无共同父类型、生命周期不同。
- 代码中对应实体分别存在于 `crates/ledger-types/src/types.rs:251-294`、`crates/ledger-types/src/data/types/extraction.rs:37-45`、`crates/ledger-types/src/data/types/diff.rs:71-79`。
- 当前规范没有说明这些独立聚合分别归 `task_run`、`data`、`analysis`，还是应成为新域。现有 `data_extract` / `data_diff` 只是既有选择，不能反向证明归属算法闭合。

**反驳轮收窄**：`trace_graph` 不能单独证明归属歧义，因为规范 L129 已显式把它归 `app`；真正缺陷是独立聚合与投影缺少完整所有权映射，而不是这一条命令没有答案。

**修复方向**：增加机器可读的「聚合/投影 → 命名空间」所有权表，并分别定义：

- 状态变更命令：归被提交状态转换的主聚合；
- 查询与组合投影：归投影契约所有者，不能仅按返回类型猜测；
- 无资源属主的系统入口：使用显式 system 命名空间，不伪装成聚合根资源域。

### R19-03　边界分类遗漏应用自定义的 OS / 进程入口契约

- **Severity**: P1（「由边界推导且闭合」主张存在直接反例）
- **暴露面**: source + artifact + OS integration
- **可达性**: OS、OAuth provider、父进程、打包/测试环境
- **证据级别**: static + 独立反驳保留

**证据**：

- `src-tauri/tauri.conf.json:36-40` 注册应用自定义 deep-link scheme `ledger`；`src-tauri/src/oauth.rs:29` 定义 callback path `oauth/callback`。
- `src-tauri/src/oauth.rs:40-46` 定义 keychain keys，并明确注释「Stable across releases — changing these orphans previously stored tokens」。
- `crates/ledger-tabular-client/src/lib.rs:170-177` 消费 `LEDGER_QUERY_BIN`；`crates/ledger-connector-client/src/lib.rs:373-382` 消费 `LEDGER_CONNECTOR_HOST_BIN`。

这些名字跨越 OS/provider/父进程边界，但不是 companion wire 命令、工作区文件、持久化记录或 Rust 公开符号。它们也不是 OAuth/Tauri/OS 的标准词汇，不能用「外部协议豁免」覆盖。

**修复方向**：增加「进程与 OS 集成面」，至少覆盖 deep-link、环境变量、keychain service/account、externalBin 名称与 CLI 入口；或者把它显式拆为多个子面。豁免只适用于外部标准词，不适用于应用自定义契约。

## §6 P2

### R19-04　语义归属门禁缺少所有权感知的精确注册表

- **Severity**: P2（门禁定义不充分；反驳后由候选 P1 降级）
- **证据**: 规范 L128 只规定「唯一真源 + 消费者清单 + 契约测试」。`conversation_run_model_infer` 与 `model_run_infer` 都能满足 IPC 语法和资源域 allowlist，前缀测试无法区分二者。
- **反驳结论**: 契约测试并非原则上不能检查语义归属；它可以断言精确 command-to-domain 映射。因此不能说该机制无效，只能说当前规范未要求必要的数据与测试。
- **修复方向**: 注册表每项至少记录 `name / surface / axis / owner / consumers`；契约测试断言精确映射，而不只检查首段属于词表。

### R19-05　手写 API adapter 被误归为生成派生物

- **Severity**: P2（执行时可能错误地禁止手改或漏掉评审面）
- **证据**: `src/lib/api.ts:83-99` 是手写的 thin aliases 与类型窄化层，包含 `same<T>` 和逐命令映射；文件没有 generated 标记。它消费生成的 bindings，但自身不是生成物。
- **修复方向**: 派生面只列 `bindings.ts`、`src/lib/generated/*`、`schemas/*` 与快照；`api.ts` 改列「手写适配消费者」，命名从 IPC 词表派生，但由 TypeScript 编译与针对性评审保证。

### R19-06　「同层不混轴」与模块布局现实冲突，且不可机械判定

- **Severity**: P2（过度约束 / 不可执行规则）
- **证据**: 规范 L124 同时允许领域模块与机制模块，却又禁止同层混轴。`src-tauri/src/` 同层实际存在领域模块 `oauth.rs`、`conversation.rs`、`model.rs`，也存在机制模块 `bindings.rs`、`runtime.rs`、`error.rs`。
- **修复方向**: 把约束限定到「同一组领域子模块」或「一个明确声明分类轴的目录」；crate 根的机制文件应显式排除。若无法给出机器可判定的「同层」定义，就不要把它写成 CI 可强制规则。

## §7 误报剔除与降级

| 候选结论 | 处理 | 理由 |
|---|---|---|
| 契约测试原则上无法强制语义归属 | **撤回强结论，降为 R19-04** | 精确映射注册表 + 契约测试可以强制；当前只是未定义 |
| `trace_graph` 单独证明所有权算法失效 | **撤回该证据** | 规范已显式归 `app`；保留更基础的独立聚合未映射问题 |
| `agent://event` 必然命名错误 | **不记 finding** | `AgentEvent` 以 `session_id` 为边界，事件种类均围绕会话 turn/message/approval/tool；改为 `conversation://event` 是可选设计，不是已证明缺陷 |

## §8 已核验通过的规范不变量

- **从边界而非文件类型识别漂移**：成立。prompt、event listener、policy grant 都是独立消费者，不能只审 Rust 类型。
- **生成物不作为独立真源**：对 `bindings.ts`、`src/lib/generated/*`、`schemas/*` 成立；`api.ts` 例外已单列。
- **外部协议保留标准词**：成立，但应用自定义的 OS/provider 契约不能借此外溢，见 R19-03。
- **ADR 与评审报告不可变**：成立，符合既有快照治理方式。
- **局部/私有符号不机械添加域前缀**：成立，避免把边界命名规则过度应用到局部实现。
- **prompt 与工具 registry 必须一致**：方向成立；现有孤儿 `task_create` 正说明该消费者不能被漏掉。

## §9 覆盖率清单

**已审**：

- 规范 L113-L130 全部条款；
- IPC、事件、模型工具与 companion 的分类和格式规则；
- ADR-014 的独立聚合定义及对应 record 类型；
- deep-link、keychain、companion binary 环境变量等进程入口反例；
- 前端 `api.ts` 适配层；
- `src-tauri/src` 同层模块布局。

**未审**：

- 全量 IPC 命令映射是否逐条正确；
- 全量 schema 字段、磁盘路径、crate 公开 API 是否合规；
- 工具改名的业务语义是否最佳；
- 运行时行为、构建、测试与安全问题；
- `ledger-website` 和第三方依赖。

## §10 修复优先级

1. **先关闭 R19-01**：确定工具面到底允许双轴，还是拆成两个子面；未决前暂停工具批量改名。
2. **关闭 R19-02**：建立聚合/投影所有权表，并声明 `app` 的真实分类；未决前暂停 IPC 批量改名。
3. **关闭 R19-03**：补进程与 OS 集成面，使命名面真正由边界闭合。
4. 随后补 R19-04 的精确注册表与契约测试，再处理 R19-05/R19-06 的分类和措辞。
5. 批 2a 的孤儿 prompt 删除是独立行为修正，可单独评审执行，不依赖上述命名决策。

## §11 台账指针

本报告的 R19-01 至 R19-06 为 round-19 findings 台账，状态均为 `open`。仓内 `.trae/documents/findings.md` 不存在（评审时 Glob 无匹配），本次未另建重复台账；后续状态通过新评审或 addendum 记录，不改写本快照。
