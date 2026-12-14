import { ChevronDownIcon } from "lucide-react";
import { useId, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { CreateProjectDialog } from "@/features/project/CreateProjectDialog";
import { OpenProjectDialog } from "@/features/project/OpenProjectDialog";
import { DocTree } from "@/features/tree/DocTree";
import type { ProjectInfo } from "@/lib/ipc";

type SidebarProps = {
  project: ProjectInfo;
  settingsOpen: boolean;
  onOpenSettings: () => void;
};

export function Sidebar({ project, settingsOpen, onOpenSettings }: SidebarProps) {
  const docsHeadingId = useId();
  const [dialog, setDialog] = useState<"create" | "open" | null>(null);
  const closeOn = (open: boolean) => {
    if (!open) setDialog(null);
  };

  return (
    <aside className="flex w-64 shrink-0 flex-col border-r bg-sidebar text-sidebar-foreground">
      <div className="border-b p-2">
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="ghost" className="w-full justify-between" />}>
            <span className="truncate">{project.name}</span>
            <ChevronDownIcon aria-hidden="true" />
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuItem onClick={() => setDialog("create")}>새 프로젝트</DropdownMenuItem>
            <DropdownMenuItem onClick={() => setDialog("open")}>프로젝트 열기</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      <section aria-labelledby={docsHeadingId} className="min-h-0 flex-1 overflow-auto p-2">
        <h2 id={docsHeadingId} className="px-2 py-1 text-xs font-medium text-muted-foreground">
          문서
        </h2>
        <DocTree />
      </section>
      <nav aria-label="메뉴" className="border-t p-2">
        <Button
          variant={settingsOpen ? "secondary" : "ghost"}
          className="w-full justify-start"
          aria-current={settingsOpen ? "page" : undefined}
          onClick={onOpenSettings}
        >
          설정
        </Button>
      </nav>
      <CreateProjectDialog open={dialog === "create"} onOpenChange={closeOn} />
      <OpenProjectDialog open={dialog === "open"} onOpenChange={closeOn} />
    </aside>
  );
}
