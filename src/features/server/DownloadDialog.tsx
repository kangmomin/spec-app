import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useId, useState, type FormEvent, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { FolderPathField } from "@/features/project/FolderPathField";
import { openErrorText, useSwitchProject } from "@/features/project/useProject";
import { requestMainFocus } from "@/features/shell/mainFocus";
import {
  downloadProject,
  getAccountStatus,
  listServerProjects,
  login,
  toAppError,
  type AppError,
  type ServerProject,
} from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { projectRoleText } from "./roles";

export type DownloadDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
};

export function DownloadDialog({ open, onOpenChange }: DownloadDialogProps) {
  const [busy, setBusy] = useState(false);

  // Why: 받는 중에 닫으면 결과(프로젝트 전환)를 받을 곳이 없다. 끝날 때까지 Esc·닫기를 막는다.
  function changeOpen(next: boolean) {
    if (busy) return;
    onOpenChange(next);
  }

  return (
    <Dialog open={open} onOpenChange={changeOpen}>
      <DialogContent showCloseButton={false} className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>서버에서 받기</DialogTitle>
          <DialogDescription>서버의 프로젝트를 고르고 받을 빈 폴더를 고르십시오.</DialogDescription>
        </DialogHeader>
        <DownloadBody busy={busy} setBusy={setBusy} onClose={() => changeOpen(false)} />
      </DialogContent>
    </Dialog>
  );
}

type DownloadBodyProps = { busy: boolean; setBusy: (busy: boolean) => void; onClose: () => void };

function DownloadBody({ busy, setBusy, onClose }: DownloadBodyProps) {
  const queryClient = useQueryClient();
  // Why: 로그인 상태는 화면 밖(401, 다른 창의 로그아웃)에서 바뀐다. 대화 상자를 열 때마다 다시 읽는다.
  const account = useQuery({ queryKey: queryKeys.account, queryFn: getAccountStatus, refetchOnMount: "always" });
  const signedIn = account.data?.signedIn ?? false;
  const projects = useQuery({ queryKey: queryKeys.serverProjects, queryFn: listServerProjects, enabled: signedIn });
  const [loggingIn, setLoggingIn] = useState(false);
  const [loginError, setLoginError] = useState<AppError | null>(null);

  async function signIn() {
    if (loggingIn) return;
    setLoggingIn(true);
    setLoginError(null);
    try {
      queryClient.setQueryData(queryKeys.account, await login());
    } catch (e) {
      setLoginError(toAppError(e));
    } finally {
      setLoggingIn(false);
    }
  }

  let statusText = "";
  if (account.isPending) statusText = "서버 계정을 확인하는 중입니다";
  else if (loggingIn) statusText = "브라우저에서 로그인하는 중입니다";
  else if (account.data && !signedIn) statusText = "서버에 로그인하십시오";
  else if (signedIn && projects.isPending) statusText = "프로젝트 목록을 읽는 중입니다";

  const closeButton = (
    <Button type="button" variant="outline" aria-disabled={busy || undefined} onClick={() => !busy && onClose()}>
      닫기
    </Button>
  );

  return (
    <div className="grid gap-4">
      {/* Why: 상태 문구 영역은 1개만 둔다. 받는 중 문구는 폼 안의 같은 역할 영역이 알린다. */}
      {!(signedIn && projects.data && projects.data.length > 0) && (
        <p role="status" className="min-h-5 text-sm text-muted-foreground">
          {statusText}
        </p>
      )}
      {account.isError && (
        <p role="alert" className="text-sm text-destructive">
          서버 계정 상태를 읽지 못했습니다
        </p>
      )}
      {account.data && !signedIn && (
        <>
          {loginError && (
            <p role="alert" className="text-sm text-destructive">
              {loginError.message}
            </p>
          )}
          <DialogFooter>
            {closeButton}
            <Button type="button" aria-disabled={loggingIn || undefined} onClick={() => void signIn()}>
              Google로 로그인
            </Button>
          </DialogFooter>
        </>
      )}
      {signedIn && projects.isError && (
        <>
          <p role="alert" className="text-sm text-destructive">
            프로젝트 목록을 읽지 못했습니다. {toAppError(projects.error).message}
          </p>
          <DialogFooter>
            {closeButton}
            <Button
              type="button"
              aria-disabled={projects.isFetching || undefined}
              onClick={() => {
                if (!projects.isFetching) void projects.refetch();
              }}
            >
              다시 시도
            </Button>
          </DialogFooter>
        </>
      )}
      {signedIn && projects.data?.length === 0 && (
        <>
          <p className="text-sm text-muted-foreground">프로젝트를 올리거나 초대를 기다리십시오</p>
          <DialogFooter>{closeButton}</DialogFooter>
        </>
      )}
      {signedIn && projects.data && projects.data.length > 0 && (
        <DownloadForm projects={projects.data} busy={busy} setBusy={setBusy} closeButton={closeButton} />
      )}
      {(account.isPending || (signedIn && projects.isPending) || account.isError) && <DialogFooter>{closeButton}</DialogFooter>}
    </div>
  );
}

