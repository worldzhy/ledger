# Tide 产品设计稿

- 状态：讨论稿（最终态产品范围）
- 产品名称：Tide
- 部署位置：客户环境，作为客户系统的一部分或独立子系统
- 生产执行：确定性任务与连接器，不依赖公网 AI
- 运行保障：接入公司公共 nightwatch
- 版本日期：2026-12-07

本稿与 Compass 产品设计稿使用同一产品矩阵，展开 Tide 自身的职责，不规定实施顺序。Tide 复用 ledger 已有的 Task、DAG、Extraction、Transform、Deliver、Backup 和数据集契约，但不把 ledger 桌面端直接改造成常驻服务。

## 1. 产品定位

> Tide 是部署在客户环境中的生产数据运行产品：承接 ledger 固化的任务包，提供不可变发布、调度执行、持续同步、水位与恢复、物理查询、受控写回和完整运行事实，并向 Compass 提供 Tide 管理数据集的查询能力与受控行动执行能力。

它在产品矩阵中的架构角色是**数据与行动执行控制面**，同时是 Compass 的一种查询执行提供方。Tide 只覆盖自身管理的数据集，不是 Compass 的唯一数据入口，也不要求接入所有客户系统。

Tide 不是通用脚本服务器，也不是另一套数据集成设计器。它负责把已经确认的处理逻辑稳定、安全、可追溯地运行在生产环境中。

### 核心价值

Tide 需要回答：

1. **运行什么**：哪个任务包、哪个不可变版本、绑定了哪些环境参数。
2. **何时运行**：由日程、人工、API 或数据就绪事件中的哪种触发。
3. **数据到哪里**：输入批次、输出数据集、水位和更新时间是什么。
4. **是否可信**：校验、复核、预检、对账和权限检查是否通过。
5. **失败怎么办**：能否从固定输入和已提交检查点恢复，是否会重复写入。
6. **做了什么**：谁发布、触发、审批和执行，最终影响了哪些目标。

Tide 是**物理数据集、任务发布和运行事实的真相源**，不是业务语义真相源，也不取代客户业务系统中的业务事实。

### 1.1 部署位置的依据

Tide 部署在客户环境，不是因为只有 Tide 会直接接触生产数据或持有生产凭证。ledger 同样可能直接连接客户生产系统；两者的真正区别是产品形态与运营责任。

| 对比 | ledger | Tide |
| --- | --- | --- |
| 产品形态 | 操作者设备上的桌面工具 | 常驻、共享的生产服务 |
| 执行方式 | 人工发起、交互式探索与定稿 | 调度触发、无人值守、持续运行 |
| 状态责任 | 会话、任务和本地批次 | 全局调度、服务身份、水位、恢复、Backup 和运行历史 |
| 对外能力 | 面向当前操作者 | 向 Compass 提供 Tide 管理数据与行动的受控执行接口 |
| 可用性责任 | 关闭后不影响其他生产任务 | 故障会直接影响生产数据链路 |

因此，当前部署选择的核心理据是：**Tide 一旦运行，就成为客户生产基础设施的一部分；本设计选择由客户运营这套常驻生产控制面，而不是由公司远程运营。**

“客户环境”指客户控制的安全与运营边界，可以是客户机房，也可以是客户自己的 VPC、Kubernetes 集群或云账号，不限定具体硬件形态。

这是一项运营责任选择，不是技术上的必然。如果未来由公司托管 Tide，公司提供的就不再只是软件，而是托管生产控制服务，需要重新明确凭证保管、持续网络访问、运行状态与数据保存、生产可用性、事故责任和跨客户爆炸半径，不能只修改部署配置。

## 2. 产品矩阵与权威边界

| 产品 | 权威职责 | 与 Tide 的关系 |
| --- | --- | --- |
| ledger | 桌面端数据探查、转换、校验、复核和任务固化 | 产出 TaskPackage；不直接控制 Tide 生产运行 |
| Tide | 任务包发布、调度、同步、水位、恢复、物理查询、受控写回和运行历史 | 作为 Tide 管理数据集的查询执行提供方，向 Compass 提供数据契约与运行事实；执行动作请求 |
| 其他查询执行提供方 | 客户已有查询服务、业务 API 和独立只读数据适配器 | 覆盖未接入 Tide 的数据，不经过 Tide 转发，也不在 Tide 中注册数据副本 |
| Compass | Ontology、指标、语义版本、知识、问答证据、决策、动作定义和结果反馈 | 根据数据映射选择查询执行提供方；通过契约调用 Tide，但不只依赖 Tide |
| nightwatch | 公司公共监控、安全、告警和处置平台 | 接收 Tide 白名单技术遥测，不承载业务负载 |
| crewbie | 编码任务、质量闸门、分支和 MR 交付 | 可交付连接器和执行适配器，不访问生产业务数据 |

