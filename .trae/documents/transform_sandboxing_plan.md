# Transform 沙箱化实施计划（ADR-033）

> 状态：待批准。本计划是 ADR-033（已定稿）的落地拆解。批准前不修改任何代码。

## Repository Research（调研结论）

1. **循环依赖约束**：`ledger-agent-runtime` 依赖 `ledger-workspace`（[Cargo.toml:11](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/Cargo.toml#L11)），`ledger-agent-tools` 也依赖 `ledger-workspace`（[Cargo.toml:9](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/Cargo.toml#L9)）。因此 `ledger-workspace` **不能**反向依赖这两者，transform 执行器必须通过一个**定义在 `ledger-workspace` 内的注入 trait** 调用容器。ADR-033 中「直接调 `ledger-agent-runtime::execute`」的措辞在实施时修正为注入 trait。

2. **executor 当前无 runner 注入**：[`execute_graph`](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L177-L184) / [`preview_graph`](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L342-L348) / [`execute_transform`](file:///Users/worldzhy/src/ledger/crates/ledger-workspace/src/executor.rs#L664-L669) 签名均无 runner 参数。Tauri 层在 [data.rs:525](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs#L525) 等处直接 `await`，持 `project_dir_lock`，**不在 `spawn_blocking`**。

3. **现有 `execute()` 不满足输入最小化**：[`ledger-agent-runtime::execute`](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/execute.rs#L34-L41) 硬编码挂载整个 `project_dir → /workspace`（rw）+ `.ledger`（ro），workdir 固定 `/workspace`，且会做工作区快照 + 依赖装配 + 产物扫描——为分析运行设计，对 transform 太重且违反「只挂当前节点输入」。但底层 [`container::run`](file:///Users/worldzhy/src/ledger/crates/ledger-agent-runtime/src/container.rs#L27-L34) 接受任意 args，可表达任意 mounts + command。

4. **路径字面量需翻译**：agent 生成的 SQL 含宿主绝对路径（`read_parquet('/host/...')`、`COPY TO '/host/...'`，见 [sql/mod.rs:590-593](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/mod.rs#L590-L593) 与测试 [tests.rs:422-424](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/src/sql/tests.rs#L422-L424)）；Python 脚本通过 `LEDGER_INPUT_PATH` / `LEDGER_OUTPUT_PATH` env 拿宿主路径。进容器前宿主必须把这些精确替换成容器内路径（`/work/inputs/N.parquet`、`/work/output.parquet`）。

5. **镜像/自检状态只在 Tauri 层**：`AppState.self_check` + `self-check.json` + `config.engine`（[src-tauri/src/lib.rs:27](file:///Users/worldzhy/src/ledger/src-tauri/src/lib.rs#L27)、[storage.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/storage.rs)）。现成门禁在 [`ledger-app::RunService::prepare`](file:///Users/worldzhy/src/ledger/crates/ledger-app/src/run.rs#L62-L108)（engine + ensure_image + report_covers 校验 + engine_version），但 `run` 走的是全量 `execute()`。

6. **duckdb 版本对齐**：宿主 `duckdb` crate 锁定 `=1.20001.0`（[ledger-tabular-engine/Cargo.toml:17](file:///Users/worldzhy/src/ledger/crates/ledger-tabular-engine/Cargo.toml#L17)），对应 DuckDB 引擎 1.20.1。容器 pip 包需锁 `duckdb==1.20.1` 以避免方言/函数/Parquet 兼容性漂移。

## Files and Modules（改动清单）

- `images/base/Dockerfile`：pip 加装 `duckdb==1.20.1`；`COPY` 一个 `transform_runner.py` 到镜像（如 `/usr/local/bin/`）。
- `images/base/transform_runner.py`（新增）：容器入口，读 `/work/manifest.json`，按 kind 执行 SQL（`duckdb` 包）或 Python（exec 脚本文件），写 `/work/output.parquet` + `/work/status.json`。
- `crates/ledger-agent-runtime/src/execute.rs`：抽取 `build_run_args(...)` 共享 helper；新增 `pub fn execute_minimal(...)`——接收 `mounts: &[MountSpec]` + `workdir` + `command` + env，只构建容器参数并调 `container::run`，**不做快照/依赖装配/全工作区扫描**；返回 exit_code/timed_out/stdout+stderr tail 路径。原 `execute()` 保持不变（分析运行路径不动）。
- `crates/ledger-workspace/src/`：新增 `transform_runner.rs`，定义 `TransformRunner` async trait + `TransformRunRequest` / `TransformRunOutcome` / `TransformRunError` 类型（复用 ledger-types 的 `MountSpec` / `ResourceLimits`）。
- `crates/ledger-workspace/src/executor.rs`：`execute_transform` 改签名接 `runner: &dyn TransformRunner`；写 script/query + manifest 到 work_dir，翻译宿主路径→容器路径，调 `runner.run`；成功后宿主独立校验输出（可读、非空、记录行数/schema）；`execute_graph` / `preview_graph` 签名透传 `runner`。移除对 `run_executor_sql` 和宿主 `python3` 的 transform 调用。
- `crates/ledger-tabular-engine/src/sql/mod.rs`：`run_executor_sql` **保留**，专供宿主可信 SQL（预览、second-gate COUNT、输出元数据读取）。lock_configuration / 单语句校验逻辑抽取一份，供容器入口 `transform_runner.py` 对齐实现（Python 侧）。
- `src-tauri/src/`：新增 `transform_runner_impl.rs`，实现 `TransformContainerRunner`——`prepare`（复用门禁拿 engine/version/digest）+ 构建最小 mounts（输入 ro + work_dir rw）+ env + 调 `execute_minimal`（`spawn_blocking` 包裹）；在 `AppState` 持有 runner；[data.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/data.rs) 4 个调用点（task_run_start、task_run_next、start_unattended_run→preview、task_run_preview）传入。
- 测试：`execute_minimal` 参数构建单测（mounts/network/cap-drop 断言）；executor 现有单测改用 mock runner；契约测试断言挂载列表仅含声明输入 + work_dir、无凭证 env、容器内出站必失败。
- 文档：ADR-033 状态改「已实施」；backlog 标注完成；本计划文件保留。

## Implementation Steps（依赖有序）

1. **镜像地基**：在 `images/base/` 新增 `transform_runner.py`；`Dockerfile` pip 装 `duckdb==1.20.1`（锁版本，与宿主对齐）并 `COPY` runner。手动触发一次镜像构建 + self-check，确认新镜像可用、duckdb 可 import。
2. **运行时最小执行路径**：在 `execute.rs` 抽取 `build_run_args`；新增 `execute_minimal(engine, version, image, digest, mounts, workdir, env, command, limits, network, stdout_path, stderr_path) -> Result<MinimalOutcome, EngineError>`。`MinimalOutcome` 含 exit_code/timed_out/duration + 日志文件路径。写单测断言生成的 docker args。
3. **workspace 注入 trait**：新增 `transform_runner.rs`，定义 trait 与请求/响应类型。在 `lib.rs` 导出。
4. **executor 迁移**：
   - `execute_transform` 接 `runner`；宿主侧：解析 input_path、创建 work_dir（`tmp/dag/<run_id>/<node_id>/`）、写 `manifest.json` + 把 query/script 写入文件并**翻译宿主路径字面量→容器路径**；调 `runner.run(req)`；
   - 成功后宿主独立读取输出 parquet：用现有 parquet 读取能力（优先 `ledger-parquet-io`，否则可信宿主 DuckDB `run_executor_sql` 做 `SELECT count(*)`）校验非空 + 记录行数/schema 到 `NodeRuntime`；
   - `execute_graph` / `preview_graph` 签名加 `runner: &dyn TransformRunner`，4 处 `execute_transform` 调用点透传；
   - 删除 `run_python_transform` 及宿主 `python3` 子进程路径；transform 不再调 `run_executor_sql`。
5. **Tauri 实现与接线**：实现 `TransformContainerRunner`（`prepare` 复用 `Execution::prepare` 门禁；`run` 内 `spawn_blocking` 调 `execute_minimal`，构建 mounts：输入 ro→`/work/inputs/N`、work_dir rw→`/work`，env 传容器路径，`--network none --cap-drop ALL --read-only`）；`AppState` 注入 runner；data.rs 4 个调用点传入。
6. **契约测试**：新增集成测试（需 docker 可用）验证：挂载白名单只有输入+work_dir；容器内看不到凭证 env；容器内出站网络失败；非零退出/超时 → fail-closed。executor 单测改用 in-memory mock runner（不依赖 docker）。
7. **端到端验证 + 门禁**：`cargo build`、`cargo test -p ledger-workspace -p ledger-agent-runtime -p ledger-tabular-engine`、`cargo fmt --check`（仅本任务触及文件，不全仓）、相关 clippy；手动跑一个含 SQL transform 和 Python transform 的 task，preview + full run + stepwise 各一遍，确认产物正确、日志落盘、dag_state 正确。
8. **收尾**：ADR-033 状态→已实施并补「实际实现修正（注入 trait 而非直接调 execute）」注记；backlog R16-02 标完成；更新项目记忆。

## Dependencies and Considerations

- **阻塞调用**：`execute_minimal` → `container::run` 是同步阻塞；`TransformRunner::run` 是 async，Tauri 实现必须用 `tokio::task::spawn_blocking` 包裹（对齐现有 [`RunCommandTool`](file:///Users/worldzhy/src/ledger/crates/ledger-agent-tools/src/tools/primitive/compute/container.rs) 的 `blocking` 模式）。`execute_graph` 在 Tauri command task 上直接 await，`spawn_blocking` 内部 await 会让出，不阻塞 runtime。
- **路径翻译的鲁棒性**：宿主精确知道 input_path（`resolve_input_path` 结果）与 output_path（自己创建），对 query/script 做这两个精确字符串的替换即可；输入文件在容器内按顺序映射 `/work/inputs/0.parquet` 等。若 query 引用了未声明的路径，容器内读不到 → 失败（符合预期，fail-closed）。
- **镜像重建**：Dockerfile 改动 → 镜像 digest 变化 → 现有 self-check 失效 → 首次使用触发 `ensure_image` 重建 + 重新 self-check（既定流程，非额外风险）。
- **宿主 DuckDB 保留边界**：`run_executor_sql` 继续用于预览 / second-gate / 输出元数据读取——这些是宿主硬编码模板 SQL，输入受控。**铁律：agent 生成的 SQL 永不进宿主 DuckDB**，只进容器。
- **输出校验深度**：v1 做「可读 + 非空 + 行数/schema 落 NodeRuntime」；`ledger.checks.json` 对账规则的深度集成（防确定性投毒）作为同一 PR 的可选增强，若时间不足拆为紧随其后的 follow-up（ADR-033 决策六的完整落地），不阻塞 R16-02 根因闭合。
- **preview 同步切换**：`preview_graph` 也走容器路径（R16-02 明确要求），不保留 preview 宿主快捷路径。

## Validation

- `cargo build`（workspace 全量编译通过）；
- `cargo test -p ledger-workspace -p ledger-agent-runtime -p ledger-tabular-engine` 全绿；
- 新增 `execute_minimal` 参数单测：断言 args 含 `--network none`、`--cap-drop ALL`、`--read-only`，volume 仅输入（:ro）+ work_dir（无 ro），无 `/workspace` 挂载；
- 契约集成测试（docker 可用时）：挂载白名单、无凭证 env、出站失败、超时 fail-closed；
- 手动 E2E：SQL transform task 与 Python transform task 各跑 preview / full / stepwise，比对产物与改造前一致；
- `cargo fmt --check`（触及文件）与相关 clippy 无新增告警。

## Risks

- **循环依赖**：已通过「trait 定义在 ledger-workspace、实现在 Tauri 层」规避；实施时若发现 trait 需引用 ledger-agent-runtime 的类型，改为在 ledger-types 定义共享类型，禁止 workspace 反向依赖。
- **容器启动开销**：逐节点容器启动（百毫秒~秒级）作为已知代价接受（ADR-033 决策一）；若 profiling 证明瓶颈，后续评估连续节点合并，不影响本次架构。
- **路径翻译漏网**：若 agent SQL 引用了非 input/output 的宿主路径，容器内失败——这是期望的 fail-closed；单测覆盖「引用未声明路径 → 失败」。
- **duckdb 版本漂移**：pip 与 crate 版本不对齐会导致宿主测试与容器运行行为不一致；Dockerfile 锁 `==1.20.1`，并在 PR 描述里标注对齐依据（Cargo.lock 的 `duckdb` 版本）。
- **self-check 失效导致首次使用阻塞**：Dockerfile 改后首次运行触发重建；若用户离线无法拉取/构建，`prepare` 会报错并提示——这是 ADR-002 既定的 fail-closed 行为，不降级到宿主执行。
