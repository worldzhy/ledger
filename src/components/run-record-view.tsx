import * as React from "react";
import { Eye, RotateCcw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Separator } from "@/components/ui/separator";
import { api } from "@/lib/api";
import type { ArtifactPreview, OutputStream, RunRecord } from "@/lib/generated";
import {
  cacheStateLabel,
  changeLabel,
  checkStatusLabel,
  dependencyLabel,
  engineLabel,
  formatBytes,
  formatTime,
  granularityLabel,
  limitSummary,
  networkLabel,
  previewKindLabel,
  shortHash,
} from "@/lib/labels";

function Field({
  label,
  children,
  mono = false,
}: {
  label: string;
  children: React.ReactNode;
  mono?: boolean;
}) {
  return (
    <div className="space-y-1">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className={mono ? "break-all font-mono text-xs" : "text-sm"}>
        {children}
      </div>
    </div>
  );
}

function StreamBlock({
  title,
  stream,
}: {
  title: string;
  stream: OutputStream;
}) {
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        <span>{title}</span>
        <span>{formatBytes(stream.bytes)}</span>
      </div>
      {stream.inline !== null ? (
        <pre className="max-h-64 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap">
          {stream.inline.length > 0 ? stream.inline : "（无输出）"}
        </pre>
      ) : (
        <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
          内容超过 1 MiB，未通过进程间通道传输，已写入文件：
          <span className="ml-1 break-all font-mono">{stream.path}</span>
        </p>
      )}
    </div>
  );
}