边界约束：

- ledger 中“任务定稿”表示处理逻辑已经确认；Tide 中“任务发布”表示该逻辑已经通过生产校验并获准在指定环境运行。两者不能合并为一个状态。
- Tide 可以保存落地型数据批次，但这些批次是生产处理与重放依据，不自动成为客户业务主数据。
- Compass 决定业务问题如何解释、业务动作是否应当发生；Tide 决定物理执行是否满足当前契约、权限与目标状态。
- Tide 的 DatasetContract、DatasetVersion 和 RunFact 只对 Tide 管理的数据链路具有权威性。Compass 查询其他提供方的数据时，不使用 Tide 的数据契约或执行记录。
- Tide 不承担企业统一数据访问层职责。不能为了扩大 Compass 问答范围而要求所有客户系统、数据库和业务 API 预先接入 Tide。
- nightwatch 可以发现 Tide 技术故障，但不能代替 Tide 保存数据批次、恢复点、动作参数和执行证据。
- 公司侧通用方案资产库只保存通用模板、连接器和交付资产，不自动吸收客户任务参数、数据、凭证和运行记录。

## 3. 产品形态与交付形态

### 3.1 完整 Web 运行控制台

服务于数据负责人、运行人员、审批人员和管理员：

- 任务包导入、校验、发布与停用
- 部署参数、连接、触发器和运行策略管理
- DAG、运行状态和节点产物查看
- 数据集、Schema、批次、水位和新鲜度查看
- 待复核、待确认、失败和阻断事项处理
- 重试、恢复、回补和独立还原任务
- 查询与动作执行记录查看
- 权限、保留策略、审计和遥测配置

控制台可以展示 DAG 和执行状态，但不提供生产逻辑的可视化改写。需要修改处理逻辑时，必须回到 ledger 形成新任务包。

### 3.2 开放接口

ledger 和 Compass 可以通过 API：

- 导入任务包，读取校验和发布状态
- 创建或更新 Deployment，启停 Trigger
- 发起 TaskRun，读取状态、产物和 RunFact
- 读取 Tide 管理数据集的 DatasetContract、DatasetVersion 和新鲜度
- 针对 Tide 管理数据集提交 DatasetQueryPlan 并获取 QueryResult
- 提交 ActionRequest 并获取 ActionResult
- 接收运行完成、数据集发布和动作结果事件

所有入口使用同一套身份、部署版本、权限、幂等和审计体系。

### 3.3 标准内核、方案包和适配器

| 交付层 | 内容 |
| --- | --- |
| 标准产品内核 | 运行控制台、服务端、任务包校验、发布、调度、DAG 执行、数据集与水位、查询、受控写回、恢复、权限、审计、遥测和升级能力 |
| 客户方案包 | Deployment 参数、连接与秘密引用、日程、数据就绪依赖、质量规则、写入策略、审批策略、保留策略和验收测试 |
| 客户适配器 | 数据源连接器、业务系统 ActionExecutor、身份组织、秘密管理器和特殊执行环境集成 |

客户差异应优先进入方案包，其次进入独立适配器，**不得修改或分叉 Tide 内核**。

TaskPackage、方案包和适配器只保存秘密引用，不保存数据库、模型或其他系统凭证。

### 3.4 逻辑运行组件

| 组件 | 职责 | 关键约束 |
| --- | --- | --- |
| 控制面 | 发布、部署、调度、权限、审计、状态提交和恢复编排 | 不加载不可信连接器，不直接执行分析 SQL |
| 任务执行器 | 在隔离环境执行已定稿的 Transform 代码 | 默认无网络、无长期凭证、只能访问声明的输入输出 |
| 连接器宿主 | Discover、Extract、Query、Deliver 和动作适配器调用 | 按次获得已解析凭证，读写能力由控制面显式授权 |
| 查询工作进程 | 执行受约束物理查询和数据集预览 | 只读，不修改数据集或目标系统 |

