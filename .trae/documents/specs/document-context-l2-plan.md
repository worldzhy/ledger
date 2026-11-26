# 文档类上下文 L2 实施计划

## Context

上下文装配目前只对 CSV / Excel / JSON 生成 L2 结构统计（[context.rs](file:///Users/worldzhy/src/ledger/crates/ledger-tools/src/data/context.rs#L392-L438)），PDF 与 Word 只能靠 Agent 写容器代码读取，模型在装配阶段看不到它们的结构。ADR-008 要求 L2 只提供结构统计、不提供内容，因此本项为 PDF / DOCX 生成页数、段落、字符、标题、表格与图片计数，让“文档类业务数据”进入 L2，同时不越过 L3 / L4 的合规边界。

## 范围与决策

1. **只做 L2**：新增 PDF（`.pdf`）与 Word（`.docx`）结构统计；不抽取正文到上下文，不新增 L3 文档样本，`.doc` / `.rtf` / `.pptx` 维持 L1。
2. **合规**：L2 只输出数字。标题文本、正文摘录均不进入上下文，符合 ADR-008“L2 = schema、行数、统计 profile”。
3. **失败关闭**：加密、损坏、超限或无法抽取文本的文件仍保留 L1，并写入 `note`，不中断整次装配。
4. **审计**：`ContextFileDetail` 增加文档统计快照。`RULES_VERSION` 统一为 `context-v1`：本地审计数据已清空，首发即 v1 更干净；同步更新测试断言，并改写 ADR-008 与 backlog 中仍写 `context-v2` 的段落，保持代码、文档、测试一致。
5. **依赖最小化**：新增 `lopdf`（PDF）、`zip` + `quick-xml`（DOCX）；用 `cargo add` 选当前兼容版本。不引入完整文档渲染或转换库。

## 实现步骤

### 1. 新增文档统计类型

- 在 `crates/ledger-core/src/conversation.rs`、紧邻 `ContextFileDetail` 新增：

```rust
pub struct DocumentSummary {
    pub pages: Option<u64>,
    pub paragraphs: Option<u64>,
    pub characters: Option<u64>,
    pub headings: Option<u64>,
    pub tables: Option<u64>,
    pub images: Option<u64>,
}
```

- `ContextFileDetail` 增加 `#[serde(default)] pub document: Option<DocumentSummary>`，只记录统计，不记录文本。
- 在 `crates/ledger-core/src/bin/export-types.rs` 注册 `DocumentSummary`，重新生成 TS 与 JSON Schema。

### 2. 在装配器中识别并统计

- `context.rs` 新增 `MAX_DOCUMENT_PROFILE_BYTES`（32 MiB）与 `MAX_DOCX_XML_BYTES`（64 MiB）上限。
- `FileInfo` 增加 `document: Option<DocumentSummary>`；`inspect()` 增加 `pdf` 与 `docx` 分支，失败时写 `note`，与 `profile_table` 的错误处理保持一致。
- 新增 `profile_pdf(path)`：用 `lopdf` 取页数；`extract_text` 成功时统计字符与空行分段，失败时只保留页数并注明“未能抽取文本”；标题、表格、图片保持 `None`。
- 新增 `profile_docx(path)`：用 `zip` 读取 `word/document.xml`，读取时 `take(MAX_DOCX_XML_BYTES)` 防 zip bomb；用 `quick-xml` 按 local name 统计 `w:p`（段落）、`Heading*` 样式（标题）、`w:tbl`（表格）、`w:drawing`（图片）与 `w:t` 字符数。
- `render_file()` 增加文档分支，输出如 `报告.pdf | pdf | 1.2 MB | 12 页 | 340 段 | 45,000 字符 | 3 表格`。
- `build()` 组装 `ContextFileDetail` 时复制 `document`，`layers` 仍为 `L1+L2`；文档不参与 L3 样本选择。
- `RULES_VERSION` 改为 `context-v1`，并同步 `agent_loop.rs` 中的 `context-v1+infer` 断言。

### 3. 界面与文案

- `src/features/conversation/context-panel.tsx` 的文件明细行增加文档统计显示（页、段、字符、表格），仅当 `document` 存在。
- `src/features/settings/settings-panel.tsx` 上下文说明补充支持格式：“CSV / Excel / JSON / PDF / Word 的结构统计”。
- `context-policy-card.tsx` 如有格式描述，同步补充；不新增开关，文档默认随 L2 发送。

### 4. 依赖

- `crates/ledger-tools/Cargo.toml` 增加 `lopdf`、`zip`、`quick-xml`；在实施时用 `cargo add` 生成版本，避免手写错误版本。
- 保持 `default-features` 精简，不启用异步或额外压缩后端；若 DOCX 需要 deflate，启用 `zip` 的最小 deflate feature。

## 关键文件

- `crates/ledger-core/src/conversation.rs`（`DocumentSummary`、`ContextFileDetail`）
- `crates/ledger-core/src/bin/export-types.rs`
- `crates/ledger-tools/src/data/context.rs`（识别、统计、渲染、装配）
- `crates/ledger-tools/Cargo.toml`
- `src/features/conversation/context-panel.tsx`
- `src/features/settings/settings-panel.tsx`、`context-policy-card.tsx`
- `.trae/documents/decisions/008-context-assembly.md`、`.trae/documents/backlog.md`（同步 v1）
- 生成产物：`src/lib/generated/*`、`schemas/*`

## 验证

1. **单元测试**（`context.rs` 测试模块）：
   - 用 `lopdf` 生成一页文本 PDF，断言页数、字符数、`render_file` 输出；
   - 用 `zip` 构造最小 DOCX，断言段落、字符、标题、表格计数；
   - 损坏 PDF / DOCX、超限文件只产生 `note`，不 panic、不降级其他文件。
2. **装配测试**：工作区放入 PDF 与 DOCX，`build()` 后 `details` 含 `document` 且 `layers = L1+L2`；开启样本时文档不产生 `sampledRows`。
3. **回归**：CSV / Excel / JSON 的现有上下文测试全部通过，`RULES_VERSION` 为 `context-v1` 且 `agent_loop` 断言同步。
4. **前端**：`npm run types:generate` 后 `npm run build`、`npm run fmt:check` 通过；发送清单面板能显示文档统计。
5. **手工验收**：放入真实 PDF 与 Word，确认 L2 行有页数/段落/字符统计，正文未出现在上下文与 `context.jsonl` 中；损坏文件显示提示且其余文件正常。
