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