这些是信任与职责边界，不要求一开始拆成微服务。进程可以独立重启，但控制面元数据和已提交数据批次不得因此丢失。

## 4. 核心领域模型

| 模型组 | 核心对象 | 关键约束 |
| --- | --- | --- |
| 任务资产 | `TaskPackage` | 包含 manifest、DAG、实现源码、依赖锁、Schema、质量规则、运行时要求和内容摘要；不含有状态本地路径与凭证 |
| 发布部署 | `TaskRelease`、`Deployment` | Release 校验发布后不可变；Deployment 绑定 Release、环境参数、连接引用、执行与审批策略 |
| 触发执行 | `Trigger`、`TaskRun`、`NodeRun` | 每次 TaskRun 固定 Release 和输入；NodeRun 记录节点与尝试，不另建业务任务类型 |
| 数据接入 | `Connection`、`Extraction`、`ExtractionCursor` | 批次不可变；水位只在已提交批次后推进；凭证按引用解析 |
| 数据变换 | `TransformRecord`、`DatasetRef` | 节点间只传 DatasetRef；结果具有内容哈希、实现哈希、输入血缘和可选复核状态 |
| 数据集 | `DatasetContract`、`DatasetVersion` | Contract 标记 Tide 提供方身份，并定义 Schema、主键、负责人和质量要求；Version 固定具体批次与新鲜度 |
| 物理查询 | `DatasetQueryPlan`、`QueryResult` | 只接受受约束只读计划；结果固定数据版本、查询计划哈希和执行事实 |
| 受控写回 | `DeliverPlan`、`DeliverPreview`、`Backup` | 计划方言无关；预览与执行使用同一输入；Backup 内容寻址并独立保留 |
| 业务动作 | `ActionRequest`、`ActionExecution`、`ActionResult` | 请求有参数 Schema、前置条件、幂等键、有效期和审批引用；执行后必须验证真实状态 |
| 治理 | `Policy`、`AuditEvent`、`RunFact` | RunFact 是跨产品运行事实投影，不取代各类记录的独立生命周期 |

关键不变量：

- TaskPackage 是可移植资产，TaskRelease 是 Tide 内不可变生产版本，Deployment 是版本在客户环境中的受控绑定，三者不得混用。
- 一个 TaskRun 只执行一个已定稿 DAG；业务标签只用于展示和模板，不改变系统执行模型。
- Extraction、TransformRecord、DatasetVersion 和 TaskRun 分属不同生命周期，通过 ID 与内容哈希关联，不共享删除策略。
- 已提交数据批次不可覆盖；复核等状态变化产生新的数据版本和指针，不改写历史文件。
- RunFact 可以归档或聚合，但数据集批次、Backup 和被引用输入必须按引用完整性独立保留。

## 5. 任务包、发布与持续变更

### 5.1 TaskPackage 的完整内容

| 内容 | 说明 |
| --- | --- |
| 任务身份 | 名称、版本、来源 ledger 项目与任务 ID、构建时间、来源签名和内容摘要 |
| 执行图 | Extract、Transform、Load 节点及其数据依赖；支持分叉与汇合，不允许环和悬空输入 |
| 实现与环境 | 源码、依赖锁、运行时版本、资源限制、网络需求和确定性配置 |
| 数据声明 | 输入输出 DatasetRef 声明、Schema、主键、分区、写入模式和 DatasetContract 要求 |
| 质量与复核 | 校验规则、对账规则、证据要求和需要人工复核的节点 |
| 交付声明 | DeliverPlan、目标资源引用、WriteStrategy、匹配键、列映射和影响范围约束 |
| 验收测试 | Schema、样例数据、重放一致性、失败恢复和写回门禁测试 |

任务包不得包含 ledger 会话、ledger 本地状态路径、任意临时文件依赖、未锁定依赖或明文凭证。

### 5.2 导入与发布

```text
ledger 导出 TaskPackage
→ Tide 校验签名、摘要、DAG、Schema、依赖和运行时要求
→ 绑定客户环境、连接引用和秘密引用
→ 执行样例验证与只读预检
→ 数据负责人确认数据契约
→ 运行负责人审批生产发布
→ 生成不可变 TaskRelease
→ 创建或更新 Deployment
→ 启用 Trigger
```

