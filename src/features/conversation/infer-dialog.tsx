import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";

export function InferDialog({
  path,
  instruction,
  locked,
  onPathChange,
  onInstructionChange,
  onSubmit,
}: {
  path: string;
  instruction: string;
  locked: boolean;
  onPathChange: (value: string) => void;
  onInstructionChange: (value: string) => void;
  onSubmit: () => void;
}) {
  return (
    <div className="space-y-2 rounded-md border border-dashed p-3">
      <p className="text-xs text-muted-foreground">
        只分析你显式指定的工作区文件；每次调用都会单独审批，且不会在会话循环内自动触发。
      </p>
      <Input
        value={path}
        placeholder="工作区内的文件路径，例如 data/sales.csv"
        disabled={locked}
        spellCheck={false}
        onChange={(event) => onPathChange(event.target.value)}
      />
      <Textarea
        value={instruction}
        placeholder="分析要求，例如：按月份汇总销售额并给出趋势判断"
        disabled={locked}
        onChange={(event) => onInstructionChange(event.target.value)}
      />
      <Button
        size="sm"
        disabled={locked || !path.trim() || !instruction.trim()}
        onClick={onSubmit}
      >
        发起分析
      </Button>
    </div>
  );
}
