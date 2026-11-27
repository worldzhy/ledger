import type { AppCopy } from "./types";

/**
 * Chinese dictionary. Every key must match `AppCopy` in `types.ts`.
 */
export const zh: AppCopy = {
  settings: {
    language: {
      title: "界面语言",
      description: "选择应用界面的显示语言，下次启动时生效。",
      options: {
        system: "跟随系统",
        chinese: "中文",
        english: "English",
      },
    },
    title: {
      project: "项目设置",
      system: "系统设置",
    },
    close: "关闭设置",
    tabs: {
      project: {
        connections: "数据连接",
        context: "上下文",
        capabilities: "命令与技能",
        grants: "授权",
      },
      system: {
        endpoints: "模型端点",
        capabilities: "命令与技能",
        environment: "运行环境",
        snapshot: "工作区快照",
        language: "语言",
      },
    },
    sections: {
      connectionsDescription: "PostgreSQL / Snowflake / S3 / HTTP / SQLite 连接，凭证写入系统钥匙串。",
      connectionsPlaceholder: "请先在左侧项目选择器中选择一个项目目录，然后在这里配置该项目的数据连接。",
      contextDescription:
        "控制发给模型的文件元数据与结构统计：CSV / Excel / JSON / PDF / Word，加上数据样本与上下文预算。完整文件内容仅在显式调用模型时发送，且仅限本机或私网。",
      contextPlaceholder: "请先在左侧项目选择器中选择一个项目目录，然后在这里配置上下文策略。",
      projectCapabilitiesDescription:
        "项目命令与技能保存在 .ledger，仅当前项目使用；与全局同名时在 / 浮窗中覆盖全局定义。",
      projectCapabilitiesPlaceholder: "请先选择一个项目目录，然后在这里管理项目命令与技能。",
      grantsDescription: "永久允许的工具、工作区文件与连接资源；每条授权都可以单独撤销。",
      grantsPlaceholder: "请先在左侧项目选择器中选择一个项目目录，然后在这里查看项目授权。",
      endpointsDescription: "OpenAI 兼容 Chat Completions 接口；凭证写入系统钥匙串。",
      globalCapabilitiesDescription:
        "全局命令与技能保存在应用配置目录，所有项目共享。命令填入输入框，技能注入下一次 Agent 请求。",
      environmentDescription: "复用本机已安装的容器引擎；自检通过才会标记就绪。",
      environmentPlaceholder: "正在读取执行环境状态…",
      snapshotDescription: "运行前完整复制工作区，仅保留最近 20 次，更早的自动清理。",
      snapshotPlaceholder: "正在读取工作区状态…",
      languageDescription: "选择应用界面的显示语言。",
      languagePlaceholder: "正在读取语言偏好…",
    },
  },
  shell: {
    resizeLeft: "调整左栏宽度",
    resizeRight: "调整右栏宽度",
  },
  inspector: {
    noApprovals: "暂无待审批的工具调用。agent 运行需要批准时会出现在这里。",
    allowOnce: "允许一次",
    deny: "拒绝",
    noRuns: "还没有命令执行记录。agent 或手动跑的命令会出现在这里。",
    running: "运行中",
    timedOut: "超时",
    exitCode: "退出码",
    taskRerun: "任务重跑",
    noPreview: "点击文件、批次、查询或 Diff 结果来预览表格内容。",
  },
};
