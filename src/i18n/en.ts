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
    title: {
      project: "Project settings",
      system: "System settings",
    },
    close: "Close settings",
    tabs: {
      project: {
        connections: "Connections",
        context: "Context",
        capabilities: "Commands & skills",
        grants: "Grants",
      },
      system: {
        endpoints: "Model endpoints",
        capabilities: "Commands & skills",
        environment: "Runtime environment",
        snapshot: "Workspace snapshots",
        language: "Language",
      },
    },
    sections: {
      connectionsDescription:
        "PostgreSQL / Snowflake / S3 / HTTP / SQLite connections; credentials are stored in the system keychain.",
      connectionsPlaceholder:
        "Select a project directory from the left project picker, then configure its data connections here.",
      contextDescription:
        "Controls the file metadata and structural statistics sent to the model: CSV / Excel / JSON / PDF / Word, plus data samples and context budget. Full file content is only sent on explicit model calls and only to local or private endpoints.",
      contextPlaceholder:
        "Select a project directory from the left project picker, then configure the context policy here.",
      projectCapabilitiesDescription:
        "Project commands and skills are stored in .ledger and available only to this project; they override global definitions with the same name in the / palette.",
      projectCapabilitiesPlaceholder: "Select a project directory, then manage project commands and skills here.",
      grantsDescription:
        "Permanent approvals for tools, workspace files, and connection resources; each grant can be revoked individually.",
      grantsPlaceholder: "Select a project directory from the left project picker, then view project grants here.",
      endpointsDescription:
        "OpenAI-compatible Chat Completions endpoints; credentials are stored in the system keychain.",
      globalCapabilitiesDescription:
        "Global commands and skills are stored in the application config directory and shared across all projects. Commands are typed into the input box; skills are injected into the next agent request.",
      environmentDescription:
        "Reuses the container engine already installed on this machine; readiness is marked only after self-check passes.",
      environmentPlaceholder: "Reading runtime environment status…",
      snapshotDescription:
        "Full workspace copy taken before each run; only the most recent 20 are kept, earlier ones are cleaned up automatically.",
      snapshotPlaceholder: "Reading workspace status…",
      languageDescription: "Choose the display language for the application interface.",
      languagePlaceholder: "Reading language preference…",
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