发布失败不得生成可运行 Release。Deployment 切换 Release 是显式操作，正在运行的 TaskRun 继续使用启动时固定的旧 Release，不被中途替换。

### 5.3 生产变更与漂移

Tide 应检测：

- 源端或目标端 Schema、字段类型和主键变化
- 连接、资源、动作绑定或秘密引用失效
- DAG 声明与真实输入输出不一致
- 数据质量规则、复核要求或写入边界变化
- 运行时、依赖锁和连接器版本不兼容
- 数据新鲜度、行数或内容分布超出部署约束

系统只能阻断受影响的发布或运行，并生成变更说明；不得在生产控制台直接修改已发布 DAG、脚本、口径或写回计划。处理逻辑变更必须回到 ledger 生成新 TaskPackage，环境绑定变更则生成新的 Deployment 修订并保留审计。

## 6. 核心业务流程

### 6.1 调度与数据处理

```text
Trigger 触发
→ 创建 TaskRun，固定 TaskRelease、Deployment 修订和触发参数
→ 按 DAG 拓扑解析输入 DatasetRef
→ Extract 产生不可变批次与候选水位
→ Transform 在隔离环境执行并登记 TransformRecord
→ 按声明执行质量校验与人工复核
→ 形成不可变 DatasetVersion
→ Load 预览、权限检查、影响范围检查和必要审批
→ 执行前重新预检
→ Deliver 或导出目标产物
→ 执行后对账
→ 提交运行状态、血缘、数据新鲜度和 RunFact
```

TaskRun 的输入引用一经解析即固定并记录；本次运行产生的 Extract 批次也必须在后续节点执行前固定。后续重试或进程恢复不得因为新批次出现而静默替换输入。

### 6.2 Tide 管理数据集的 Compass 查询

```text
Compass 根据 DatasetContract 的 QueryProvider 标识选择 Tide
→ 提交仅引用 Tide 管理数据集的 DatasetQueryPlan
→ Tide 验证调用身份、数据范围、计划结构和有效期
→ 固定 DatasetContract、DatasetVersion、Extraction 和 Transform 血缘
→ 检查所需新鲜度、水位与行列访问策略
→ 在连接器宿主或查询工作进程执行只读查询
→ 返回 QueryResult 及对应 RunFact
```

Tide 只处理提供方标识为自身且数据集由 Tide 管理的请求；其他请求必须失败关闭。数据映射指向其他查询执行提供方时，Compass 直接调用相应提供方，Tide 不做转发、代理或数据复制。

Tide 只执行 DatasetQueryPlan 表达能力范围内的查询，不接受 Compass 或公网 AI 直接提交任意 SQL。具体方言 SQL 可以由 Tide 内部从已验证计划生成，但必须保留计划哈希和只读执行记录。

QueryResult 至少包含 Schema、行数或结果摘要、数据版本、截至时间、内容哈希和执行 ID；大结果通过受控文件或流式通道返回，不经过公共遥测通道。

### 6.3 Compass 受控行动

```text
Compass 创建 DecisionRecord 和 ActionRequest
→ Tide 校验动作绑定、参数 Schema、权限、幂等键和有效期
→ ActionExecutor.validate
→ ActionExecutor.preview，返回影响对象与前后状态
→ 按策略完成执行审批
→ 执行前重新 validate / preview 并核对前置条件
→ ActionExecutor.execute
→ ActionExecutor.verify 读取真实状态并对账
→ 返回 ActionResult 和 RunFact
→ Compass 保存 Outcome 并更新业务证据
```

Compass 中的业务审批与 Tide 中的执行审批职责不同：前者确认“是否应该采取该业务行动”，后者确认“当前目标状态是否仍符合已批准的执行依据”。

相同幂等键的重复请求必须返回同一执行结果或明确的进行中状态，不得重复写入。Action 失败后不得由 Tide 自行编造反向业务动作；需要补偿时，由 Compass 定义新的受控动作。

## 7. 调度、水位与恢复

### 7.1 触发与依赖

Tide 支持四类 Trigger：

