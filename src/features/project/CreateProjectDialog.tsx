import { useQuery } from "@tanstack/react-query";
import { useId, useState, type FormEvent } from "react";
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { createProject, getAuthor, type ErrorCode } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { AuthorFields } from "./AuthorFields";
import { FolderPathField } from "./FolderPathField";
import { useSwitchProject } from "./useProject";

type CreateProjectDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
};

export function CreateProjectDialog({ open, onOpenChange }: CreateProjectDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent showCloseButton={false} className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>새 프로젝트</DialogTitle>
          <DialogDescription>빈 폴더를 고르고 프로젝트 이름과 접두어를 입력하십시오.</DialogDescription>
        </DialogHeader>
        <CreateProjectForm onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

type ErrorField = "path" | "name" | "prefix" | "author" | "form";
type FormError = { field: ErrorField; message: string };

const WINDOWS_ABSOLUTE_PATH = /^(?:[A-Za-z]:[\\/]|[\\/]{2})/;

function fieldOf(code: ErrorCode, path: string, name: string): ErrorField {
  switch (code) {
    // Why: Rust는 폴더 경로(절대 경로인지)를 이름보다 먼저 검사하고 둘 다 NAME_INVALID로 거부한다.
    case "NAME_INVALID":
      return WINDOWS_ABSOLUTE_PATH.test(path) && name.trim() === "" ? "name" : "path";
    case "PATH_NOT_EMPTY":
    case "NOT_FOUND":
      return "path";
    case "PREFIX_INVALID":
      return "prefix";
    case "AUTHOR_MISSING":
    case "AUTHOR_INVALID":
      return "author";
    default:
      return "form";
  }
}

function CreateProjectForm({ onDone }: { onDone: () => void }) {
  const id = useId();
  const switchProject = useSwitchProject();
  const savedAuthor = useQuery({ queryKey: queryKeys.author, queryFn: getAuthor });
  const [path, setPath] = useState("");
  const [name, setName] = useState("");
  const [prefix, setPrefix] = useState("");
  const [authorName, setAuthorName] = useState("");
  const [authorEmail, setAuthorEmail] = useState("");
  const [authorMissing, setAuthorMissing] = useState(false);
  const [error, setError] = useState<FormError | null>(null);
  const [pending, setPending] = useState(false);

  const needAuthor = savedAuthor.data === null || authorMissing;
  const errorField = error?.field ?? null;
  const nameErrorId = `${id}-name-error`;
  const prefixErrorId = `${id}-prefix-error`;
  const authorErrorId = `${id}-author-error`;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (pending) return;
    setPending(true);
    setError(null);
    const author = needAuthor ? { name: authorName, email: authorEmail } : null;
    const result = await switchProject(() => createProject(path, name, prefix, author));
    if (result.status === "done") {
      onDone();
      return;
    }
    setPending(false);
    if (result.status === "cancelled") return;
    if (result.error.code === "AUTHOR_MISSING") setAuthorMissing(true);
    setError({ field: fieldOf(result.error.code, path, name), message: result.error.message });
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <FolderPathField value={path} onChange={setPath} error={errorField === "path" ? error?.message : null} />
      <div className="grid gap-2">
        <Label htmlFor={`${id}-name`}>프로젝트 이름</Label>
        <Input
          id={`${id}-name`}
          value={name}
          onChange={(e) => setName(e.target.value)}
          autoComplete="off"
          aria-invalid={errorField === "name" ? true : undefined}
          aria-describedby={errorField === "name" ? nameErrorId : undefined}
        />
        {errorField === "name" && (
          <p id={nameErrorId} role="alert" className="text-sm text-destructive">
            {error?.message}
          </p>
        )}
      </div>
      <div className="grid gap-2">
        <Label htmlFor={`${id}-prefix`}>프로젝트 접두어</Label>
        <Input
          id={`${id}-prefix`}
          value={prefix}
          onChange={(e) => setPrefix(e.target.value)}
          autoComplete="off"
          spellCheck={false}
          aria-invalid={errorField === "prefix" ? true : undefined}
          aria-describedby={errorField === "prefix" ? prefixErrorId : undefined}
        />
        {errorField === "prefix" && (
          <p id={prefixErrorId} role="alert" className="text-sm text-destructive">
            {error?.message}
          </p>
        )}
      </div>
      {needAuthor && (
        <AuthorFields
          name={authorName}
          email={authorEmail}
          onNameChange={setAuthorName}
          onEmailChange={setAuthorEmail}
          errorId={errorField === "author" ? authorErrorId : undefined}
        />
      )}
      {errorField === "author" && (
        <p id={authorErrorId} role="alert" className="text-sm text-destructive">
          {error?.message}
        </p>
      )}
      {errorField === "form" && (
        <p role="alert" className="text-sm text-destructive">
          {error?.message}
        </p>
      )}
      {pending && (
        <p role="status" className="text-sm text-muted-foreground">
          프로젝트를 만드는 중입니다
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
