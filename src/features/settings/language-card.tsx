import { Globe } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useDictionary } from "@/i18n/locale";
import type { LanguagePreference } from "@/lib/generated";

type Props = {
  preference: LanguagePreference;
  disabled: boolean;
  onSelect: (preference: LanguagePreference) => void;
};

const OPTIONS: { id: LanguagePreference; key: "system" | "chinese" | "english" }[] = [
  { id: "system", key: "system" },
  { id: "chinese", key: "chinese" },
  { id: "english", key: "english" },
];

export function LanguageCard({ preference, disabled, onSelect }: Props) {
  const copy = useDictionary();
  const language = copy.settings.language;

  return (
    <div className="space-y-3">
      <div className="flex items-center gap-2 text-sm font-medium">
        <Globe className="size-4 text-muted-foreground" />
        {language.title}
      </div>
      <p className="text-xs text-muted-foreground">{language.description}</p>
      <div className="flex gap-2">
        {OPTIONS.map((option) => (
          <Button
            key={option.id}
            size="sm"
            variant={preference === option.id ? "secondary" : "ghost"}
            className="h-7 px-3 text-xs"
            disabled={disabled}
            onClick={() => onSelect(option.id)}
          >
            {language.options[option.key]}
          </Button>
        ))}
      </div>
    </div>
  );
}
