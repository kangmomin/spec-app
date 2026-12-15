import { ProjectStart } from "@/features/project/ProjectStart";
import { useProject } from "@/features/project/useProject";
import { useAccountChangedRefresh } from "@/features/server/useServerLink";
import { AppShell } from "@/features/shell/AppShell";
import { SaveFailedProvider } from "@/features/shell/SaveFailedDialog";

export default function App() {
  const { data: project, isPending, dataUpdatedAt } = useProject();
  useAccountChangedRefresh();
  if (isPending) return null;

  return (
    <SaveFailedProvider>
      {project ? (
        // Why: 프로젝트를 만들거나 열 때마다 셸을 새로 그려서 현재 문서와 쿼리 구독을 비운다.
        <AppShell key={dataUpdatedAt} project={project} />
      ) : (
        <ProjectStart />
      )}
    </SaveFailedProvider>
  );
}
