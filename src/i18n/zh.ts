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
};
