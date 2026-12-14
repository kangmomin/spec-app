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
import { openProject, type AppError } from "@/lib/ipc";
import { FolderPathField } from "./FolderPathField";
import { useSwitchProject } from "./useProject";

type OpenProjectDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
};

export function OpenProjectDialog({ open, onOpenChange }: OpenProjectDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent showCloseButton={false} className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>프로젝트 열기</DialogTitle>
          <DialogDescription>이 앱으로 만든 프로젝트 폴더를 고르십시오.</DialogDescription>
        </DialogHeader>
        <OpenProjectForm onDone={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

function errorText(error: AppError): string {
  switch (error.code) {
    case "NOT_A_PROJECT":
      return "이 앱의 프로젝트가 아닙니다";
    case "CONFIG_INVALID":
      return "프로젝트 설정 파일을 읽을 수 없습니다";
    default:
      return error.message;
  }
}

function OpenProjectForm({ onDone }: { onDone: () => void }) {
  const switchProject = useSwitchProject();
  const [path, setPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (pending) return;
    setPending(true);
    setError(null);
    const result = await switchProject(() => openProject(path));
    if (result.status === "done") {
      onDone();
      return;
    }
    setPending(false);
    if (result.status === "failed") setError(errorText(result.error));
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <FolderPathField value={path} onChange={setPath} error={error} />
      {pending && (
        <p role="status" className="text-sm text-muted-foreground">
          프로젝트를 여는 중입니다
        </p>
      )}
      <DialogFooter>
        <DialogClose render={<Button type="button" variant="outline" />}>취소</DialogClose>
        <Button type="submit" disabled={pending}>
          열기
        </Button>
      </DialogFooter>
    </form>
  );
}
