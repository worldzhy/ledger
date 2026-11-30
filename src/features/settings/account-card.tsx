import { useEffect, useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { ErrorNotice } from "@/components/ui/error-notice";
import { Separator } from "@/components/ui/separator";
import { useDictionary } from "@/i18n/locale";
import type { AuthSnapshot } from "@/lib/bindings";
import { api, commandError, type CommandError } from "@/lib/api";

/**
 * Account card rendered in the System settings tab.
 *
 * Read-only display of the signed-in nightwatch identity plus a single
 * "Sign out" action. On sign-out the parent (App.tsx) reacts to the
 * `oauth://auth-expired` event emitted by Rust and renders the login page.
 */
export function AccountCard() {
  const dict = useDictionary();
  const account = dict.settings.account;

  const [snapshot, setSnapshot] = useState<AuthSnapshot | null>(null);
  const [busyLogout, setBusyLogout] = useState(false);
  const [error, setError] = useState<CommandError | null>(null);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const status = await api.oauthStatus();
        if (!cancelled) setSnapshot(status);
      } catch (caught) {
        if (!cancelled) setError(commandError(caught));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const logout = async () => {
    setBusyLogout(true);
    setError(null);
    try {
      await api.oauthLogout();
    } catch (caught) {
      setError(commandError(caught));
    } finally {
      setBusyLogout(false);
    }
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>{account.title}</CardTitle>
        <CardDescription>{account.description}</CardDescription>
      </CardHeader>
      <CardContent className="space-y-4">
        {error && (
          <ErrorNotice
            variant="banner"
            message={error.message}
            retryable={error.retryable}
            onDismiss={() => setError(null)}
          />
        )}

        <dl className="grid grid-cols-[96px_1fr] gap-y-2 text-sm">
          <dt className="text-muted-foreground">{account.signedInAs}</dt>
          <dd className="font-medium">
            {snapshot?.loggedIn ? snapshot.accountId ?? "—" : account.signedOut}
          </dd>
          {snapshot?.scope && (
            <>
              <dt className="text-muted-foreground">{account.scopeLabel}</dt>
              <dd>
                <Badge variant="secondary">{snapshot.scope}</Badge>
              </dd>
            </>
          )}
        </dl>

        <Separator />

        <div className="flex justify-end">
          <Button variant="outline" onClick={logout} disabled={busyLogout}>
            {busyLogout ? account.busyLogout : account.logout}
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}
