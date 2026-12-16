import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { SyncNotices } from "@/features/collab/SyncNotices";
import { useLinkedSync, useRecordsChanged } from "@/features/collab/useSync";
import { DocEditor } from "@/features/editor/DocEditor";
import { useRefreshServerLinkOnOpen, useServerLinkChanged } from "@/features/server/useServerLink";
import { SettingsView } from "@/features/settings/SettingsView";
import type { ProjectInfo } from "@/lib/ipc";
import { CurrentDocProvider, useCurrentDoc } from "./CurrentDocContext";
import { DocHeader } from "./DocHeader";
import { takeMainFocusRequest } from "./mainFocus";
import { useFlushBeforeAction } from "./SaveFailedDialog";
import { ShareView } from "./ShareView";
import { Sidebar, type ShellView } from "./Sidebar";
import { useDocsChanged } from "./useDocsChanged";

export function AppShell({ project }: { project: ProjectInfo }) {
  const [view, setView] = useState<ShellView>("doc");
  const showDoc = useCallback(() => setView("doc"), []);

  return (
    <CurrentDocProvider onOpen={showDoc}>
      <ShellLayout project={project} view={view} onViewChange={setView} />
    </CurrentDocProvider>
  );
}

type ShellLayoutProps = {
  project: ProjectInfo;
  view: ShellView;
  onViewChange: (view: ShellView) => void;
};

function ShellLayout({ project, view, onViewChange }: ShellLayoutProps) {
  const { path, docId } = useCurrentDoc();
  const flushBeforeAction = useFlushBeforeAction();
  const mainRef = useRef<HTMLElement>(null);
  const linked = useLinkedSync() !== null;
  useCloseGuard(flushBeforeAction);
  useDocsChanged();
  useRecordsChanged();
  useServerLinkChanged();
  useRefreshServerLinkOnOpen(project.path);
  // Why: 연결된 프로젝트는 docId가 문서의 1차 키다. 이름 변경·이동으로 경로만 바뀌면 편집기를 다시 그리지 않는다.
  const editorKey = project.path + (linked && docId ? `#${docId}` : (path ?? ""));

  // Why: 셸을 새로 그린 뒤(프로젝트 전환)와 편집기를 닫은 뒤(문서 삭제·권한 없어짐) 요청이 있으면 주 영역에 포커스를 준다.
  // 요청은 경로가 바뀔 때마다 버린다. 문서를 연 경우에 쓰면 연 곳의 포커스를 빼앗는다.
  useEffect(() => {
    if (takeMainFocusRequest() && path === null) mainRef.current?.focus();
  }, [path]);

  async function openView(next: Exclude<ShellView, "doc">) {
    if (view === next) return;
    if (await flushBeforeAction()) onViewChange(next);
  }

  function backToDoc() {
    onViewChange("doc");
    // Why: 누른 버튼이 화면에서 사라지면 포커스를 잃는다. 문서 화면을 담는 주 영역으로 옮긴다.
    mainRef.current?.focus();
  }

  return (
    <div className="flex h-screen overflow-hidden bg-background text-foreground">
      <Sidebar
        project={project}
        view={view}
        onOpenSettings={() => void openView("settings")}
        onOpenShare={() => void openView("share")}
      />
      <main ref={mainRef} tabIndex={-1} className="flex min-w-0 flex-1 flex-col outline-none">
        <SyncNotices />
        {view !== "doc" ? (
          <div className="grid min-h-0 flex-1 content-start gap-4 overflow-auto p-6">
            <div>
              <Button variant="ghost" onClick={backToDoc}>
                문서로 돌아가기
              </Button>
            </div>
            {view === "settings" ? <SettingsView /> : <ShareView />}
          </div>
        ) : (
          <>
            <DocHeader focusAfterRecord={() => mainRef.current} />
            <div className="min-h-0 flex-1 overflow-auto">
              {path ? (
                // Why: 속성 패널의 meta와 자동 저장은 편집기가 가지므로 패널은 DocEditor 안에 둔다.
                <DocEditor key={editorKey} path={path} docId={docId ?? null} />
              ) : (
                <p className="p-6 text-sm text-muted-foreground">문서를 고르거나 새로 만드십시오</p>
              )}
            </div>
          </>
        )}
      </main>
    </div>
  );
}

function useCloseGuard(flushBeforeAction: () => Promise<boolean>) {
  useEffect(() => {
    const appWindow = getCurrentWindow();
    let closing = false;
    let disposed = false;
    let unlisten: (() => void) | undefined;

    void appWindow
      .onCloseRequested(async (event) => {
        // Why: Tauri가 처리기의 비동기 작업을 기다린다는 보장이 없으므로 닫기를 먼저 멈추고 직접 닫는다.
        event.preventDefault();
        if (closing) return;
        closing = true;
        try {
          if (await flushBeforeAction()) await appWindow.destroy();
        } finally {
          closing = false;
        }
      })
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [flushBeforeAction]);
}
