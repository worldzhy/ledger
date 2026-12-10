import { LoaderCircle } from "lucide-react";
import type { ReactNode } from "react";

import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";

type ConfirmDialogProps = {
  title: string;
  description: ReactNode;
  confirmLabel: string;
  confirmingLabel: string;
  cancelLabel: string;
  closeLabel: string;
  busy?: boolean;
  onConfirm: () => void;
  onClose: () => void;
  children?: ReactNode;
};

export function ConfirmDialog({
  title,
  description,
  confirmLabel,
  confirmingLabel,
  cancelLabel,
  closeLabel,
  busy = false,
  onConfirm,
  onClose,
  children,
}: ConfirmDialogProps) {
  return (
    <Dialog
      title={title}
      closeLabel={closeLabel}
      busy={busy}
      onClose={onClose}
      footer={
        <>
          <Button type="button" variant="outline" disabled={busy} onClick={onClose}>
            {cancelLabel}
          </Button>
          <Button type="button" variant="destructive" disabled={busy} onClick={onConfirm}>
            {busy && <LoaderCircle className="animate-spin" />}
            {busy ? confirmingLabel : confirmLabel}
          </Button>
        </>
      }
    >
      <div className="space-y-3 text-sm">
        <div className="leading-6 text-muted-foreground">{description}</div>
        {children}
      </div>
    </Dialog>
  );
}
