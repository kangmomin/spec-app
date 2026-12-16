import { ChevronDownIcon } from "lucide-react";
import { useId, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Presence } from "@/features/collab/Presence";
import { useOpenDocPresence } from "@/features/collab/presenceStore";
import { SyncSwitch } from "@/features/collab/SyncSwitch";
import { CreateProjectDialog } from "@/features/project/CreateProjectDialog";
import { OpenProjectDialog } from "@/features/project/OpenProjectDialog";
import { useOpenRecent, useRecentProjects } from "@/features/project/useRecentProjects";
import { DownloadDialog } from "@/features/server/DownloadDialog";
import { UploadDialog } from "@/features/server/UploadDialog";
import { useServerLink } from "@/features/server/useServerLink";
import { DocTree } from "@/features/tree/DocTree";
import type { ProjectInfo } from "@/lib/ipc";
import { shareAccess } from "./shareAccess";

const MAX_MENU_RECENT = 5;

// Why: Rust의 비교와 같게 둔다. Windows 경로는 대소문자와 구분자가 달라도 같은 폴더이다.
function pathKey(path: string): string {
  return path.replaceAll("/", "\\").replace(/\\+$/, "").toLowerCase();
}

export type ShellView = "doc" | "settings" | "share";

type SidebarProps = {
  project: ProjectInfo;
  view: ShellView;
  onOpenSettings: () => void;
  onOpenShare: () => void;
};

export function Sidebar({ project, view, onOpenSettings, onOpenShare }: SidebarProps) {
  const docsHeadingId = useId();
  const presence = useOpenDocPresence();
  const [dialog, setDialog] = useState<"create" | "open" | "upload" | "download" | null>(null);
  const closeOn = (open: boolean) => {
    if (!open) setDialog(null);
  };
  const { open: openRecent, error: recentError, clearError, pendingPath } = useOpenRecent();
  const others = useRecentProjects()
    .filter((recent) => pathKey(recent.path) !== pathKey(project.path))
    .slice(0, MAX_MENU_RECENT);
  const link = useServerLink();
  // Why: 이미 올린 프로젝트(revoked 포함)는 다시 올리지 않는다. 링크를 읽지 못했으면 메뉴를 보이지 않는다.
  const canUpload = link.isSuccess && link.data === null;
  const canShare = shareAccess(link.isSuccess ? link.data : undefined) !== null;

  return (
    <aside className="flex w-64 shrink-0 flex-col border-r bg-sidebar text-sidebar-foreground">
      <div className="border-b p-2">
        {/* Why: 실패 문구가 다음 작업까지 계속 남지 않게 메뉴를 다시 열 때 지운다. */}
        <DropdownMenu onOpenChange={(open) => open && clearError()}>
          <DropdownMenuTrigger render={<Button variant="ghost" className="w-full justify-between" />}>
            <span className="truncate">{project.name}</span>
            <ChevronDownIcon aria-hidden="true" />
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuItem onClick={() => setDialog("create")}>새 프로젝트</DropdownMenuItem>
            <DropdownMenuItem onClick={() => setDialog("open")}>프로젝트 열기</DropdownMenuItem>
            <DropdownMenuSeparator />
            {canUpload && <DropdownMenuItem onClick={() => setDialog("upload")}>서버에 올리기</DropdownMenuItem>}
            <DropdownMenuItem onClick={() => setDialog("download")}>서버에서 받기</DropdownMenuItem>
            {others.length > 0 && (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuGroup>
                  <DropdownMenuLabel>최근 프로젝트</DropdownMenuLabel>
                  {others.map((recent) => (
                    <DropdownMenuItem
                      key={recent.path}
                      disabled={pendingPath !== null}
                      className="flex-col items-start gap-0.5"
                      onClick={() => void openRecent(recent)}
                    >
                      <span className="max-w-56 truncate">{recent.name}</span>
                      <span className="max-w-56 truncate text-xs text-muted-foreground">{recent.path}</span>
                    </DropdownMenuItem>
                  ))}
                </DropdownMenuGroup>
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
        {recentError && (
          <p role="alert" className="px-2 pt-2 text-sm text-destructive">
            {recentError}
          </p>
        )}
      </div>
      <SyncSwitch />
      <Presence users={presence} className="border-b px-4 py-2 text-xs text-muted-foreground" />
      <section aria-labelledby={docsHeadingId} className="min-h-0 flex-1 overflow-auto p-2">
        <h2 id={docsHeadingId} className="px-2 py-1 text-xs font-medium text-muted-foreground">
          문서
        </h2>
        <DocTree />
      </section>
      <nav aria-label="메뉴" className="grid gap-1 border-t p-2">
        {canShare && (
          <Button
            variant={view === "share" ? "secondary" : "ghost"}
            className="w-full justify-start"
            aria-current={view === "share" ? "page" : undefined}
            onClick={onOpenShare}
          >
            공유·권한
          </Button>
        )}
        <Button
          variant={view === "settings" ? "secondary" : "ghost"}
          className="w-full justify-start"
          aria-current={view === "settings" ? "page" : undefined}
          onClick={onOpenSettings}
        >
          설정
        </Button>
      </nav>
      <CreateProjectDialog open={dialog === "create"} onOpenChange={closeOn} />
      <OpenProjectDialog open={dialog === "open"} onOpenChange={closeOn} />
      <UploadDialog open={dialog === "upload"} onOpenChange={closeOn} />
      <DownloadDialog open={dialog === "download"} onOpenChange={closeOn} />
    </aside>
  );
}
