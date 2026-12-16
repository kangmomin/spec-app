import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, type MouseEvent } from "react";
import { Button } from "@/components/ui/button";
import { isManager } from "@/features/share/roles";
import { ShareKeys } from "@/features/share/ShareKeys";
import { ShareLinks } from "@/features/share/ShareLinks";
import { SharePeople } from "@/features/share/SharePeople";
import { queryKeys } from "@/lib/queryKeys";
import { listProjects } from "./api";
import type { Path } from "./routes";
import { webShareApi } from "./webShareApi";

type SharePageProps = { projectId: string; navigate: (path: Path) => void };

export function SharePage({ projectId, navigate }: SharePageProps) {
  // Why: 프로젝트 이름과 내 역할은 목록 API에서 찾는다. 프로젝트 1개를 읽는 API는 없다.
  const projects = useQuery({ queryKey: queryKeys.serverProjects, queryFn: listProjects });
  const api = useMemo(() => webShareApi(projectId, () => navigate("/login")), [projectId, navigate]);
  const loggedOut = projects.data === null;
  const project = projects.data?.find((p) => p.id === projectId) ?? null;
  const missing = projects.isSuccess && projects.data !== null && project === null;
  const headingRef = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    if (loggedOut) navigate("/login");
  }, [loggedOut, navigate]);

  function retry() {
    if (projects.isFetching) return;
    void projects.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  function backToList(event: MouseEvent<HTMLAnchorElement>) {
    // Why: 새 탭·새 창으로 여는 클릭은 브라우저에 맡긴다.
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    navigate("/projects");
  }

  return (
    <div className="grid gap-6">
      <div>
        <a href="/projects" className="text-sm underline underline-offset-4" onClick={backToList}>
          <span aria-hidden="true">← </span>프로젝트 목록
        </a>
      </div>
      <div className="grid gap-1">
        <h1 ref={headingRef} tabIndex={-1} className="font-heading text-2xl font-semibold outline-none">
          공유·권한
        </h1>
        {project && <p className="text-sm text-muted-foreground">{project.name}</p>}
      </div>
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {projects.isFetching && !projects.isSuccess ? "프로젝트를 확인하는 중입니다" : ""}
      </p>
      <div role="alert" className="text-sm text-destructive">
        {projects.isError && <p>프로젝트 목록을 불러오지 못했습니다</p>}
        {missing && <p>프로젝트를 찾을 수 없습니다</p>}
      </div>
      {projects.isError && (
        <div>
          <Button
            type="button"
            variant="outline"
            aria-disabled={projects.isFetching || undefined}
            onClick={retry}
          >
            다시 시도
          </Button>
        </div>
      )}
      {project &&
        (isManager(project.role) ? (
          <>
            <SharePeople
              api={api}
              myRole={project.role}
              onMyAccessChanged={() => void projects.refetch()}
              queryScope={projectId}
              headingLevel={2}
            />
            {/* Why: 링크는 서버가 소유자에게만 허락한다. 관리자에게는 절을 그리지 않고 목록도 읽지 않는다. */}
            {project.role === "owner" && (
              <ShareLinks
                api={api}
                onMyAccessChanged={() => void projects.refetch()}
                queryScope={projectId}
                headingLevel={2}
              />
            )}
            {/* Why: access key도 서버가 소유자에게만 허락한다. */}
            {project.role === "owner" && (
              <ShareKeys
                api={api}
                onMyAccessChanged={() => void projects.refetch()}
                queryScope={projectId}
                headingLevel={2}
              />
            )}
          </>
        ) : (
          <p className="text-sm text-muted-foreground">이 프로젝트의 사람을 관리할 권한이 없습니다</p>
        ))}
    </div>
  );
}
