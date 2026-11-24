import { useEffect, useState } from "react";
import { FolderPlus, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { ConnectionsCard } from "@/features/settings/connections-card";
import { ContextPolicyCard } from "@/features/settings/context-policy-card";
import { GrantsCard } from "@/features/settings/grants-card";
import { ViewShell } from "@/features/shell/view-shell";
import { api } from "@/lib/api";
import type { AppSnapshot, ProjectPolicy } from "@/lib/generated";
import { formatBytes } from "@/lib/labels";

function projectName(path: string) {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

/**
 * Project list plus the configuration that belongs to a project: data
 * connections, context policy and grants. Every session of the project shares
 * these settings.
 */
export function ProjectsView({
  snapshot,
  disabled,
  onAdd,
  onOpen,
  onRemove,
}: {
  snapshot: AppSnapshot;
  disabled: boolean;
  onAdd: () => void;
  onOpen: (path: string) => void;
  onRemove: (path: string) => void;
}) {
  const [policy, setPolicy] = useState<ProjectPolicy | null>(null);
  const [error, setError] = useState<string | null>(null);
  const active = snapshot.workspace;

  useEffect(() => {
    if (!active) {
      setPolicy(null);
      return;
    }
    let cancelled = false;
    api
      .projectPolicy()
      .then((next) => {
        if (!cancelled) {
          setPolicy(next);
        }
      })
      .catch((caught) => {
        if (!cancelled) {
          setError(String(caught));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [active]);

  return (
    <ViewShell
      side={
        <div className="space-y-2">
          <Button size="sm" variant="outline" disabled={disabled} onClick={onAdd}>
            <FolderPlus />
            添加项目
          </Button>
          <div className="space-y-1">
            {snapshot.projects.length === 0 ? (
              <p className="rounded-md border border-dashed p-2 text-[11px] text-muted-foreground">
                还没有项目。添加一个目录作为项目，它的所有会话共享连接与规则。
              </p>
            ) : (
              snapshot.projects.map((path) => (
                <div
                  key={path}
                  className={
                    path === active
                      ? "flex items-start gap-1 rounded-md border border-primary/40 bg-primary/5 p-2"
                      : "flex items-start gap-1 rounded-md border p-2 hover:bg-accent"
                  }
                >
                  <button
                    type="button"
                    className="min-w-0 flex-1 text-left"
                    disabled={disabled}
                    title={path}
                    onClick={() => onOpen(path)}
                  >
                    <span className="block truncate text-xs font-medium">{projectName(path)}</span>
                    <span className="block truncate text-[11px] text-muted-foreground">{path}</span>
                  </button>
                  {path === active && (
                    <Badge variant="outline" className="shrink-0 text-[10px]">
                      当前
                    </Badge>
                  )}
                  <Button
                    size="icon"
                    variant="ghost"
                    className="size-6 shrink-0"
                    title="从列表移除（不删除目录）"
                    disabled={disabled}
                    onClick={() => onRemove(path)}
                  >
                    <Trash2 className="size-3.5" />
                  </Button>
                </div>
              ))
            )}
          </div>
        </div>
      }
      main={
        active ? (
          <div className="space-y-4">
            {error && (
              <div className="rounded-md border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                {error}
              </div>
            )}
            <Card>
              <CardHeader className="gap-1">
                <div className="flex flex-wrap items-center gap-2">
                  <CardTitle className="text-base">{projectName(active)}</CardTitle>
                  <Badge variant="outline">当前项目</Badge>
                </div>
                <CardDescription className="break-all font-mono text-xs">{active}</CardDescription>
              </CardHeader>
              <CardContent className="text-xs text-muted-foreground">
                {snapshot.workspaceSummary
                  ? `${snapshot.workspaceSummary.fileCount} 个文件 · ${formatBytes(snapshot.workspaceSummary.totalBytes)}`
                  : "项目目录当前不可用"}
                <span className="mx-1">·</span>
                数据连接、规则与授权属于项目，由该项目的所有会话共享。
              </CardContent>
            </Card>
            <ConnectionsCard disabled={disabled} />
            <ContextPolicyCard disabled={disabled} policy={policy} onChange={setPolicy} />
            <GrantsCard disabled={disabled} policy={policy} onChange={setPolicy} />
          </div>
        ) : (
          <Card>
            <CardHeader>
              <CardTitle className="text-base">项目管理</CardTitle>
              <CardDescription>项目就是一个工作区目录。先从左侧打开一个项目，或添加新的项目目录。</CardDescription>
            </CardHeader>
            <CardContent>
              <Button size="sm" disabled={disabled} onClick={onAdd}>
                <FolderPlus />
                添加项目
              </Button>
            </CardContent>
          </Card>
        )
      }
    />
  );
}
