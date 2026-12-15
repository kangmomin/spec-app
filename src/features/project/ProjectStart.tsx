import { useState } from "react";
import { Button } from "@/components/ui/button";
import { CreateProjectDialog } from "./CreateProjectDialog";
import { OpenProjectDialog } from "./OpenProjectDialog";
import { RecentProjects } from "./RecentProjects";

export function ProjectStart() {
  const [dialog, setDialog] = useState<"create" | "open" | null>(null);
  const closeOn = (open: boolean) => {
    if (!open) setDialog(null);
  };

  return (
    <main className="flex h-screen items-center justify-center bg-background p-6 text-foreground">
      <div className="grid w-full max-w-sm gap-6 text-center">
        <div className="grid gap-2">
          <h1 className="font-heading text-xl font-semibold">기획 문서</h1>
          <p className="text-sm text-muted-foreground">새 프로젝트를 만들거나 기존 프로젝트를 여십시오.</p>
        </div>
        <div className="flex justify-center gap-2">
          <Button onClick={() => setDialog("create")}>새 프로젝트</Button>
          <Button variant="outline" onClick={() => setDialog("open")}>
            프로젝트 열기
          </Button>
        </div>
        <RecentProjects />
      </div>
      <CreateProjectDialog open={dialog === "create"} onOpenChange={closeOn} />
      <OpenProjectDialog open={dialog === "open"} onOpenChange={closeOn} />
    </main>
  );
}
