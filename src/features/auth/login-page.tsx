import { useState } from "react";
import { open } from "@tauri-apps/plugin-shell";

import { BrandLogo } from "@/components/brand-logo";
import { Button } from "@/components/ui/button";
import { ErrorNotice } from "@/components/ui/error-notice";
import { useDictionary } from "@/i18n/locale";
import { api, commandError, type CommandError } from "@/lib/api";

/**
 * Login gate rendered when the user is not authenticated.
 *
 * Flow:
 * 1. Click → `api.oauthStartLogin()` returns the authorize URL.
 * 2. Open that URL in the system browser.
 * 3. Wait for the deep-link event (`oauth://deep-link`) emitted by Rust.
 * 4. Forward the deep-link URL into `api.oauthHandleCallback(...)`.
 * 5. On success, the parent transitions to the main app.
 */
export function LoginPage({
  onAuthenticated,
  showExpiredNotice,
}: {
  onAuthenticated: () => void;
  showExpiredNotice: boolean;
}) {
  const dict = useDictionary().login;
  const [busy, setBusy] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<CommandError | null>(null);

  const startLogin = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await api.oauthStartLogin();
      // Open the authorize URL in the system browser.
      await open(result.authorizeUrl);
      setWaiting(true);
    } catch (caught) {
      setError(commandError(caught));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex h-screen flex-col items-center justify-center gap-6 bg-background px-6">
      <BrandLogo />
      <div className="max-w-md space-y-3 text-center">
        <h1 className="font-display text-2xl font-semibold tracking-tight text-foreground">{dict.title}</h1>
        <p className="text-sm text-muted-foreground">{dict.description}</p>
      </div>

      {showExpiredNotice && (
        <div className="w-full max-w-md">
          <ErrorNotice variant="banner" message={dict.expiredNotice} retryable={false} />
        </div>
      )}

      {error && (
        <div className="w-full max-w-md">
          <ErrorNotice
            variant="banner"
            message={error.message}
            retryable={error.retryable}
            onDismiss={() => setError(null)}
          />
        </div>
      )}

      {waiting ? (
        <Button variant="outline" size="lg" onClick={() => setWaiting(false)}>
          {dict.cancelWaiting}
        </Button>
      ) : (
        <Button onClick={startLogin} disabled={busy} size="lg">
          {busy ? dict.busy : dict.action}
        </Button>
      )}

      {waiting && <p className="text-xs text-muted-foreground">{dict.callbackFailed}</p>}

      {/* Hidden listener: the deep-link handler lives in App.tsx so it can
          drive the auth gate transition; this component only renders the
          button. */}
      <DeepLinkBridge onAuthenticated={onAuthenticated} onError={setError} />
    </div>
  );
}

/**
 * Forwards the `oauth://deep-link` event into the Rust callback command.
 *
 * Kept as a separate component so the listener lifecycle is tied to the
 * login page being mounted; unmounting the page automatically stops
 * listening.
 */
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useEffect } from "react";

/**
 * Deep-link scheme registered in `tauri.conf.json`. Only callback-shaped
 * payloads are forwarded: the event has carried non-URL completion markers
 * before, and re-entering the callback with one fails pending-flow validation.
 */
const OAUTH_CALLBACK_PREFIX = "ledger://oauth/callback";

function isOAuthCallbackUrl(payload: string): boolean {
  return payload.startsWith(OAUTH_CALLBACK_PREFIX);
}

function DeepLinkBridge({
  onAuthenticated,
  onError,
}: {
  onAuthenticated: () => void;
  onError: (error: CommandError) => void;
}) {
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    void listen<string>("oauth://deep-link", (event) => {
      const url = event.payload;
      if (!isOAuthCallbackUrl(url)) {
        return;
      }
      void (async () => {
        try {
          await api.oauthHandleCallback(url);
          if (!cancelled) onAuthenticated();
        } catch (caught) {
          if (!cancelled) onError(commandError(caught));
        }
      })();
    }).then((dispose) => {
      unlisten = dispose;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [onAuthenticated, onError]);
  return null;
}
