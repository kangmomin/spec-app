import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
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
  toAppError,
  type AppError,
  type ServerProject,
} from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { projectRoleText } from "./roles";
import { useLogin } from "./useLogin";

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

type View = "checking" | "error" | "signedOut" | "listError" | "empty" | "form";

const EMPTY_TEXT = "프로젝트를 올리거나 초대를 기다리십시오";

type DownloadBodyProps = { busy: boolean; setBusy: (busy: boolean) => void; onClose: () => void };

function DownloadBody({ busy, setBusy, onClose }: DownloadBodyProps) {
  const formId = useId();
  // Why: 로그인 상태는 화면 밖(401, 다른 창의 로그아웃)에서 바뀐다. 대화 상자를 열 때마다 다시 읽는다.
  const account = useQuery({ queryKey: queryKeys.account, queryFn: getAccountStatus, refetchOnMount: "always" });
  const signedIn = account.data?.signedIn ?? false;
  const projects = useQuery({ queryKey: queryKeys.serverProjects, queryFn: listServerProjects, enabled: signedIn });
  const { pending: loginPending, start: beginLogin } = useLogin(account.data);
  const [loginError, setLoginError] = useState<AppError | null>(null);
  const statusRef = useRef<HTMLParagraphElement>(null);
  const retryRef = useRef<HTMLButtonElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  // Why: 로그인·다시 시도 버튼은 목록이 보이면 사라진다. 목록을 다 읽은 뒤 포커스를 목록으로 옮긴다.
  const focusAfterLoad = useRef(false);

  // Why: 다시 읽기가 실패해도 마지막 계정 상태로 진행한다. 상태를 1개로 정해 푸터·닫기 버튼이 겹치지 않게 한다.
  let view: View;
  if (account.data === undefined) view = account.isError ? "error" : "checking";
  else if (!account.data.signedIn) view = "signedOut";
  else if (projects.isError) view = "listError";
  else if (projects.data === undefined) view = "checking";
  else view = projects.data.length === 0 ? "empty" : "form";
  const loading = account.isFetching || projects.isFetching;

  useEffect(() => {
    if (!focusAfterLoad.current || loading || view === "checking" || view === "signedOut") return;
    focusAfterLoad.current = false;
    if (view === "form") bodyRef.current?.querySelector<HTMLInputElement>('input[type="radio"]')?.focus();
    else if (view === "listError") retryRef.current?.focus();
    else statusRef.current?.focus();
  }, [view, loading]);

  async function signIn() {
    if (loginPending) return;
    setLoginError(null);
    const result = await beginLogin();
    if (result.status === "done") focusAfterLoad.current = true;
    else if (result.status === "failed") setLoginError(result.error);
  }

  function retry() {
    if (projects.isFetching) return;
    focusAfterLoad.current = true;
    void projects.refetch();
  }

  let statusText = "";
  if (busy) statusText = "받는 중입니다";
  else if (loginPending) statusText = "브라우저에서 로그인하는 중입니다";
  else if (view === "checking") statusText = account.data ? "프로젝트 목록을 읽는 중입니다" : "서버 계정을 확인하는 중입니다";
  else if (view === "signedOut") statusText = "서버에 로그인하십시오";
  else if (loading) statusText = "프로젝트 목록을 읽는 중입니다";
  else if (view === "empty") statusText = EMPTY_TEXT;
  else if (view === "form") statusText = `프로젝트 ${projects.data?.length ?? 0}개`;

  const closeButton = (
    <Button type="button" variant="outline" aria-disabled={busy || undefined} onClick={() => !busy && onClose()}>
      닫기
    </Button>
  );

  return (
    <div ref={bodyRef} className="grid gap-4">
      {/* Why: 상태 문구 영역은 분기 밖에 1개만 둔다. 같은 요소의 내용만 바뀌어야 화면 읽기 프로그램이 읽는다. */}
      <p ref={statusRef} role="status" tabIndex={-1} className="min-h-5 text-sm text-muted-foreground outline-none">
        {statusText}
      </p>
      {view === "error" && (
        <p role="alert" className="text-sm text-destructive">
          서버 계정 상태를 읽지 못했습니다
        </p>
      )}
      {view === "signedOut" && loginError && (
        <p role="alert" className="text-sm text-destructive">
          {loginError.message}
        </p>
      )}
      {view === "listError" && (
        <p role="alert" className="text-sm text-destructive">
          프로젝트 목록을 읽지 못했습니다. {toAppError(projects.error).message}
        </p>
      )}
      {view === "form" && projects.data && (
        <DownloadForm id={formId} projects={projects.data} busy={busy} setBusy={setBusy} />
      )}
      <DialogFooter>
        {closeButton}
        {view === "signedOut" && (
          <Button type="button" aria-disabled={loginPending || undefined} onClick={() => void signIn()}>
            Google로 로그인
          </Button>
        )}
        {view === "listError" && (
          <Button ref={retryRef} type="button" aria-disabled={projects.isFetching || undefined} onClick={retry}>
            다시 시도
          </Button>
        )}
        {view === "form" && (
          <Button type="submit" form={formId} aria-disabled={busy || undefined}>
            받기
          </Button>
        )}
      </DialogFooter>
    </div>
  );
}

type FormError = { field: "path" | "project" | "form"; message: string };

type DownloadFormProps = {
  id: string;
  projects: ServerProject[];
  busy: boolean;
  setBusy: (busy: boolean) => void;
};

function DownloadForm({ id, projects, busy, setBusy }: DownloadFormProps) {
  const projectErrorId = `${id}-project-error`;
  const queryClient = useQueryClient();
  const switchProject = useSwitchProject();
  const fieldsetRef = useRef<HTMLFieldSetElement>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [path, setPath] = useState("");
  const [error, setError] = useState<FormError | null>(null);
  // Why: 권한이 바뀌어 목록에서 사라진 프로젝트는 고르지 않은 것으로 본다.
  const chosen = projects.some((p) => p.id === selected) ? selected : null;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    if (chosen === null) {
      setError({ field: "project", message: "받을 프로젝트를 고르십시오" });
      fieldsetRef.current?.querySelector<HTMLInputElement>('input[type="radio"]')?.focus();
      return;
    }
    setBusy(true);
    setError(null);
    const result = await switchProject(() => downloadProject(chosen, path));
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
    <form id={id} className="grid gap-4" onSubmit={(e) => void submit(e)}>
      <fieldset
        ref={fieldsetRef}
        className="grid gap-2"
        aria-describedby={error?.field === "project" ? projectErrorId : undefined}
      >
        <legend className="mb-2 text-sm font-medium">프로젝트</legend>
        {projects.map((project) => (
          <label key={project.id} className="flex items-center gap-2 rounded-lg border px-3 py-2 text-sm">
            <input
              type="radio"
              name={`${id}-project`}
              value={project.id}
              checked={chosen === project.id}
              aria-disabled={busy || undefined}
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
      {error?.field === "project" && (
        <p id={projectErrorId} role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <FolderPathField
        value={path}
        onChange={(value) => {
          setPath(value);
          setError(null);
        }}
        error={error?.field === "path" ? error.message : null}
        busy={busy}
      />
      {error?.field === "form" && (
        <p role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
    </form>
  );
}
