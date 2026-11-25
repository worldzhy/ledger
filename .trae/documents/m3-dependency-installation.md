# M3 依赖安装闭环

> 状态（2026-11-25）：基础镜像已预装 pandas、openpyxl、pyarrow、pdfplumber 与 `fonts-noto-cjk`，并带 Dockerfile 内容指纹标签；指纹变化时自动重建镜像。下文「只带引导工具链」的描述仅作历史记录。

## 背景

基础镜像只带引导工具链（Ubuntu 24.04 + python3/uv/node），不含 pandas/openpyxl 等业务依赖，真实数据任务目前无法运行。ADR-003 决策四要求：依赖固化到项目锁文件、按「锁文件哈希 + 镜像 digest + 平台」缓存、包源受控并记录、锁哈希与安装日志入运行记录。

已确认的范围：Python 优先（`pyproject.toml`/`uv.lock`、`requirements.txt`）；运行时自动安装（缓存未命中才装配）；缓存放在应用缓存目录，不进工作区、不进快照。

## 设计要点

- 装配与执行分离：装配阶段联网准备依赖，执行阶段按现有网络策略（可离线）。
- 固定容器内路径 `/opt/ledger/deps/venv`，保证 venv 内绝对路径跨运行有效；执行时只读挂载缓存并前置 PATH。
- 缓存键：`SHA-256(installerVersion + lockHash + imageDigest + platform + packageIndex)`，逐字段换行分隔。
- 锁新鲜度：`uv.lock`/`requirements.lock` 不存在或早于清单文件的 mtime 时重新生成。
- Python 解释器固定为镜像内 `/usr/bin/python3`，并设 `UV_PYTHON_DOWNLOADS=never`，避免 uv 下载 managed Python 导致路径漂移。
- `requirements.lock` 由 `uv pip compile --generate-hashes` 生成，安装时 `--require-hashes`；`uv.lock` 自带哈希，用 `uv sync --frozen --no-install-project`。
- 包源默认 `https://pypi.org/simple`，可用环境变量 `LEDGER_PYPI_INDEX` 覆盖；装配时通过 `UV_DEFAULT_INDEX`/`UV_INDEX_URL` 注入并记录，不写入日志凭证。
- 装配容器与执行容器使用同样的 `.ledger` 只读覆盖挂载与资源上限；装配超时固定 900 秒，与执行超时分开。
- 装配失败：中止本次运行，日志保留在运行目录，错误信息附日志路径与尾部；暂不引入「失败运行记录」语义。

## 实现步骤

