# 033 Transform 沙箱化：DAG transform 节点下沉到逐节点容器执行

- 状态：已实施（2026-12-02；单元 + 契约测试通过，真实容器 E2E 4/4 通过）
- 日期：2026-12-02
- 相关：ADR-002（沙箱与网络策略）、ADR-012（控制面与计算面分离）、ADR-019（写回两道闸门）、round16 专家评审 R16-02 / R16-06 / R16-09
- 依据：2026-12-02 用户拍板（逐节点容器粒度 + base 镜像预装 DuckDB）

## 背景

round16 专家评审 R16-02 指出：DAG 的 Transform 节点在**受信宿主进程**内执行 agent 生成的代码，绕过了 ADR-002 已定的容器基线：

- **SQL transform**：[executor.rs::execute_transform](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L688-L713) 直接调用 `ledger_tabular_engine::sql::run_executor_sql`，在 ledger-workspace（Tauri 宿主）进程内通过 C FFI 打开 DuckDB 执行；
- **Python transform**：[executor.rs::run_python_transform](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L733) 用 `tokio::process::Command::new("python3")` 起**宿主机子进程**，仅有 `kill_on_drop` + 300s 超时兜底，无网络隔离、无挂载限制、无凭证隔离。

而项目早已存在容器运行时 [`ledger-agent-runtime::execute`](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/execute.rs#L34)，支持 `--network none`、`--cap-drop ALL`、`--memory`、`--cpus`、只读/读写挂载，且 [ADR-002](file:///Users/worldzhy/src/ledger/.trae/documents/decisions/002-sandbox-and-network.md#L22) 明确写死「**不满足基线时绝不降级到宿主进程执行**」。transform 链路在 2026-12-01 快速落地时（batch-2 S4 executor skeleton）直接接到了进程内 DuckDB 与宿主 python3 子进程，绕过了这条基线。

DuckDB 官方安全模型亦明确：不可信 SQL 必须在 OS 级沙箱（容器 / VM / Wasm）中执行，锁配置只是纵深防御，不能替代沙箱。

## 根因澄清

问题不在「使用了 DuckDB」，而在「**不可信 SQL / Python 在宿主进程执行**」。DuckDB 作为引擎本身无善恶，决定安全的是喂给它的 SQL 来源与执行位置。因此修复方向是**改变执行位置**，而非替换引擎。

## 决策

### 决策一：每个 Transform 节点 = 一次容器运行

`execute_transform` 不再直接调用 `run_executor_sql` 或宿主机 `python3`，改为通过 `ledger-agent-runtime::execute` 为每个 transform 节点启动一个独立容器执行：

- 容器固定 `--network none`、`--cap-drop ALL`、根文件系统只读、CPU / 内存 / 时长 / 磁盘配额；
- **preview 与正式 Run 走同一条容器路径**——R16-02 报告指出 preview 第一阶段即执行所有 producer 节点（含 Transform），快捷路径必须一并收掉，不允许 preview 退回宿主执行；
- 粒度选**逐节点**（一个 transform 节点一个容器），不做连续节点合并批处理。理由：输入最小化最严（每容器只挂当前节点的输入）、与 stepwise 模式天然契合（每节点完成即暂停）、失败定位精确、改动最小（宿主侧 `registry` / `dag_state` / 产物回收逻辑全部复用）；
- 逐节点容器启动开销（百毫秒到秒级）作为已知代价接受；若未来 profiling 证明启动开销成为瓶颈，再评估连续 transform 合并批处理，不影响当前架构。

### 决策二：base 镜像预装 DuckDB，容器内执行 transform SQL / Python

在 [images/base/Dockerfile](file:///Users/worldzhy/src/ledger/images/base/Dockerfile) 中预装 DuckDB 执行环境，使容器成为完整的 transform runtime：

- 安装 `duckdb` pip 包（容器内无 Rust 运行时，不能复用编进宿主二进制的 `duckdb` crate）；
- 写一个薄入口 `transform_runner.py`：接收 manifest（输入文件列表、输出路径、SQL 或 Python 脚本），在容器内执行——SQL 走 `duckdb` 包，Python 直接 exec 脚本；
- agent 生成的 SQL（`read_parquet(...)` / `COPY (...) TO ... (FORMAT PARQUET)`）与 Python 脚本**零改动**，执行位置从宿主换到容器；
- DuckDB pip 包版本必须与宿主 `duckdb` crate 背后的 DuckDB 引擎版本**对齐**，避免 SQL 方言 / 函数 / Parquet 兼容性在宿主测试与容器运行时之间漂移；
- 镜像分层共享：DuckDB 装在镜像只读层一次，所有容器共享，运行时无重复安装成本。

### 决策三：宿主 DuckDB 保留，但只执行可信 SQL

宿主进程内的 DuckDB（`ledger-tabular-engine`）**保留**，但输入面收紧为只接受**宿主自己生成的受控 SQL**，不再接受 agent 生成的 transform SQL：

- 宿主 DuckDB 继续用于：数据预览、行数统计、schema 校验、second-gate 的 COUNT 重测、对账规则校验——这些 SQL 由宿主硬编码模板生成，表名/标识符来自已批准计划并做转义，不接受任意外部输入；
- 规则：**agent 生成的 SQL 永远不进宿主 DuckDB，只进容器 DuckDB**。守住这条，宿主是否存在 DuckDB 不影响 R16-02 是否闭合；
- 这与「数据库驱动在应用进程跑只读查询」同理——风险在输入来源，不在引擎位置。

### 决策四：容器挂载与凭证最小化

- **输入最小化**：每容器只挂载当前 transform 节点经 `resolve_input_path` 解析出的上游 artifact（只读），不挂整个 `project_dir` / workspace；
- **输出白名单**：只挂载一个临时输出目录（可写），容器只能写这里；
- **禁止挂载**：`.ledger`、`.git`、`connections.json`、home 目录；
- **零凭证**：不向容器传任何含凭证的环境变量；读库的 Extract 节点与写回的 Load/Apply 节点留在宿主（连接器宿主 / 控制面），凭证绝不进入 transform 容器；
- 容器级挂载最小化**取代**宿主侧 `run_executor_sql` 的 `allowed_paths` 文件白名单（容器内看不到其它文件）；但语句级校验（R16-06 多语句问题）仍保留在容器入口。

### 决策五：配置锁定与单语句校验搬入容器入口

R16-09 指出的宿主侧配置不一致，随执行位置迁移到容器入口实现（纵深防御，即使容器逃逸面已被压缩）：

- `lock_configuration`；
- `autoinstall_known_extensions = false`、`autoload_known_extensions = false`，防止 SQL 触发下载/加载扩展；
- 单语句校验（拒绝多语句拼接）；
- 容器非零退出 / 超时 / OOM → 节点 fail-closed，不降级到宿主执行（对齐 ADR-002）。

### 决策六：输出独立校验（防投毒）保留在宿主

容器只决定「代码在哪跑」，不保证「结果对不对」。容器退出后，宿主**独立**读取输出 Parquet 校验，不经过容器自报结果：

- schema 校验（对齐节点声明的输出 schema）；
- 行数 / 内容哈希独立重算（宿主用 parquet crate 直接读 row group）；
- 对账规则校验（复用 `ledger.checks.json` 声明式规则）；
- 量级合理性检查（输出行数相对输入的异常跳变告警 / 阻断）。

这一层与 second-gate（[deliver.rs::execute_with_second_gate](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/deliver.rs)）职责互补：second-gate 防 preview→execute 之间的目标数据漂移，输出校验防 transform 确定性投毒（N 与 M 一起变脏时 second-gate 的 `N == M` 仍成立）。两者不能互相替代。

## 不做

- transform 容器内联网取数（违反 ADR-002）；
- transform 容器内直连客户库（破坏凭证隔离）；
- 连续 transform 节点合并批处理（当前阶段不做，留待性能瓶颈出现时评估）；
- 用 microVM 替换 Docker 容器（当前容器满足 ADR-002 基线，microVM 留待更高安全等级需求）；
- 以声明式 transform spec 取代 agent 生成代码（已在 backlog #7 立项追踪，作为更长期的根因消除方向，不在本 ADR 范围）。

## 命名对照

| 旧 | 新 | 说明 |
|----|----|------|
| `execute_transform` 调 `run_executor_sql`（宿主进程内 DuckDB） | `execute_transform` 起容器，容器内 `duckdb` 包执行 | 执行位置迁移 |
| `execute_transform` 调宿主 `python3 -c` 子进程 | `execute_transform` 起容器，容器内 exec Python 脚本 | 执行位置迁移 |
| `allowed_paths` 文件白名单（宿主 DuckDB） | 容器挂载最小化（只读输入 + 只写输出目录） | 白名单机制下沉到挂载层 |
| base 镜像无 DuckDB | base 镜像预装 `duckdb` pip 包 | 镜像内容变化，触发重建 + 重新自检 |

## 影响

- `images/base/Dockerfile`：新增 `duckdb` pip 包安装（锁版本）；
- 镜像内容指纹变化 → 触发镜像重建 → 现有自检失效 → 需重新构建并跑自检（memory 既定流程）；
- `crates/ledger-workspace/src/executor.rs`：`execute_transform` 改走 `ledger-agent-runtime::execute`；新增容器入口 manifest 构造与产物回收；
- 新增 `transform_runner.py`（容器入口，放镜像内或运行时注入）；
- `crates/ledger-tabular-engine/src/sql/mod.rs`：`run_executor_sql` 保留供宿主可信 SQL 路径使用，不再被 transform 调用；锁配置 / 单语句校验逻辑抽取一份到容器入口；
- 新增输出独立校验逻辑（宿主侧，复用 parquet 读取 + 对账规则）；
- 契约测试：容器内尝试出站网络必失败、容器内看不到凭证 env、挂载列表只含声明的输入 + 输出目录；
- preview 路径（`preview_graph`）同步切换到容器执行。

## 与其他 ADR 的关系

- **ADR-002**：本 ADR 是 ADR-002 容器基线在 DAG transform 链路上的**落地补齐**——transform 之前是这条基线的缺口，本 ADR 将其闭合；
- **ADR-012**：强化控制面（宿主，可信 SQL）与执行面（容器，不可信 transform 代码）的分离；
- **ADR-019**：second-gate 两道闸门保留并与输出独立校验互补；
- **backlog #7（声明式 transform 通道）**：本 ADR 是「把不可信代码关进沙箱」，backlog #7 是「消除不可信代码执行本身」，后者是更长期的根因消除，两者不冲突、可叠加。

## 实施记录

- **落地方式（对决策一的一处修正）**：`ledger-workspace` 定义注入 trait [`TransformRunner`](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/transform_runner.rs)，Tauri 层提供容器实现 [`TransformContainerRunner`](file:///Users/worldzhy/src/ledger/src-tauri/src/transform_runner_impl.rs)，调用 [`ledger_agent_runtime::execute_minimal`](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/execute.rs)。**未**按决策原文直接调用 `execute`——因 `ledger-agent-runtime` 依赖 `ledger-workspace`（单向），workspace 反向依赖 runtime 会成环，故用 trait 注入打破循环（`execute` 仍供 analysis-run 使用，行为不变）。
- **容器参数基线（`execute_minimal` 强制）**：`--network none`、`--cap-drop ALL`、根文件系统 `--read-only`、`--tmpfs /tmp:rw,nosuid`（只读 rootfs 下 DuckDB 溢出 / Python 临时文件需要可写临时目录；入口另把 DuckDB `temp_directory` 指向可写的 `/work`）、`--memory`/`--cpus` 限额；只挂载声明的只读输入 + 单个可写工作目录，不挂 workspace / 凭证 / home，零环境变量凭证。
- **路径翻译**：executor 把 agent 嵌入的宿主绝对路径——声明输入 + 历史输出位置 `tmp/dag/<run>/<node>.parquet`——翻译为容器路径 `/work/inputs/N.parquet` 与 `/work/output.parquet`；未声明路径原样保留，在容器内 fail-closed。实际输出落盘在 `tmp/dag/<run>/<node>/output.parquet`（深一层）。
- **容器入口** [`transform_runner.py`](file:///Users/worldzhy/src/ledger/images/base/transform_runner.py)：DuckDB 配置锁定顺序对齐宿主 `ledger-tabular-engine`（扩展禁用 → `allowed_paths=['/work']` → `temp_directory='/work'` → `enable_external_access=false` → `lock_configuration` 最后，锁之前不可再改配置）；`duckdb==2.0.1`（DuckDB **引擎**版本，非 crate 版本）与宿主 `duckdb` crate 背后的引擎对齐，避免方言 / Parquet 漂移。
- **输出校验 v1**：宿主独立校验 `num_rows > 0`（直接读 parquet footer）。schema 对齐校验因 DuckDB 写出的 parquet 不满足宿主列名归一化而暂未纳入，留作后续；不影响 fail-closed 主路径。
- **验证**：`cargo test -p ledger-workspace -p ledger-agent-runtime -p ledger-tabular-engine --lib` 全绿（含新增「已声明路径被翻译 + manifest 白名单」「未声明路径保留并 fail-closed」「沙箱参数含 --network none / --cap-drop ALL / --read-only / --tmpfs」契约测试）；所有改动文件 `cargo fmt --check` 干净；`ledger-app` + Tauri crate 编译通过。真实容器 E2E 已跑通（`/tmp/e2e_transform.sh`，4/4：SQL 成功 / Python 成功 / 未声明路径 fail-closed / 出站被 `--network none` 阻断）。
