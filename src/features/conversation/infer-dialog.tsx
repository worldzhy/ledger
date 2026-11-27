import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { useDictionary } from "@/i18n/locale";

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
  const copy = useDictionary().conversation.infer;
  return (
    <div className="space-y-2 rounded-md border border-dashed p-3">
      <p className="text-xs text-muted-foreground">{copy.hint}</p>
      <Input
        value={path}
        placeholder={copy.pathPlaceholder}
        disabled={locked}
        spellCheck={false}
        onChange={(event) => onPathChange(event.target.value)}
      />
      <Textarea
        value={instruction}
        placeholder={copy.instructionPlaceholder}
        disabled={locked}
        onChange={(event) => onInstructionChange(event.target.value)}
      />
      <Button size="sm" disabled={locked || !path.trim() || !instruction.trim()} onClick={onSubmit}>
        {copy.submit}
      </Button>
    </div>
  );
}
