import { useId, useRef } from "react";
import { Button } from "@/components/ui/button";
import { useApplyServerLink, useServerLink } from "@/features/server/useServerLink";
import { ShareKeys } from "@/features/share/ShareKeys";
import { ShareLinks } from "@/features/share/ShareLinks";
import { SharePeople } from "@/features/share/SharePeople";
import { appShareApi } from "./appShareApi";
import { shareAccess } from "./shareAccess";

export function ShareView() {
  const headingId = useId();
  const headingRef = useRef<HTMLHeadingElement>(null);
  const link = useServerLink();
  const { refresh } = useApplyServerLink();
  const access = shareAccess(link.isSuccess ? link.data : undefined);

  function retry() {
    if (link.isFetching) return;
    void link.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  return (
    <section aria-labelledby={headingId} className="grid max-w-3xl gap-6">
      <h2 ref={headingRef} id={headingId} tabIndex={-1} className="font-heading text-lg font-semibold outline-none">
        공유·권한
      </h2>
      {link.isPending ? (
        <p aria-live="polite" className="text-sm text-muted-foreground">서버 연결 정보를 읽는 중입니다</p>
      ) : link.isError ? (
        <div className="grid justify-items-start gap-2">
          <p role="alert" className="text-sm text-destructive">
            서버 연결 정보를 읽지 못했습니다
          </p>
          <Button type="button" variant="outline" aria-disabled={link.isFetching || undefined} onClick={retry}>
            다시 시도
          </Button>
        </div>
      ) : access ? (
        <>
          <SharePeople
            api={appShareApi}
            myRole={access.role}
            onMyAccessChanged={() => void refresh()}
            queryScope={access.projectId}
          />
          {/* Why: 링크는 서버가 소유자에게만 허락한다. 관리자에게는 절을 그리지 않고 목록도 읽지 않는다. */}
          {access.role === "owner" && (
            <ShareLinks
              key={access.projectId}
              api={appShareApi}
              onMyAccessChanged={() => void refresh()}
              queryScope={access.projectId}
            />
          )}
          {/* Why: access key도 서버가 소유자에게만 허락한다. */}
          {access.role === "owner" && (
            <ShareKeys
              key={access.projectId}
              api={appShareApi}
              onMyAccessChanged={() => void refresh()}
              queryScope={access.projectId}
            />
          )}
        </>
      ) : (
        <p className="text-sm text-muted-foreground">이 프로젝트의 사람을 관리할 권한이 없습니다</p>
      )}
    </section>
  );
}
