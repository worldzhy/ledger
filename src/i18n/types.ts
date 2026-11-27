/**
 * Type-safe interface copy for the ledger desktop app (ADR-017 decision four).
 *
 * `zh.ts` and `en.ts` must both satisfy this shape; a missing key is a
 * compile error rather than a silent fallback.
 */

export type AppLocale = "chinese" | "english";

export interface LanguageOptionCopy {
  /** "跟随系统" / "Follow system" */
  system: string;
  /** "中文" — self-name, shown in the picker */
  chinese: string;
  /** "English" — self-name, shown in the picker */
  english: string;
}

export interface SettingsCopy {
  language: {
    /** Section header in system settings */
    title: string;
    /** Short explanation under the picker */
    description: string;
    /** The three radio-button labels */
    options: LanguageOptionCopy;
  };
}

export interface AppCopy {
  settings: SettingsCopy;
  shell: {
    /** aria-label for the left side splitter */
    resizeLeft: string;
    /** aria-label for the right side splitter */
    resizeRight: string;
  };
  inspector: {
    /** Empty state for the approvals tab */
    noApprovals: string;
    /** Button: approve a tool call once */
    allowOnce: string;
    /** Button: deny a tool call */
    deny: string;
    /** Empty state for the runs tab */
    noRuns: string;
    /** Run status: currently running */
    running: string;
    /** Run status: timed out */
    timedOut: string;
    /** Run status: exit code (e.g. "Exit code 0") */
    exitCode: string;
    /** Badge: this run was triggered by re-running a saved task */
    taskRerun: string;
    /** Empty state for the preview tab */
    noPreview: string;
  };
}
