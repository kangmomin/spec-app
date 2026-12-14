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
import { createFolder, toAppError, type ErrorCode, type TreeNode } from "@/lib/ipc";
import { TextField } from "./TextField";
import { entryErrorText, invalidateTreeAndStatus, PREFIX_FORMAT_MESSAGE, PREFIX_PATTERN } from "./useTree";

export type CreateFolderDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Why: 경로는 문서 위치 기준이라서 최상위 폴더는 ""이다 */
  parentPath: string;
  onCreated?: (folder: TreeNode) => void;
  finalFocus?: () => HTMLElement | boolean;
};

export function CreateFolderDialog({ open, onOpenChange, parentPath, onCreated, finalFocus }: CreateFolderDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent showCloseButton={false} finalFocus={finalFocus}>
        <DialogHeader>
          <DialogTitle>새 폴더</DialogTitle>
          <DialogDescription>
            위치: {parentPath || "최상위"}. 접두어는 이 폴더에서 만드는 문서 ID의 앞부분입니다(예: ENR-001).
          </DialogDescription>
        </DialogHeader>
        <CreateFolderForm parentPath={parentPath} onCreated={onCreated} onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

type Field = "name" | "prefix" | "form";

function fieldOf(code: ErrorCode): Field {
  switch (code) {
    case "NAME_INVALID":
    case "PATH_EXISTS":
      return "name";
    case "PREFIX_INVALID":
    case "PREFIX_DUPLICATE":
      return "prefix";
    default:
      return "form";
  }
}

type CreateFolderFormProps = {
  parentPath: string;
  onCreated?: (folder: TreeNode) => void;
  onDone: () => void;
};

function CreateFolderForm({ parentPath, onCreated, onDone }: CreateFolderFormProps) {
  const queryClient = useQueryClient();
  const [name, setName] = useState("");
  const [prefix, setPrefix] = useState("");
  const [error, setError] = useState<{ field: Field; message: string } | null>(null);
  const [pending, setPending] = useState(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (pending) return;
    if (!PREFIX_PATTERN.test(prefix)) {
      setError({ field: "prefix", message: PREFIX_FORMAT_MESSAGE });
      return;
    }
    setPending(true);
    setError(null);
    try {
      const folder = await createFolder(parentPath, name, prefix);
      void invalidateTreeAndStatus(queryClient);
      onCreated?.(folder);
      onDone();
    } catch (e) {
      const appError = toAppError(e);
      setError({ field: fieldOf(appError.code), message: entryErrorText(appError) });
      setPending(false);
    }
  }

  const errorOf = (field: Field) => (error?.field === field ? error.message : null);

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <TextField label="폴더 이름" value={name} onChange={setName} error={errorOf("name")} />
      <TextField label="접두어" value={prefix} onChange={setPrefix} error={errorOf("prefix")} spellCheck={false} />
      {error?.field === "form" && (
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
