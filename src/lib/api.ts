import { invoke } from "@tauri-apps/api/core";

import type {
  AppSnapshot,
  EngineKind,
  RunRecord,
  RunRequest,
} from "@/lib/generated";

export const api = {
  snapshot: () => invoke<AppSnapshot>("app_snapshot"),
  selectEngine: (kind: EngineKind) =>
    invoke<AppSnapshot>("select_engine", { kind }),
  prepareEnvironment: () => invoke<AppSnapshot>("prepare_environment"),
  setWorkspace: (workspace: string) =>
    invoke<AppSnapshot>("set_workspace", { workspace }),
  run: (request: RunRequest) =>
    invoke<RunRecord>("run_command", { request }),
  restoreSnapshot: (runId: string) =>
    invoke<AppSnapshot>("restore_snapshot", { runId }),
};
