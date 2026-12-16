import { useQuery } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState, type MouseEvent } from "react";
import { Button } from "@/components/ui/button";
import { ReadOnlyDoc } from "@/features/editor/ReadOnlyDoc";
import { STATUS_LABELS, type DocStatus } from "@/lib/docStatus";
import { queryKeys } from "@/lib/queryKeys";
import { getSharedDoc, getSharedLink, HttpError, type SharedLink } from "./api";

type LinkPageProps = { token: string };

const RATE_LIMITED = "요청이 너무 많습니다. 잠시 뒤 다시 시도하십시오";
const LOAD_FAILED = "문서를 불러오지 못했습니다";

function docParam(): string | null {
  return new URLSearchParams(window.location.search).get("doc");
}

function httpStatus(error: unknown): number {
  return error instanceof HttpError ? error.status : 0;
}

function pad(value: number): string {
  return String(value).padStart(2, "0");
}

// Why: 서버 시각은 UTC다. 보는 사람의 지역 시각으로 보인다.
function localStamp(iso: string): string {
  const d = new Date(iso);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function statusLabel(status: string): string {
  return Object.hasOwn(STATUS_LABELS, status) ? STATUS_LABELS[status as DocStatus] : status;
}

// Why: 문서 링크는 문서 1개다. 폴더 링크는 `?doc`이 없으면 목록의 첫 문서를 연다.
function resolveDocId(data: SharedLink | undefined, requested: string | null): string | null {
  if (!data) return null;
  return (data.target.type === "folder" ? requested : null) ?? data.docs[0]?.docId ?? null;
}

function plainClick(event: MouseEvent<HTMLAnchorElement>): boolean {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
}

// Why: 링크 방문자는 로그인하지 않는다. 계정·프로젝트 API를 부르지 않고 링크 토큰으로만 읽는다.
export function LinkPage({ token }: LinkPageProps) {
  const [requested, setRequested] = useState<string | null>(docParam);
  const headingRef = useRef<HTMLHeadingElement>(null);
  // Why: 문서를 바꾸면 화면 읽기 프로그램이 알 수 있게 제목으로 포커스를 옮긴다. 처음 열 때는 옮기지 않는다.
  const focusHeading = useRef(false);
  const errorId = useId();
  const link = useQuery({ queryKey: [...queryKeys.sharedLink, token], queryFn: () => getSharedLink(token) });
  const data = link.data;
  const docs = data?.docs ?? [];
  const isFolder = data?.target.type === "folder";
  const docId = resolveDocId(data, requested);
  const shownRef = useRef({ data, docId });

  useEffect(() => {
    shownRef.current = { data, docId };
  });

  useEffect(() => {
    const onPopState = () => {
      const next = docParam();
      const current = shownRef.current;
      // Why: 보이는 문서가 그대로면 포커스를 옮기지 않는다.
      if (resolveDocId(current.data, next) !== current.docId) focusHeading.current = true;
      setRequested(next);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const entry = docs.find((d) => d.docId === docId) ?? null;
  const doc = useQuery({
    queryKey: [...queryKeys.sharedLink, token, "doc", docId],
    queryFn: () => getSharedDoc(token, docId as string),
    enabled: docId !== null,
  });

  useEffect(() => {
    if (!focusHeading.current) return;
    focusHeading.current = false;
    headingRef.current?.focus();
  }, [docId]);

  function open(event: MouseEvent<HTMLAnchorElement>, next: string) {
    // Why: 새 탭·새 창으로 여는 클릭은 브라우저에 맡긴다.
    if (!plainClick(event)) return;
    event.preventDefault();
    if (next === docId) return;
    // Why: 뒤로 가기로 앞 문서에 돌아올 수 있게 기록에 남긴다.
    window.history.pushState(null, "", `${window.location.pathname}?doc=${encodeURIComponent(next)}`);
    focusHeading.current = true;
    setRequested(next);
  }

  function retry() {
    const query = link.isError ? link : doc;
    if (query.isFetching) return;
    void query.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  const linkStatus = link.isError ? httpStatus(link.error) : null;
  const docStatus = doc.isError ? httpStatus(doc.error) : null;
  const linkError =
    linkStatus === null ? "" : linkStatus === 404 ? "링크가 유효하지 않습니다" : linkStatus === 429 ? RATE_LIMITED : LOAD_FAILED;
  const docError =
    docStatus === null ? "" : docStatus === 404 ? "이 링크로 볼 수 없는 문서입니다" : docStatus === 429 ? RATE_LIMITED : LOAD_FAILED;
  const error = linkError || docError;
  const canRetry = error === LOAD_FAILED;
  const statusLine =
    link.isFetching && !link.isSuccess
      ? "공유 문서를 읽는 중입니다"
      : doc.isFetching && !doc.isSuccess
        ? "문서를 읽는 중입니다"
        : "";
  const recordedAt = doc.data?.recordedAt ?? data?.recordedAt ?? null;
  const shown = doc.isSuccess ? doc.data : null;
  const title = shown?.title ?? entry?.title ?? "공유 문서";
  const hasList = isFolder && docs.length > 0;
  const shownTitle = shown?.title ?? null;

  // Why: 탭·기록 목록에서 어느 문서인지 알 수 있게 한다. 경로 제목(공유 문서)은 App이 정한다.
  useEffect(() => {
    if (shownTitle !== null) document.title = `${shownTitle} — 공유 문서 — spec-app`;
  }, [shownTitle]);

  return (
    <div className="grid gap-6">
      <div className="grid gap-1 text-sm">
        {/* Why: 링크 화면은 읽기 전용이라 로그인 뒤 돌아와도 편집할 수 없다. 로그인 뒤에는 프로젝트 목록으로 간다. */}
        <p>
          <a href="/login" className="underline underline-offset-4">
            로그인하고 내 프로젝트에서 여십시오
          </a>
        </p>
        {recordedAt && <p className="text-muted-foreground">마지막 기록: {localStamp(recordedAt)} 기준입니다</p>}
      </div>
      <div className={hasList ? "grid gap-8 md:grid-cols-[14rem_minmax(0,1fr)]" : "grid"}>
        {hasList && (
          <nav aria-label="문서 목록" className="text-sm">
            <ul className="grid gap-1">
              {docs.map((d) => (
                <li key={d.docId}>
                  <a
                    href={`/s/${token}?doc=${encodeURIComponent(d.docId)}`}
                    aria-current={d.docId === docId ? "page" : undefined}
                    onClick={(event) => open(event, d.docId)}
                    className="block rounded-md px-2 py-1 break-all hover:bg-muted aria-[current=page]:bg-muted aria-[current=page]:font-medium"
                  >
                    {d.title}
                    <span className="block text-xs text-muted-foreground">{d.path.replace(/\.md$/, "")}</span>
                  </a>
                </li>
              ))}
            </ul>
          </nav>
        )}
        <div className="grid min-w-0 content-start gap-4">
          <div className="grid gap-1">
            {data && <p className="text-sm text-muted-foreground">{data.projectName}</p>}
            <h1 ref={headingRef} tabIndex={-1} className="font-heading text-2xl font-semibold break-all outline-none">
              {title}
            </h1>
            {shown && (
              <dl className="flex flex-wrap gap-x-4 gap-y-1 text-sm text-muted-foreground">
                <div className="flex gap-1">
                  <dt>상태</dt>
                  <dd className="text-foreground">{statusLabel(shown.status)}</dd>
                </div>
                <div className="flex gap-1">
                  <dt>버전</dt>
                  <dd className="text-foreground">{shown.version ?? "없음"}</dd>
                </div>
              </dl>
            )}
          </div>
          <p role="status" className="min-h-5 text-sm text-muted-foreground">
            {statusLine}
          </p>
          <div role="alert" className="text-sm text-destructive">
            {error && <p id={errorId}>{error}</p>}
          </div>
          {canRetry && (
            <div>
              <Button
                type="button"
                variant="outline"
                aria-disabled={link.isFetching || doc.isFetching || undefined}
                aria-describedby={errorId}
                onClick={retry}
              >
                다시 시도
              </Button>
            </div>
          )}
          {data && docs.length === 0 && <p className="text-sm text-muted-foreground">볼 수 있는 문서가 없습니다</p>}
          {shown && <ReadOnlyDoc key={shown.docId} markdown={shown.body} />}
        </div>
      </div>
    </div>
  );
}
