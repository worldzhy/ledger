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
  const dict = useDictionary().conversation.infer;
  return (
    <div className="space-y-2 rounded-md border border-dashed p-3">
      <p className="text-xs text-muted-foreground">{dict.hint}</p>
      <Input
        value={path}
        placeholder={dict.pathPlaceholder}
        disabled={locked}
        spellCheck={false}
        onChange={(event) => onPathChange(event.target.value)}
      />
      <Textarea
        value={instruction}
        placeholder={dict.instructionPlaceholder}
        disabled={locked}
        onChange={(event) => onInstructionChange(event.target.value)}
      />
      <Button size="sm" disabled={locked || !path.trim() || !instruction.trim()} onClick={onSubmit}>
        {dict.submit}
      </Button>
    </div>
  );
}