type FormError = { field: "path" | "form"; message: string };

type DownloadFormProps = {
  projects: ServerProject[];
  busy: boolean;
  setBusy: (busy: boolean) => void;
  closeButton: ReactNode;
};

function DownloadForm({ projects, busy, setBusy, closeButton }: DownloadFormProps) {
  const id = useId();
  const queryClient = useQueryClient();
  const switchProject = useSwitchProject();
  const [selected, setSelected] = useState<string | null>(null);
  const [path, setPath] = useState("");
  const [error, setError] = useState<FormError | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    if (selected === null) {
      setError({ field: "form", message: "받을 프로젝트를 고르십시오" });
      return;
    }
    setBusy(true);
    setError(null);
    const result = await switchProject(() => downloadProject(selected, path));
    setBusy(false);
    if (result.status === "done") {
      requestMainFocus();
      return;
    }
    if (result.status === "cancelled") return;
    const failure = result.error;
    switch (failure.code) {
      case "PATH_NOT_EMPTY":
      case "NOT_FOUND":
      case "NAME_INVALID":
        setError({ field: "path", message: openErrorText(failure) });
        break;
      case "FORBIDDEN":
        // Why: 목록을 연 뒤 권한이 바뀌었다. 목록을 다시 읽어 받을 수 있는 프로젝트만 보인다.
        void queryClient.invalidateQueries({ queryKey: queryKeys.serverProjects });
        setError({ field: "form", message: failure.message });
        break;
      default:
        setError({ field: "form", message: failure.message });
    }
  }

  return (
    <form className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <fieldset className="grid gap-2">
        <legend className="mb-2 text-sm font-medium">프로젝트</legend>
        {projects.map((project) => (
          <label key={project.id} className="flex items-center gap-2 rounded-lg border px-3 py-2 text-sm">
            <input
              type="radio"
              name={`${id}-project`}
              value={project.id}
              checked={selected === project.id}
              onChange={() => {
                if (busy) return;
                setSelected(project.id);
                setError(null);
              }}
            />
            <span className="min-w-0 flex-1 truncate">{project.name}</span>{" "}
            <span className="shrink-0 text-muted-foreground">{projectRoleText(project.role)}</span>
          </label>
        ))}
      </fieldset>
      <FolderPathField
        value={path}
        onChange={(value) => {
          setPath(value);
          setError(null);
        }}
        error={error?.field === "path" ? error.message : null}
        busy={busy}
      />
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {busy ? "받는 중입니다" : ""}
      </p>
      {error?.field === "form" && (
        <p role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <DialogFooter>
        {closeButton}
        <Button type="submit" aria-disabled={busy || undefined}>
          받기
        </Button>
      </DialogFooter>
    </form>
  );
}