| 类型 | 用途 |
| --- | --- |
| 日程 | 周期抽取、变换、分发和对账 |
| 人工 | 经授权运行、重试、回补和还原 |
| API | Compass 或其他已授权调用方按需发起执行 |
| 数据就绪 | 指定 DatasetVersion 或上游数据到达后运行 |

跨任务依赖优先表达为 DatasetContract 与数据就绪依赖，避免再建立一套以任务名隐式串联的业务流程。Tide 不执行 BPMN，也不把 DAG 扩展成通用企业工作流语言。

### 7.2 水位与增量语义

- ExtractionCursor 归属于 Deployment 中具体的 Extract 声明；只有明确共享同一数据集抽取定义的 Deployment 才能共享水位。
- 水位只在批次文件、Schema、内容哈希和元数据成功提交后推进；失败或半成品批次不推进。
- TaskRun 固定引用 extractionId 和 DatasetVersion。后续节点失败时，即使水位已经推进，也必须能从固定批次继续，不能因下一次抽取而丢失待处理数据。
- 水位表示来源读取进度，不等于 Transform、Load 或业务动作已经完成；交付状态必须由 TaskRun、DatasetVersion 和 RunFact 共同证明。
- 同一来源区间重跑允许产生新批次；通过主键、内容哈希、幂等键和对账识别重复，不向外部系统承诺无法保证的端到端 exactly-once。
- 回补必须显式给出来源区间、输入参数和目标范围，生成独立 TaskRun，不覆盖正常增量水位。

### 7.3 重试、恢复与还原

| 操作 | 语义 |
| --- | --- |
| 节点重试 | 同一 TaskRun 内产生新的 NodeRun 尝试，复用已提交且仍有效的上游 DatasetRef |
| 进程恢复 | 控制面或服务重启后，从持久化状态和已提交检查点继续；未提交节点按幂等规则重跑 |
| 任务重跑 | 创建新的 TaskRun 并记录 retryOf；是否刷新输入由用户显式选择并留痕 |
| 数据还原 | 独立的 restore 任务，以 Backup 和目标为输入，不是原 TaskRun 的反向 mode |

所有恢复路径必须遵守同一权限、预检和审计协议。Backup 被删除、哈希不匹配或目标状态已漂移时，还原必须失败关闭，不能静默选择其他数据。

## 8. 受控写入与执行安全

### 8.1 两类受控写入

| 写入类型 | 已批准依据 | 每次运行要求 |
| --- | --- | --- |
| DAG Load / Deliver | TaskRelease 中固定的 DeliverPlan，以及 Deployment 中批准的写入边界 | 重新预览和预检；超过行数、Schema、目标或数据质量边界即阻断 |
| Compass Action | 具体 ActionRequest、决策与业务审批引用 | 逐次校验参数、前置条件、幂等、有效期、预览和执行后验证 |

周期任务可以在部署审批后自动执行固定 DeliverPlan，否则每次人工写回都需要逐次确认。自动执行不是绕过闸门：目标、WriteStrategy、匹配键、列映射、Schema、权限或影响范围超出已批准边界时，必须阻断并重新审批。

### 8.2 写入门禁

所有生产写入统一经过：

1. 调用身份与资源级读写权限检查。
2. 参数、Schema、目标资源和前置条件校验。
3. Dry-run 或 preview，固定输入并记录影响范围。
4. 按 Deployment 或 ActionRequest 策略完成审批。
5. 执行前重新预检，比较审批依据与当前目标状态。
6. 使用幂等键执行；连接器只对明确的 Deliver 或 Action 活动开放写能力。
7. 执行后读取真实状态，完成行数、内容或业务结果对账。
8. 保存执行结果、Backup 引用、RunFact 和 AuditEvent。

普通 Extract、Transform 和 Query 活动不能获得写权限。控制面负责调用层授权，连接器和执行器只接收已经明确限定范围的操作请求。

### 8.3 执行隔离与供应链

- 任务代码只在批准的隔离运行时执行，默认无网络，不直接持有外部系统凭证。
- 外部访问统一经过连接器宿主或 ActionExecutor，凭证按次解析，不进入任务容器。
- TaskPackage、依赖锁和运行时镜像通过内容摘要固定；发布前验证来源与完整性。
- 大对象通过受控文件和数据集引用传递，控制面只保存元数据与必要预览。
- 网络出口、挂载、资源限制和执行时间由 Deployment 约束，超出即失败关闭。

