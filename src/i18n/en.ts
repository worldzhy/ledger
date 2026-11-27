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
  shell: {
    resizeLeft: "Resize left pane",
    resizeRight: "Resize right pane",
  },
  inspector: {
    noApprovals: "No tool calls waiting for approval. Agent requests that need approval will appear here.",
    allowOnce: "Allow once",
    deny: "Deny",
    noRuns: "No command runs yet. Agent or manually triggered commands will appear here.",
    running: "Running",
    timedOut: "Timed out",
    exitCode: "Exit code",
    taskRerun: "Task rerun",
    noPreview: "Click a file, batch, query, or diff result to preview its table content.",
  },
};
