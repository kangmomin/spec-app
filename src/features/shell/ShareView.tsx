import { useId } from "react";
import { useApplyServerLink, useServerLink } from "@/features/server/useServerLink";
import { SharePeople } from "@/features/share/SharePeople";
import { appShareApi } from "./appShareApi";
import { shareAccess } from "./shareAccess";

export function ShareView() {
  const headingId = useId();
  const link = useServerLink();
  const { refresh } = useApplyServerLink();
  const access = shareAccess(link.isSuccess ? link.data : undefined);

  return (
    <section aria-labelledby={headingId} className="grid max-w-3xl gap-6">
      <h2 id={headingId} className="font-heading text-lg font-semibold">
        공유·권한
      </h2>
      {link.isPending ? (
        <p className="text-sm text-muted-foreground">서버 연결 정보를 읽는 중입니다</p>
      ) : access ? (
        <SharePeople
          api={appShareApi}
          myRole={access.role}
          onMyAccessChanged={() => void refresh()}
          queryScope={access.projectId}
        />
      ) : (
        <p className="text-sm text-muted-foreground">이 프로젝트의 사람을 관리할 권한이 없습니다</p>
      )}
    </section>
  );
}
