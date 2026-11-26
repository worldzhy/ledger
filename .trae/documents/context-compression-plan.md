# 摘要式上下文压缩实施计划

## Context

当前装配在超预算时只有两级：完整 L2 或 `路径 | 类型 | 大小`，放不下就直接丢弃并写“其余 N 个文件未列出”（[context.rs](file:///Users/worldzhy/src/ledger/crates/ledger-tools/src/data/context.rs#L283-L332)）。模型因此会整类丢失文件的结构信息。

本项改为五级降级，并补充跨文件共享字段摘要：预算紧张时仍保留每个文件的列名，再不够才退化到路径与目录聚合。

## 决策

1. **本地确定性压缩，不调用模型**。装配阶段的瓶颈是文件清单与 L2 明细；分级降级与列名摘要已能保留大部分结构信息。LLM 摘要需要二次发送内容、增加费用与延迟，并把同步装配改成异步，收益与成本不成比例；语义摘要应作为独立的会话历史压缩能力。
2. **五级降级，同级公平**：按轮次对所有文件尝试同一层级，避免前面的文件吃满预算导致后面直接丢失。
3. **不静默丢弃**：至少输出目录聚合摘要；完全放不下时才回退“其余 N 个文件未列出”。
4. **L3 样本不摘要**：沿用现有“预算不足则丢弃并写 `sample_note`”。

## 降级层级

| 级别 | 内容 | 示例 |
| --- | --- | --- |
| 1 完整 L2 | 列名 + 空值率 + 唯一值 + 格式率 | 现有 `render_file` |
| 2 仅列名 | 列名 / 文档统计，省略比率 | `报告.pdf \| pdf \| 1.2 MB \| 12 页 \| 340 段` |
| 3 L1 路径 | 路径、类型、大小 | 现有 `render_compact` |
| 4 目录聚合 | 目录、文件数、大小、类型分布 | `未展开：data/ 12 个（csv 8，xlsx 3，34 MB）` |
| 5 未列出 | 仅总数 | `其余 5 个文件未列出` |

## 实现步骤

### 1. 新增“仅列名”渲染

- `PreparedFile` 增加 `columns: String`。
- 表格文件渲染 `- 路径 | 类型 | 大小 B | 列：a，b，c`（最多 `MAX_COLUMNS`，超出加 `…`）。
- 文档文件复用 `render_document` 输出统计。
- 无 profile 的文件不生成列名档，直接参与路径档。

### 2. 多轮预算分配

- 在 `build()` 中把当前逐个降级的循环改为三轮：
  1. 尝试完整行；
  2. 未放下的文件尝试仅列名；
  3. 仍未放下的尝试 L1 路径。
- 每轮保持路径顺序，未放下的文件进入下一轮；`details` 只保留最终被列出的文件。
- 仅列名档记录 `layers = "L1+L2"`，路径档记录 `layers = "L1"`，与现有语义一致。

### 3. 目录聚合与共享字段

- 新增 `summarize_unlisted(files: &[FileInfo]) -> String`：
  - 按父目录分组，统计文件数、总大小、扩展名分布（最多 4 种）；
  - 最多展开 5 个目录，其余合并为“等 N 个目录”；
  - 完整版放不下时输出超短版 `未展开 20 个文件（data/ 12，reports/ 8）`。
- 新增共享字段行：统计所有表格文件的列名，出现于 2 个及以上文件且最多 8 个时，在工作区元数据末尾输出
  `共享字段：id（12 个文件），amount（9 个文件）`。
- 聚合与共享字段都只使用剩余预算；放不下则不输出。

### 4. 审计与界面

- `ContextBundle` 与 `ContextRecord` 增加 `compressed_files: u64`：未使用完整 L2、但仍被列出的文件数（仅列名 + 路径 + 聚合覆盖）。
- `trimmed_files` 收窄为“完全未被提及的文件数”。
- `context-panel.tsx` 在文件数后显示“已压缩 N 个”。
- `crates/ledger-agent/src/lib.rs` 的“另有 N 个文件因上下文预算未列出”仅对真正未提及的文件生效。

## 关键文件

- `crates/ledger-tools/src/data/context.rs`（渲染、多轮预算、聚合、共享字段、测试）
- `crates/ledger-core/src/conversation.rs`（`ContextRecord.compressed_files`）
- `crates/ledger-core/src/bin/export-types.rs`
- `src/features/conversation/context-panel.tsx`
- 生成产物：`src/lib/generated/*`、`schemas/*`

## 验证

1. **仅列名测试**：多列文件 + 刚好容纳列名的预算，断言正文含 `列：`、`compressed_files > 0`、`trimmed_files == 0`。
2. **公平性测试**：前排大文件、后排小文件，断言后排仍能保留列名档，而不是直接退化为路径。
3. **聚合测试**：多目录小文件 + 小预算，断言出现目录聚合行；极小预算下退化为“其余 N 个文件未列出”且 `trimmed_files == N`。
4. **共享字段测试**：两个 CSV 共享 `id`，断言输出 `共享字段：id（2 个文件）`；单文件不输出。
5. **确定性测试**：同一输入连续构建两次，正文与哈希一致。
6. **回归**：现有预算测试按新语义更新；CSV/Excel/JSON/PDF/DOCX 装配测试通过。
7. **全量**：`cargo test --workspace`、重新生成绑定后的 `npm run build` 与 `npm run fmt:check` 通过；发送清单显示“已压缩 N 个”。