## 9. 数据边界与公共 nightwatch

Tide 与 ledger 都可能直接接触客户生产数据。Tide 部署在客户环境只限定常驻生产控制面的运营边界，不能据此推导出所有产品的数据都不会离开客户环境，也不能替代数据治理。ledger 的数据安全取决于操作者设备与具体使用场景；Tide 则需要针对常驻服务身份、持续连接、运行状态和无人值守写入建立独立控制。

相较不直接持有客户数据库凭证的 Compass，Tide 需要承担更直接的数据源与目标系统接入保护责任。

### 9.1 数据平面

| 平面 | 位置 | 内容 |
| --- | --- | --- |
| 业务数据与运行平面 | 客户环境 | 原始数据、落地批次、查询结果、DatasetVersion、水位、Backup、动作参数和运行事实 |
| 运行保障平面 | 公共 nightwatch | 白名单技术遥测，不携带业务负载 |
| 方案资产平面 | 公司侧 | 通用任务模板、连接器、执行适配器和产品发行物 |

Tide 的生产执行不依赖公网 AI。ledger 和 Compass 可以使用 AI 分别辅助任务建设与语义决策，但 AI 不能在 Tide 运行期间修改已发布任务、生成任意物理写入或绕过执行门禁。

### 9.2 秘密与日志

- TaskPackage、TaskRelease、Deployment 和方案包只保存 credentialRef。
- 凭证优先由客户秘密管理器或短期身份提供，不写入日志、RunFact、Trace 和错误消息。
- 日志默认记录操作、目标资源标识、状态码、影响数量和关联 ID，不记录完整响应 Body、数据集行和敏感参数。
- 数据预览、运行日志和产物下载均受独立权限与保留策略控制。

### 9.3 发往 nightwatch 的白名单

Tide 可以发送：

- 部署实例 ID、产品版本、TaskRelease 版本和服务名称
- TaskRun ID、NodeRun ID、状态、耗时、重试次数和错误码
- 请求耗时、资源使用、队列状态和健康状态
- Trace ID、Span ID、依赖名称和调用状态
- 安全事件类型和处置状态
- 经过白名单处理的技术日志

默认禁止发送：

- 数据行、查询结果、文档和完整文件内容
- 完整 SQL、HTTP Body、Action 参数和模型上下文
- 数据库凭证、Token、Secret 和连接字符串
- 客户业务主键、账号、合同号及其他业务标识
- Backup、EvidenceBundle、DecisionRecord 和完整业务血缘负载

nightwatch 只保存技术关联 ID，不成为客户业务数据副本。公共 nightwatch 不可用时，Tide 本地调度、恢复和审计仍应工作，遥测进入受控缓冲或明确降级。

## 10. 跨产品契约

Tide 作为查询执行提供方实现 Compass 已定义的六组契约，并增加 ledger 到 Tide 的 TaskPackage：

| 契约 | 方向 | Tide 的权威范围 |
| --- | --- | --- |
| `TaskPackage` | ledger → Tide | 可移植 DAG、实现、依赖锁、Schema、质量规则、DeliverPlan 和验收测试 |
| `DatasetContract / DatasetVersion` | Tide → Compass | 仅描述 Tide 管理的数据集身份、Schema、版本、主键、负责人、质量状态、新鲜度和具体批次，并标明 Tide 提供方身份 |
| `RunFact` | Tide → Compass | Tide 的 Release、Deployment、TaskRun、输入输出、血缘、水位、状态、时间和执行证据 |
| `DatasetQueryPlan / QueryResult` | Compass ↔ Tide | 仅用于 Tide 管理数据集的受约束只读逻辑查询、固定数据版本、结果及其执行事实 |
| `ActionRequest / ActionResult` | Compass ↔ Tide | 动作参数、决策引用、幂等键、前置条件、审批、执行结果和验证结果 |
| `SolutionAsset` | 公司侧 → 各产品 | 版本化通用模板、连接器和适配器，不含客户业务数据 |
| `TelemetryEvent` | Tide → nightwatch | 白名单技术遥测 |

