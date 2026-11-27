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
}
