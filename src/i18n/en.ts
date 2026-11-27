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
    connections: {
      helper:
        "Read-only connections only; SQL connections take a DSN, S3/HTTP take the connector's agreed JSON. Credentials are stored only in the system keychain.",
      empty: "No data connections configured yet.",
      labelPlaceholder: "Connection name",
      save: "Save",
      test: "Test",
      delete: "Delete",
      newConnectionLabel: "New connection",
      addConnection: "Add connection",
      busySave: "Saving connection",
      busyDelete: "Deleting connection",
      busyTest: "Testing connection",
      saveOutcome: "Connection saved; credentials are stored only in the system keychain.",
      credentialPlaceholderSuffix: "(leave empty to keep unchanged)",
    },
    contextPolicy: {
      sampleSectionTitle: "Data samples",
      sampleSectionHint:
        "Send the first few rows of each file for whitelisted columns only; columns that hit sensitive rules are automatically dropped. Only checked model endpoints receive samples — unchecking all sends nothing.",
      privateEndpoints: "Private endpoints",
      privateEndpointsHint: "localhost and intranet addresses",
      publicEndpoints: "Public endpoints",
      publicEndpointsHint: "domain and public addresses",
      noEndpoints: "Not configured yet",
      fullFileNote:
        "Full files (L4) can only be sent to localhost or private endpoints, independent of the checkboxes here.",
      rowsPerFile: "Sample rows per file (1–5)",
      whitelistColumns: "Whitelist columns",
      columnCountSuffix: "columns",
      removeColumnAria: "Remove",
      columnInputEmpty: "Type then press Enter, or paste multiple columns",
      columnInputMore: "Add more…",
      columnSeparatorsHint: "Comma, semicolon, newline, or tab separators are supported; bulk paste works.",
      budgetSectionTitle: "Context budget",
      budgetSectionHint:
        "Limit the total context per request; when exceeded, sample rows are reduced first, then file metadata is compressed to one line.",
      tokenBudget: "Token budget (0 = unlimited)",
      save: "Save context policy",
      busySave: "Saving context policy",
      saveOutcome: "Context policy saved.",
    },
    grants: {
      empty: "No permanent grants.",
      connectionGrantBadge: "Connection grant",
      allResources: "all resources",
      revoke: "Revoke",
      busyRevokeProject: "Revoking project grant",
      busyRevokeConnection: "Revoking connection grant",
    },
    modelEndpoints: {
      helper:
        "Application-level settings shared across all projects. Only OpenAI-compatible Chat Completions endpoints are supported; keys are written only to the system keychain.",
      saveChanges: "Save changes",
      empty: "No model endpoints configured yet.",
      labelPlaceholder: "Name",
      modelPlaceholder: "Model name",
      keySavedHint: "Saved",
      keyPlaceholder: "API Key",
      defaultBadge: "Default",
      test: "Test",
      remove: "Remove",
      addEndpoint: "Add endpoint",
      busySave: "Saving model settings",
      busyTest: "Testing model endpoint",
      saveOutcome: "Model settings and keys saved.",
    },
    capabilities: {
      kindCommand: "command",
      kindSkill: "skill",
      scopeProject: "Project",
      scopeGlobal: "Global",
      newDraft: "New",
      loading: "Loading…",
      emptyItems: "No",
      noDescription: "No description",
      editTitle: "Edit",
      newTitle: "New",
      nameLabel: "Name",
      namePlaceholderCommand: "e.g. weekly report summarizer",
      namePlaceholderSkill: "e.g. SQL review",
      slugLabel: "Slug",
      slugHint: "Slug allows letters, digits, hyphen and underscore; it is used as the filename and for / invocation.",
      descriptionLabel: "Description",
      descriptionPlaceholder: "Briefly describe the purpose",
      contentLabel: "Markdown content",
      contentPlaceholderCommand: "Instruction text that fills the input box when the command is selected",
      contentPlaceholderSkill: "Context injected into the next agent request when the skill is selected",
      delete: "Delete",
      deleting: "Deleting…",
      cancel: "Cancel",
      save: "Save",
      saving: "Saving…",
      saveOutcome: "saved.",
      deleteOutcome: "deleted.",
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
