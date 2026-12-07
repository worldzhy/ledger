import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";

import { BrandLogo } from "@/components/brand-logo";
import { ErrorNotice } from "@/components/ui/error-notice";
import { ConversationView } from "@/features/conversation/conversation-view";
import { LoginPage } from "@/features/auth/login-page";
import type { SettingsState } from "@/features/conversation/conversation-view";
import { useDictionary, LocaleProvider } from "@/i18n/locale";
import type { AppSnapshot, RunRecord } from "@/lib/generated";
import type { AuthSnapshot } from "@/lib/bindings";
import { api, commandError, type CommandError } from "@/lib/api";

export default function App() {
  const [locale, setLocale] = useState<"chinese" | "english">("english");
  const [auth, setAuth] = useState<AuthSnapshot | null>(null);
  const [authChecked, setAuthChecked] = useState(false);

  // Auth probe runs once at startup. Until it resolves we render a blank
  // screen; the gate then decides between LoginPage and the main shell.
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const snapshot = await api.snapshot();
        if (!cancelled) {
          setLocale(snapshot.locale);
        }
      } catch {
        // Fall back to english on any error.
      }
      try {
        const status = await api.oauthStatus();
        if (!cancelled) {
          setAuth(status);
          setAuthChecked(true);
        }
      } catch {
        // Treat a probe failure as unauthenticated; the user can retry from
        // the login page.
        if (!cancelled) {
          setAuth({ loggedIn: false, accountId: null, name: null, email: null, scope: null, accessExpired: false });
          setAuthChecked(true);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  // An expired session must close the main shell immediately. Re-probing the
  // keychain here could restore `loggedIn: true` when credential deletion
  // fails, so the auth-expired event itself is the fail-closed transition.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<string>("oauth://auth-expired", (event) => {
      setAuth({
        loggedIn: false,
        accountId: null,
        name: null,
        email: null,
        scope: null,
        accessExpired: event.payload !== "logout",
      });
      setAuthChecked(true);
    }).then((dispose) => {
      unlisten = dispose;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  if (!authChecked) {
    return null;
  }

  if (!auth || !auth.loggedIn) {
    return (
      <LocaleProvider locale={locale}>
        <LoginPage
          showExpiredNotice={auth?.accessExpired ?? false}
          onAuthenticated={() => {
            void (async () => {
              try {
                setAuth(await api.oauthStatus());
              } catch {
                setAuth({
                  loggedIn: false,
                  accountId: null,
                  name: null,
                  email: null,
                  scope: null,
                  accessExpired: false,
                });
              }
            })();
          }}
        />
      </LocaleProvider>
    );
  }

  return (
    <LocaleProvider locale={locale}>
      <AppShell name={auth.name} email={auth.email} onLocaleChange={setLocale} />
    </LocaleProvider>
  );
}

function AppShell({
  name,
  email,
  onLocaleChange,
}: {
  name: string | null;
  email: string | null;
  onLocaleChange: (locale: "chinese" | "english") => void;
}) {
  const dict = useDictionary().app;
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [settingsState, setSettingsState] = useState<SettingsState>(null);
  const [inspectorTab, setInspectorTab] = useState<string | null>("approvals");

  const perform = useCallback(
    async (
      label: string,
      action: () => Promise<AppSnapshot | RunRecord | string | void>,
      options?: { banner?: boolean },
    ): Promise<string | null> => {
      setBusy(label);
      setError(null);
      setNotice(null);
      try {
        const result = await action();
        if (result && isRunRecord(result)) {
          const next = await api.snapshot();
          setSnapshot(next);
        } else if (result && typeof result !== "string") {
          setSnapshot(result);
        }
        return null;
      } catch (caught) {
        const failure = commandError(caught);
        // Errors owned by a panel are rendered there; repeating them in the
        // window banner would show the same failure twice.
        if (options?.banner !== false) {
          setError(failure);
        }
        return failure.message;
      } finally {
        setBusy(null);
      }
    },
    [],
  );

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const next = await api.snapshot();
        if (!cancelled) {
          setSnapshot(next);
          onLocaleChange(next.locale);
        }
      } catch (caught) {
        if (!cancelled) setError(commandError(caught));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [onLocaleChange]);

  // Async task runs push a completion event; refresh the snapshot to reveal
  // the new run record, and surface a failure message from the event payload.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<{ runId: string; ok: boolean; message: string | null }>("run://finished", (event) => {
      const { ok, message } = event.payload;
      void (async () => {
        try {
          setSnapshot(await api.snapshot());
        } catch {
          // Keep the current snapshot; the next user action reports failures.
        }
      })();
      if (!ok && message) {
        setError({ code: undefined, message, retryable: false });
      } else if (ok && message) {
        // A successful run that carries a transform message (e.g. "results
        // need human review") is an informational result, not an error.
        setNotice(message);
      }
    }).then((dispose) => {
      unlisten = dispose;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  const disabled = busy !== null;

  return (
    <div className="flex h-screen flex-col overflow-hidden bg-background">
      {/* Title bar: the window uses an overlay title bar, so the logo shares
          the row with the traffic lights and the strip drags the window. */}
      <header data-tauri-drag-region className="flex h-7 shrink-0 select-none items-center justify-center">
        <div className="pointer-events-none">
          <BrandLogo />
        </div>
      </header>

      <div className="relative min-h-0 flex-1">
        {/* Error / notice banners */}
        {error && (
          <div className="pointer-events-none absolute left-0 right-0 top-0 z-40">
            <ErrorNotice
              variant="banner"
              message={error.message}
              retryable={error.retryable}
              onDismiss={() => setError(null)}
            />
          </div>
        )}
        {notice && (
          <div className="pointer-events-none absolute left-0 right-0 top-0 z-40 border-b border-success/40 bg-success/5 px-4 py-2 text-sm text-success">
            {notice}
          </div>
        )}

        <div className="h-full">
          {loading ? (
            <p className="p-6 text-sm text-muted-foreground">{dict.loadingSession}</p>
          ) : (
            <ConversationView
              key={snapshot?.projectDir ?? "no-projectDir"}
              name={name}
              email={email}
              snapshot={snapshot}
              projectDir={snapshot?.projectDir ?? null}
              projects={snapshot?.projects ?? []}
              disabled={disabled}
              runs={snapshot?.runs ?? []}
              inspectorTab={inspectorTab}
              onInspectorTabChange={setInspectorTab}
              settingsState={settingsState}
              onSettingsStateChange={setSettingsState}
              onOpenRun={() => setInspectorTab("runs")}
              onSwitchProject={(path) => {
                void perform(dict.switchingProject, () => api.openProject(path));
              }}
              onCreateProject={(path, example) => perform(dict.creatingProject, () => api.createProject(path, example))}
              onReloadSnapshot={() => {
                void (async () => {
                  try {
                    setSnapshot(await api.snapshot());
                  } catch {
                    // Keep the current snapshot; the next user action reports failures.
                  }
                })();
              }}
              onRefreshSnapshot={() => {
                void perform(dict.probingEnvironment, () => api.snapshot());
              }}
              onSelectEngine={(kind) => {
                void perform(dict.switchingEngine, () => api.selectEngine(kind));
              }}
              onPrepareEnvironment={() =>
                perform(dict.buildingImage, () => api.prepareEnvironment(), { banner: false })
              }
            />
          )}
        </div>
      </div>
    </div>
  );
}

function isRunRecord(value: AppSnapshot | RunRecord | string | void): value is RunRecord {
  return !!value && typeof value !== "string" && "runDirectory" in value;
}