1. **类型**（[types.rs](file:///Users/worldzhy/src/ledger/crates/ledger-core/src/types.rs)）
   - 新增 `DependencyKind { Python }`。
   - 新增 `DependencyInfo { kind, manifestPath, lockPath, lockHash, platform, packageIndex, cacheKey, cacheHit, durationMs, lockLog: Option<OutputStream>, installLog: Option<OutputStream> }`。
   - `RunRecord` 增加 `#[serde(default)] dependencies: Option<DependencyInfo>`。
   - [export-types.rs](file:///Users/worldzhy/src/ledger/crates/ledger-core/src/bin/export-types.rs) 的 `TYPES`、`export_all`、`write_schema` 补齐，重新生成绑定。

2. **容器执行抽离**（新增 `crates/ledger-engine/src/container.rs`）
   - 从 `execute.rs` 抽出带超时、停止容器、日志落盘的运行逻辑：`run(engine, args, name, timeout, stdout_path, stderr_path) -> Outcome { exitCode, timedOut, durationMs }`。
   - 同时下沉 `read_stream`，供 deps 复用；`execute.rs` 改为调用该模块，行为不变。

3. **依赖模块**（新增 `crates/ledger-engine/src/deps.rs`）
   - `ensure(engine, image, image_digest, workspace, deps_root, run_dir) -> Outcome { info: Option<DependencyInfo> }`。
   - 清单探测：`pyproject.toml` 含 `[project]`（用 `toml` crate 解析）优先，否则 `requirements.txt`，都没有则跳过。
   - 生成锁：`uv lock`（pyproject）或 `uv pip compile requirements.txt --generate-hashes -o requirements.lock`；容器工作区 rw、`.ledger` ro、联网。
   - 平台：`image inspect --format '{{.Os}}/{{.Architecture}}'`。
   - 缓存命中：`<deps_root>/<key>/deps.json` 存在且 key 匹配、`venv/bin/python` 存在。
   - 安装：staging 目录挂到 `/opt/ledger/deps`，写入 venv 与 `deps.json` 后 `rename` 到 `<key>`；rename 冲突视为他人已发布并清理 staging。
   - 日志写入运行目录 `deps-lock.log`、`deps-install.log`，以 `OutputStream` 记录。

4. **执行接入**（[execute.rs](file:///Users/worldzhy/src/ledger/crates/ledger-engine/src/execute.rs)）
   - `execute(..., deps_root: &Path, request)`；顺序：校验工作区 → 运行 id → 快照 → 建运行目录 → `deps::ensure` → 扫描 before → 运行用户命令 → 写记录。
   - 有依赖时追加只读挂载 `cache/<key> → /opt/ledger/deps`，命令串前置 `export PATH=/opt/ledger/deps/venv/bin:$PATH` 与 `VIRTUAL_ENV`。
   - `dependency_lock_hash` 优先取 deps 结果的锁哈希，非 Python 项目保留现有锁文件探测。
   - 继续使用现有 `-v host:target:ro` 语法，保持 macOS 上已验证的行为。

5. **Tauri 命令**（[commands.rs](file:///Users/worldzhy/src/ledger/src-tauri/src/commands.rs)）
   - `run_command` 增加 `app: AppHandle`，取 `app.path().app_cache_dir()?.join("deps")`，`create_dir_all` 后传入 `execute`。

6. **界面**
   - [run-record-view.tsx](file:///Users/worldzhy/src/ledger/src/components/run-record-view.tsx) 新增「依赖装配」区块：清单、锁文件、锁哈希、平台、包源、缓存命中/未命中、耗时、两份日志路径。
   - [App.tsx](file:///Users/worldzhy/src/ledger/src/App.tsx) 执行卡片说明补一句「检测到 Python 清单时先自动装配依赖」。
   - [labels.ts](file:///Users/worldzhy/src/ledger/src/lib/labels.ts) 增加依赖类型与缓存状态文案。

7. **测试**
   - 单元：清单优先级与回退、缓存键逐字段敏感性、锁新鲜度、`deps.json` 命中校验。
   - 容器 e2e（`#[ignore]`，新增 `tests/deps_docker.rs`）：`requirements.txt` 装 `six==1.16.0`，首次 `cacheHit=false` 且 `import six` 成功、`requirements.lock` 生成；第二次 `cacheHit=true`；卸载后仍可运行。
   - 既有 docker e2e 与快照测试随签名更新。

8. **文档**
   - ADR-003 追加 M3 实现说明与暂缓项（Node、缓存清理、失败运行记录）。
   - backlog 第 2 条更新：装配阶段联网已实现，执行期网络口径不变；第 4 条补充依赖缓存清理。

## 风险与暂缓

- 锁新鲜度用 mtime，git checkout 后可能多一次重新解析（安全但变慢）；后续可用状态文件替换。
- 缓存属 root 写入时需在 Docker Desktop/Podman 上验证清理权限。
- 包源只做默认值与环境变量覆盖，尚未提供界面配置与来源白名单。
- 装配失败不生成 run.json，只保留日志并在错误中给出路径与尾部。
- 执行期完全离线、依赖图观测留待后续。
- Node 依赖安装不做（2026-11-26 决定）：本产品是数据处理平台，运行面只保留 Python 一套装配链路；Node 运行时已从基础镜像移除，不引入第二套包管理器与锁文件语义。
- 缓存回收已实现：命中时刷新 `deps.json` 的 mtime，新装配发布后按最近使用时间删除超出 10 GiB 的旧条目，当前运行使用的条目永不删除；清理失败不阻断运行。并发装配时各进程只保护自己的条目，极端情况下仍可能互相回收。

## 验证

```bash
cargo test -p ledger-core -p ledger-engine
cargo test -p ledger-engine --test docker -- --ignored --nocapture
cargo test -p ledger-engine --test deps_docker -- --ignored --nocapture
cargo clippy -p ledger-core -p ledger-engine -p ledger --all-targets
npm run types:generate
npm run check && npm run build
```

界面用 Vite 开发服务器 + IPC 模拟页做一次冒烟：运行记录出现「依赖装配」区块，字段与缓存状态正确。