Compass 可以直接从其他查询执行提供方取得 DatasetContract、QueryResult 和 RunFact。这些契约与结果不经过 Tide，Tide 也不保存其副本。各提供方共享公共查询与证据语义，同时保留自身真实的版本和运行事实。

契约必须显式版本化并支持兼容性校验。Tide 不向 ledger 或 Compass 暴露内部数据库表、文件系统路径和进程协议作为公共集成方式。

## 11. 行业标准采用

| 标准 | Tide 采用方式 |
| --- | --- |
| [OpenAPI](https://spec.openapis.org/oas/v3.2.1.html) + [JSON Schema](https://json-schema.org/specification) | 定义和校验 HTTP、任务包、查询、动作、运行事实及跨产品契约 |
| [OAuth 2.0](https://www.rfc-editor.org/rfc/rfc6749) + [OIDC](https://openid.net/specs/openid-connect-core-1_0.html) | 接入客户身份体系、保护 API 和支持服务间身份 |
| [Apache Parquet](https://parquet.apache.org/docs/) | 不可变批次、变换结果、查询大结果和 Backup 的默认开放存储格式 |
| [Apache Arrow](https://arrow.apache.org/docs/) | 按需用于查询结果和执行组件间的列式传输，不替代长期留痕格式 |
| [OCI Image](https://opencontainers.org/) | 固定任务运行时和依赖环境，以 digest 作为发布与审计依据 |
| [OpenTelemetry](https://opentelemetry.io/docs/what-is-opentelemetry/) | 生成技术遥测，经白名单处理后输出到公共 nightwatch |
| [OpenLineage](https://openlineage.io/docs/) | 按需导入或导出血缘互操作事件，不替代 Tide 的 DatasetVersion 与 RunFact |

内部仍以“任务包—发布—部署—运行—数据集—查询—动作”的操作型模型为主，避免将 Tide 变成标准实现集合。

## 12. 明确非目标

Tide 不做：

- 桌面端数据探查、AI 会话和任务逻辑创作。
- 另一套可视化 DAG 编写器或生产脚本在线编辑器。
- Ontology、指标口径、业务知识、证据解释和决策管理。
- 企业统一数据访问层、Compass 唯一查询入口，或要求所有客户系统数据预先接入 Tide。
- 客户业务系统的主数据平台或通用低代码开发平台。
- 任意 SQL、任意接口或任意代码的未受控生产执行入口。
- BPMN 通用业务流程执行平台。
- 监控告警后端或公司侧客户业务数据集中仓库。
- 通过引入 Singer、dlt 等外部运行时形成第二套连接器状态和水位真相。
- 每客户一套源码或独立产品分支。
- 公网 AI 自主发布任务、修改生产逻辑或执行生产写入。
- 脱离幂等、对账和目标系统能力承诺端到端 exactly-once。

## 13. 最终设计验收原则

最终产品应至少满足：

1. 每次生产运行都能追溯到不可变 TaskRelease、Deployment 修订、实现摘要和依赖环境。
2. 所有触发方式共用同一执行、权限、审批、审计和 RunFact 链路。
3. 服务重启、节点重试和任务重跑不会静默替换固定输入、跳丢未交付批次或重复写入。
4. 每个 DatasetVersion 都能追溯输入批次、TransformRecord、内容哈希、水位、质量状态和新鲜度。
5. Schema、目标、权限或影响范围漂移必须阻断，不得自动改写已发布契约继续运行。
6. 对 Tide 管理的数据集与动作，Compass 分别通过 DatasetQueryPlan 和 ActionRequest 使用 Tide 的执行能力；其他数据集由各自查询执行提供方负责，Tide 不做统一代理。
7. 所有生产写入统一经过预检、授权、必要的审批、执行前复核、幂等执行和结果对账。
8. 凭证只以引用进入任务与部署资产，业务数据和秘密不进入公共 nightwatch。
9. 客户差异通过方案包或独立适配器实现，不修改 Tide 内核。
10. 生产逻辑只能在 ledger 修改并重新生成 TaskPackage，Tide 不提供已发布版本的在线改写。
11. 公共 nightwatch 或公网 AI 不可用时，客户侧本地调度、数据集、恢复和审计仍可工作。
12. Compass 能凭 Tide 返回的数据版本与 RunFact 解释 Tide 管理数据的截至时间和执行结果，而不需要复制 Tide 内部实现状态。