function PreviewPanel({
  preview,
  onClose,
}: {
  preview: ArtifactPreview;
  onClose: () => void;
}) {
  return (
    <div className="space-y-2 rounded-md border p-3">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="break-all font-mono text-xs">{preview.path}</div>
          <div className="text-xs text-muted-foreground">
            {formatBytes(preview.bytes)}
            {preview.truncated ? " · 内容较大，仅显示开头部分" : ""}
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Badge variant="outline">{previewKindLabel(preview.kind)}</Badge>
          <Button size="sm" variant="ghost" onClick={onClose}>
            关闭
          </Button>
        </div>
      </div>
      {preview.kind === "table" ? (
        preview.headers.length === 0 ? (
          <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
            未能从该文件解析出表格内容。
          </p>
        ) : (
          <div className="max-h-80 overflow-auto rounded-md border">
            <table className="w-full text-left text-xs">
              <thead className="sticky top-0 bg-muted text-muted-foreground">
                <tr>
                  {preview.headers.map((header, index) => (
                    <th
                      key={`${header}-${index}`}
                      className="whitespace-nowrap px-3 py-2 font-medium"
                    >
                      {header}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {preview.rows.map((row, rowIndex) => (
                  <tr key={rowIndex} className="border-t">
                    {preview.headers.map((_, cellIndex) => (
                      <td
                        key={cellIndex}
                        className="whitespace-nowrap px-3 py-2 font-mono"
                      >
                        {row[cellIndex] ?? ""}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )
      ) : preview.kind === "text" ? (
        <pre className="max-h-80 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap">
          {preview.text ?? ""}
        </pre>
      ) : (
        <p className="rounded-md border border-dashed p-3 text-xs text-muted-foreground">
          二进制文件不提供预览，可通过容器代码处理。
        </p>
      )}
    </div>
  );
}

export function RunRecordView({
  record,
  disabled = false,
  onRestore,
}: {
  record: RunRecord;
  disabled?: boolean;
  onRestore?: (runId: string) => void;
}) {
  const [confirming, setConfirming] = React.useState(false);
  const [preview, setPreview] = React.useState<ArtifactPreview | null>(null);
  const [previewError, setPreviewError] = React.useState<string | null>(null);
  const [previewLoading, setPreviewLoading] = React.useState<string | null>(
    null,
  );

  React.useEffect(() => {
    setConfirming(false);
    setPreview(null);
    setPreviewError(null);
    setPreviewLoading(null);
  }, [record.id]);

  async function togglePreview(path: string) {
    if (preview?.path === path) {
      setPreview(null);
      setPreviewError(null);
      return;
    }
    setPreviewLoading(path);
    setPreviewError(null);
    try {
      setPreview(await api.readArtifact(path));
    } catch (error) {
      setPreview(null);
      setPreviewError(String(error));
    } finally {
      setPreviewLoading(null);
    }
  }

  const succeeded = record.exitCode === 0 && !record.timedOut;
  const exitBadge = record.timedOut ? (
    <Badge variant="destructive">超时</Badge>
  ) : record.exitCode === null ? (
    <Badge variant="outline">无退出码</Badge>
  ) : succeeded ? (
    <Badge variant="success">退出码 0</Badge>
  ) : (
    <Badge variant="destructive">退出码 {record.exitCode}</Badge>
  );

  return (
    <Card>
      <CardHeader>
        <div className="flex items-start justify-between gap-3">
          <div className="space-y-1">
            <CardTitle>运行记录</CardTitle>
            <CardDescription>
              {formatTime(record.startedAt)} · {record.id}
            </CardDescription>
          </div>
          <div className="flex items-center gap-2">
            {exitBadge}
            {record.verification ? (
              record.verification.passed ? (
                <Badge variant="success">校验通过</Badge>
              ) : (
                <Badge variant="destructive">结果不可信</Badge>
              )
            ) : (
              <Badge variant="outline">未配置校验</Badge>
            )}
            <Badge variant="outline">{record.durationMs} ms</Badge>
          </div>
        </div>
      </CardHeader>
      <CardContent className="space-y-4">
        {record.verification && !record.verification.passed && (
          <div className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm text-destructive">
            本次运行有{" "}
            {
              record.verification.rules.filter(
                (rule) => rule.status !== "passed",
              ).length
            }{" "}
            条对账规则未通过，结果不可作为可信结论使用。
          </div>
        )}

        <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
          <Field label="引擎">
            {engineLabel(record.engine)} {record.engineVersion}
          </Field>
          <Field label="网络">{networkLabel(record.network)}</Field>
          <Field label="资源上限">{limitSummary(record.limits)}</Field>
          <Field label="工作目录" mono>
            {record.workingDirectory}
          </Field>
          <Field label="镜像" mono>
            {record.image}
          </Field>
          <Field label="镜像摘要" mono>
            {shortHash(record.imageDigest)}
          </Field>
          <Field label="内容哈希" mono>
            {shortHash(record.contentHash)}
          </Field>
          <Field label="依赖锁哈希" mono>
            {record.dependencyLockHash
              ? shortHash(record.dependencyLockHash)
              : "未发现锁文件"}
          </Field>
        </div>

        <Field label="命令" mono>
          {record.command}
        </Field>
        <Field label="挂载" mono>
          {record.mounts
            .map(
              (mount) =>
                `${mount.hostPath} → ${mount.containerPath}${mount.readOnly ? "（只读）" : ""}`,
            )
            .join("\n")}
        </Field>
        <Field label="运行目录" mono>
          {record.runDirectory}
        </Field>

        <Separator />

        <div className="grid gap-4 lg:grid-cols-2">
          <StreamBlock title="标准输出" stream={record.stdout} />
          <StreamBlock title="标准错误" stream={record.stderr} />
        </div>

        <Separator />

        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <div className="text-sm font-medium">产物</div>
            <Badge variant="outline">{record.artifacts.length} 个文件</Badge>
          </div>
          {record.artifacts.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              本次运行没有新增或修改工作区文件。
            </p>
          ) : (
            <div className="overflow-hidden rounded-md border">
              <table className="w-full text-left text-xs">
                <thead className="bg-muted/50 text-muted-foreground">
                  <tr>
                    <th className="px-3 py-2 font-medium">路径</th>
                    <th className="px-3 py-2 font-medium">变更</th>
                    <th className="px-3 py-2 font-medium">大小</th>
                    <th className="px-3 py-2 font-medium">内容哈希</th>
                    <th className="px-3 py-2 font-medium">预览</th>
                  </tr>
                </thead>
                <tbody>
                  {record.artifacts.map((artifact) => (
                    <tr key={artifact.path} className="border-t">
                      <td className="break-all px-3 py-2 font-mono">
                        {artifact.path}
                      </td>
                      <td className="px-3 py-2">
                        {changeLabel(artifact.change)}
                      </td>
                      <td className="px-3 py-2">
                        {formatBytes(artifact.sizeBytes)}
                      </td>
                      <td className="px-3 py-2 font-mono">
                        {shortHash(artifact.contentHash)}
                      </td>
                      <td className="px-3 py-2">
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={previewLoading === artifact.path}
                          onClick={() => void togglePreview(artifact.path)}
                        >
                          <Eye />
                          {preview?.path === artifact.path
                            ? "收起"
                            : previewLoading === artifact.path
                              ? "读取中"
                              : "预览"}
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {previewError && (
            <p className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-xs text-destructive">
              预览失败：{previewError}
            </p>
          )}
          {preview && (
            <PreviewPanel preview={preview} onClose={() => setPreview(null)} />
          )}
        </div>

        {record.verification && (
          <>
            <Separator />

            <div className="space-y-2">
              <div className="flex items-center justify-between">
                <div className="text-sm font-medium">对账校验</div>
                <Badge
                  variant={
                    record.verification.passed ? "success" : "destructive"
                  }
                >
                  {record.verification.passed
                    ? `全部 ${record.verification.rules.length} 条通过`
                    : "未通过"}
                </Badge>
              </div>
              <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
                <Field label="规则文件" mono>
                  {record.verification.rulesPath}
                </Field>
                <Field label="规则哈希" mono>
                  {shortHash(record.verification.rulesHash)}
                </Field>
                <Field label="评估时间">
                  {formatTime(record.verification.evaluatedAt)}
                </Field>
                <Field label="评估耗时">
                  {record.verification.durationMs} ms
                </Field>
              </div>
              <div className="overflow-hidden rounded-md border">
                <table className="w-full text-left text-xs">
                  <thead className="bg-muted/50 text-muted-foreground">
                    <tr>
                      <th className="px-3 py-2 font-medium">#</th>
                      <th className="px-3 py-2 font-medium">规则</th>
                      <th className="px-3 py-2 font-medium">目标</th>
                      <th className="px-3 py-2 font-medium">结论</th>
                      <th className="px-3 py-2 font-medium">说明</th>
                    </tr>
                  </thead>
                  <tbody>
                    {record.verification.rules.map((rule) => (
                      <tr
                        key={`${rule.index}-${rule.rule}`}
                        className="border-t"
                      >
                        <td className="px-3 py-2">{rule.index + 1}</td>
                        <td className="px-3 py-2">{rule.rule}</td>
                        <td className="break-all px-3 py-2 font-mono">
                          {rule.target}
                        </td>
                        <td className="px-3 py-2">
                          <Badge
                            variant={
                              rule.status === "passed"
                                ? "success"
                                : rule.status === "failed"
                                  ? "destructive"
                                  : "outline"
                            }
                          >
                            {checkStatusLabel(rule.status)}
                          </Badge>
                        </td>
                        <td className="break-words px-3 py-2 text-muted-foreground">
                          {rule.detail}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          </>
        )}

        {record.dependencies && (
          <>
            <Separator />

            <div className="space-y-2">
              <div className="flex items-center justify-between">
                <div className="text-sm font-medium">依赖装配</div>
                <Badge
                  variant={
                    record.dependencies.cacheHit ? "secondary" : "success"
                  }
                >
                  {cacheStateLabel(record.dependencies.cacheHit)}
                </Badge>
              </div>
              <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
                <Field label="类型">
                  {dependencyLabel(record.dependencies.kind)}
                </Field>
                <Field label="清单" mono>
                  {record.dependencies.manifestPath}
                </Field>
                <Field label="锁文件" mono>
                  {record.dependencies.lockPath}
                </Field>
                <Field label="平台" mono>
                  {record.dependencies.platform}
                </Field>
                <Field label="包源" mono>
                  {record.dependencies.packageIndex}
                </Field>
                <Field label="锁哈希" mono>
                  {shortHash(record.dependencies.lockHash)}
                </Field>
                <Field label="缓存键" mono>
                  {shortHash(record.dependencies.cacheKey)}
                </Field>
                <Field label="装配耗时">
                  {record.dependencies.durationMs} ms
                </Field>
              </div>
              {record.dependencies.cacheHit && (
                <p className="text-xs text-muted-foreground">
                  命中缓存，本次未重新安装依赖。
                </p>
              )}
              {record.dependencies.lockLog && (
                <StreamBlock
                  title="锁文件日志"
                  stream={record.dependencies.lockLog}
                />
              )}
              {record.dependencies.installLog && (
                <StreamBlock
                  title="安装日志"
                  stream={record.dependencies.installLog}
                />
              )}
            </div>
          </>
        )}

        {record.snapshot && (
          <>
            <Separator />

            <div className="space-y-2">
              <div className="flex items-center justify-between">
                <div className="text-sm font-medium">运行前快照</div>
                <Badge variant="outline">
                  {granularityLabel(record.snapshot.granularity)}
                </Badge>
              </div>
              <div className="grid gap-4 lg:grid-cols-2">
                <Field label="快照体量">
                  {record.snapshot.fileCount} 个文件 ·{" "}
                  {formatBytes(record.snapshot.totalBytes)}
                </Field>
                <Field label="快照目录" mono>
                  {record.snapshot.path}
                </Field>
              </div>
              {confirming ? (
                <div className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3">
                  <p className="text-xs text-destructive">
                    当前工作区内容会被删除并替换为快照内容（保留 .ledger 与
                    .git），此操作不可撤销。
                  </p>
                  <div className="flex gap-2">
                    <Button
                      size="sm"
                      variant="destructive"
                      disabled={disabled}
                      onClick={() => {
                        setConfirming(false);
                        onRestore?.(record.id);
                      }}
                    >
                      确认恢复
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => setConfirming(false)}
                    >
                      取消
                    </Button>
                  </div>
                </div>
              ) : (
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <p className="text-xs text-muted-foreground">
                    恢复会把工作区还原到本次运行开始前的状态。
                  </p>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={disabled || !onRestore}
                    onClick={() => setConfirming(true)}
                  >
                    <RotateCcw />
                    恢复到此快照
                  </Button>
                </div>
              )}
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
