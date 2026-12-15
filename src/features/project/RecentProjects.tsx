import { XIcon } from "lucide-react";
import { useId } from "react";
import { Button } from "@/components/ui/button";
import { useOpenRecent, useRecentProjects, useRemoveRecent } from "./useRecentProjects";

export function RecentProjects() {
  const headingId = useId();
  const projects = useRecentProjects();
  const { open, error, pendingPath } = useOpenRecent();
  const remove = useRemoveRecent();

  if (projects.length === 0) return null;

  return (
    <section aria-labelledby={headingId} className="grid gap-2 text-left">
      <h2 id={headingId} className="text-sm font-medium text-muted-foreground">
        최근 프로젝트
      </h2>
      <ul aria-labelledby={headingId} className="grid gap-1">
        {projects.map((project) => (
          <li key={project.path} className="flex items-center gap-1">
            <Button
              variant="ghost"
              className="h-auto min-w-0 flex-1 flex-col items-start gap-0.5 py-2 text-left"
              disabled={pendingPath !== null}
              aria-label={`${project.name} 열기, ${project.path}`}
              onClick={() => void open(project)}
            >
              <span className="w-full truncate">{project.name}</span>
              <span className="w-full truncate text-xs font-normal text-muted-foreground">{project.path}</span>
            </Button>
            <Button
              variant="ghost"
              size="icon"
              aria-label={`${project.name} 목록에서 제거`}
              title={project.path}
              disabled={remove.isPending}
              onClick={() => remove.mutate(project.path)}
            >
              <XIcon aria-hidden="true" />
            </Button>
          </li>
        ))}
      </ul>
      {pendingPath !== null && (
        <p role="status" className="text-sm text-muted-foreground">
          프로젝트를 여는 중입니다
        </p>
      )}
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      {remove.isError && (
        <p role="alert" className="text-sm text-destructive">
          목록에서 제거하지 못했습니다. 다시 시도하십시오.
        </p>
      )}
    </section>
  );
}
