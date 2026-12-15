import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { DocEditor } from "@/features/editor/DocEditor";
import { useRefreshServerLinkOnOpen } from "@/features/server/useServerLink";
import { SettingsView } from "@/features/settings/SettingsView";
import type { ProjectInfo } from "@/lib/ipc";
import { CurrentDocProvider, useCurrentDoc } from "./CurrentDocContext";
import { DocHeader } from "./DocHeader";
import { takeMainFocusRequest } from "./mainFocus";
import { useFlushBeforeAction } from "./SaveFailedDialog";
import { Sidebar } from "./Sidebar";
import { useDocsChanged } from "./useDocsChanged";

type View = "doc" | "settings";

export function AppShell({ project }: { project: ProjectInfo }) {
  const [view, setView] = useState<View>("doc");
  const showDoc = useCallback(() => setView("doc"), []);

  return (
    <CurrentDocProvider onOpen={showDoc}>
      <ShellLayout project={project} view={view} onViewChange={setView} />
    </CurrentDocProvider>
  );
}

type ShellLayoutProps = {
  project: ProjectInfo;
  view: View;
  onViewChange: (view: View) => void;
};

function ShellLayout({ project, view, onViewChange }: ShellLayoutProps) {
  const { path } = useCurrentDoc();
  const flushBeforeAction = useFlushBeforeAction();
  const mainRef = useRef<HTMLElement>(null);
  useCloseGuard(flushBeforeAction);
  useDocsChanged();
  useRefreshServerLinkOnOpen(project.path);

  useEffect(() => {
    if (takeMainFocusRequest()) mainRef.current?.focus();
  }, []);

  async function openSettings() {
    if (view === "settings") return;
    if (await flushBeforeAction()) onViewChange("settings");
  }

  function backToDoc() {
    onViewChange("doc");
    // Why: 누른 버튼이 화면에서 사라지면 포커스를 잃는다. 문서 화면을 담는 주 영역으로 옮긴다.
    mainRef.current?.focus();
  }

  return (
    <div className="flex h-screen overflow-hidden bg-background text-foreground">
      <Sidebar project={project} settingsOpen={view === "settings"} onOpenSettings={() => void openSettings()} />
      <main ref={mainRef} tabIndex={-1} className="flex min-w-0 flex-1 flex-col outline-none">
        {view === "settings" ? (
          <div className="grid min-h-0 flex-1 content-start gap-4 overflow-auto p-6">
            <div>
              <Button variant="ghost" onClick={backToDoc}>
                문서로 돌아가기
              </Button>
            </div>
            <SettingsView />
          </div>
        ) : (
          <>
            <DocHeader focusAfterRecord={() => mainRef.current} />
            <div className="min-h-0 flex-1 overflow-auto">
              {path ? (
                // Why: 속성 패널의 meta와 자동 저장은 편집기가 가지므로 패널은 DocEditor 안에 둔다.
                <DocEditor key={project.path + path} path={path} />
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
