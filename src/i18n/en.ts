import type { AppCopy } from "./types";

/**
 * English dictionary. Every key must match `AppCopy` in `types.ts`.
 */
export const en: AppCopy = {
  settings: {
    language: {
      title: "Interface language",
      description: "Choose the display language for the application interface.",
      options: {
        system: "Follow system",
        chinese: "中文",
        english: "English",
      },
    },
  },
};
