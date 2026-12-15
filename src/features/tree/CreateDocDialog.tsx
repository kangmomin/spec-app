import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useCurrentDoc } from "@/features/shell/CurrentDocContext";
import { createDoc, toAppError } from "@/lib/ipc";
import { TextField } from "./TextField";
import { entryErrorText, invalidateTreeAndStatus } from "./useTree";

export type CreateDocDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  folderPath: string;
  onCreated?: (path: string) => void;
  finalFocus?: () => HTMLElement | boolean;
};

export function CreateDocDialog({ open, onOpenChange, folderPath, onCreated, finalFocus }: CreateDocDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent showCloseButton={false} finalFocus={finalFocus}>
        <DialogHeader>
          <DialogTitle>새 문서</DialogTitle>
          <DialogDescription>위치: {folderPath || "최상위"}. 문서 ID는 자동으로 정해집니다.</DialogDescription>
        </DialogHeader>
        <CreateDocForm folderPath={folderPath} onCreated={onCreated} onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

type CreateDocFormProps = {
  folderPath: string;
  onCreated?: (path: string) => void;
  onDone: () => void;
};

function CreateDocForm({ folderPath, onCreated, onDone }: CreateDocFormProps) {
  const queryClient = useQueryClient();
  const { openDoc } = useCurrentDoc();
  const [title, setTitle] = useState("");
  const [error, setError] = useState<{ onTitle: boolean; message: string } | null>(null);
  const [pending, setPending] = useState(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      const created = await createDoc(folderPath, title);
      void invalidateTreeAndStatus(queryClient);
      onCreated?.(created.path);
      onDone();
      void openDoc(created.path, created.meta.id);
    } catch (e) {
      const appError = toAppError(e);
      const onTitle = appError.code === "NAME_INVALID" || appError.code === "PATH_EXISTS";
      setError({ onTitle, message: entryErrorText(appError) });
      setPending(false);
    }
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <TextField label="제목" value={title} onChange={setTitle} error={error?.onTitle ? error.message : null} />
      {error && !error.onTitle && (
        <p role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <DialogFooter>
        <DialogClose render={<Button type="button" variant="outline" />}>취소</DialogClose>
        <Button type="submit" disabled={pending}>
          만들기
        </Button>
      </DialogFooter>
    </form>
  );
}
