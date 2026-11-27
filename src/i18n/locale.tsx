import { createContext, useContext, useEffect, useMemo, type ReactNode } from "react";

import { en } from "./en";
import { zh } from "./zh";
import type { AppCopy, AppLocale } from "./types";

const dictionaries: Record<AppLocale, AppCopy> = { chinese: zh, english: en };

interface LocaleContextValue {
  locale: AppLocale;
  dict: AppCopy;
}

const LocaleContext = createContext<LocaleContextValue | null>(null);

type Props = {
  /** Resolved locale from the host (ADR-017 decision three). */
  locale: AppLocale;
  children: ReactNode;
};

/**
 * Provides the interface dictionary and synchronises `document.documentElement.lang`.
 *
 * The host owns locale resolution: the frontend never calls `navigator.language`
 * so the interface and the model prompt always agree (ADR-017 decision three).
 */
export function LocaleProvider({ locale, children }: Props) {
  useEffect(() => {
    document.documentElement.lang = locale === "chinese" ? "zh-CN" : "en";
  }, [locale]);

  const value = useMemo<LocaleContextValue>(() => ({ locale, dict: dictionaries[locale] }), [locale]);

  return <LocaleContext.Provider value={value}>{children}</LocaleContext.Provider>;
}

export function useLocale(): LocaleContextValue {
  const value = useContext(LocaleContext);
  if (!value) {
    throw new Error("useLocale must be used within a LocaleProvider");
  }
  return value;
}

export function useDictionary(): AppCopy {
  return useLocale().dict;
}

/**
 * Returns a time formatter bound to the active locale. Components use this
 * instead of `formatTime` from `@/lib/labels` so the displayed date follows
 * the interface language.
 */
export function useFormatTime(): (iso: string) => string {
  const locale = useLocale().locale;
  return (iso: string) => {
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) {
      return iso;
    }
    const tag = locale === "chinese" ? "zh-CN" : "en-US";
    return date.toLocaleString(tag, { hour12: false });
  };
}
