import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useId, useMemo, useRef, useState, type MouseEvent } from "react";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { CollabBody, type LeftFocus } from "@/features/collab/CollabBody";
import { PropertiesFields } from "@/features/properties/PropertiesFields";
import { collabWebExtensions } from "@/lib/collabExtensions";
import { getTree, HttpError } from "./api";
import { DocTreeNav } from "./DocTreeNav";
import { bodyMarkdown, useWebCollabDoc } from "./live/useWebCollabDoc";
import type { GoneReason } from "./live/protocol";
import { docParam, docsProjectId, docUrl, loginSearch, type Path } from "./routes";

/**
 * 화면을 떠나기 전에 묻는다. 물어야 하면 대화상자를 열고 true를 돌려준다. 사용자가 [이동]을 고르면 proceed를 부른다.
 * restore = 주소가 이미 바뀌었다(뒤로 가기). 지금 문서 주소로 되돌린다.
 */
export type LeaveGuard = (proceed: () => void, restore: boolean) => boolean;

type DocsPageProps = {
  projectId: string;
  navigate: (path: Path, search?: string) => void;
  setLeaveGuard: (guard: LeaveGuard | null) => void;
};

const TEXT = {
  treeLoading: "문서 목록을 읽는 중입니다",
  treeFailed: "문서 목록을 읽지 못했습니다",
  connecting: "연결 중입니다",
  receiving: "문서를 받는 중입니다",
  pick: "왼쪽에서 문서를 고르십시오",
  notFound: "문서를 찾을 수 없습니다",
  noAccess: "이 프로젝트를 볼 권한이 없습니다",
  offline: "서버에 연결할 수 없습니다. 다시 연결하는 중입니다",
  unsent: "보내지 않은 변경이 있습니다. 연결되면 보냅니다",
  unsentHeld: "보내지 않은 변경이 있습니다",
  viewer: "읽기 전용입니다. 편집 권한이 없습니다",
  locked: "이제 편집할 수 없습니다.",
  tooLarge: "문서가 너무 커서 더 저장할 수 없습니다",
  unavailable: "실시간 편집을 쓸 수 없습니다. 읽기 전용으로 보입니다",
  joinRetry: "문서를 열 수 없습니다. 다시 시도하는 중입니다",
  lost: "보내지 못한 변경이 있습니다",
  leave: "보내지 않은 변경이 있습니다. 이동하면 잃습니다",
  signedOut: "로그인해야 편집할 수 있습니다",
  copied: "복사했습니다",
  copyFailed: "복사하지 못했습니다. 아래 글을 직접 복사하십시오",
} as const;

const GONE_TEXT: Record<GoneReason, string> = {
  hidden: "이 문서를 볼 권한이 없어졌습니다",
  deleted: "문서가 삭제되었습니다",
  unsupported: "이 문서는 웹에서 열 수 없습니다",
};

type Confirm = { proceed: () => void; login: boolean };

// Why: "복사했습니다"가 계속 남으면 지금 일어난 일로 오해한다. 잠시 보인 뒤 지운다.
const COPY_NOTE_MS = 4000;

function plainClick(event: MouseEvent<HTMLAnchorElement>): boolean {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
}

function httpStatus(error: unknown): number {
  return error instanceof HttpError ? error.status : 0;
}

/** 웹 문서 화면: 왼쪽 트리, 가운데 실시간 본문, 오른쪽 속성 */
export function DocsPage({ projectId, navigate, setLeaveGuard }: DocsPageProps) {
  const queryClient = useQueryClient();
  const treeKey = useMemo(() => ["webTree", projectId] as const, [projectId]);
  const tree = useQuery({ queryKey: treeKey, queryFn: () => getTree(projectId) });
  const [docId, setDocId] = useState<string | null>(() => docParam(window.location.search));
  const docs = tree.data?.docs ?? null;
  const entry = docs?.find((d) => d.docId === docId) ?? null;
  // Why: 처음 열 때만 트리로 확인한다. 열린 뒤에 트리에서 빠지면 서버가 gone으로 알린다.
  // 트리를 다시 읽다 실패해도(401 포함) 문서를 닫지 않는다. 닫으면 보내지 않은 편집이 묻지 않고 사라진다.
  const checked = useRef(new Set<string>());
  if (docId !== null && entry !== null) checked.current.add(docId);
  const openId = docId !== null && checked.current.has(docId) ? docId : null;
  const notFound = docId !== null && docs !== null && openId === null;

  const refreshTree = useCallback(() => void queryClient.invalidateQueries({ queryKey: treeKey }), [queryClient, treeKey]);
  const live = useWebCollabDoc(projectId, openId, refreshTree);

  const headingRef = useRef<HTMLHeadingElement>(null);
  const focusHeading = useRef(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const leftFocus = useRef<LeftFocus>({ inside: false, idle: false });
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const moving = useRef(false);
  const [loginHeld, setLoginHeld] = useState(false);
  const [copyNote, setCopyNote] = useState<string | null>(null);
  const [copyFallback, setCopyFallback] = useState<string | null>(null);
  const errorId = useId();
  const titleId = useId();

  const dirty = live.unsaved || live.lostChanges !== null;
  const latest = useRef({ dirty, docId, doc: live.doc, lost: live.lostChanges });
  useEffect(() => {
    latest.current = { dirty, docId, doc: live.doc, lost: live.lostChanges };
  });

  const ask = useCallback((proceed: () => void, login = false): boolean => {
    if (!latest.current.dirty) return false;
    setConfirm({ proceed, login });
    return true;
  }, []);

  const goLogin = useCallback(
    () => navigate("/login", loginSearch(docUrl(projectId, latest.current.docId))),
    [navigate, projectId],
  );

  const requestLogin = useCallback(() => {
    if (!ask(goLogin, true)) goLogin();
  }, [ask, goLogin]);

  useEffect(() => {
    setLeaveGuard((proceed, restore) => {
      if (!latest.current.dirty) return false;
      // Why: 기록을 새로 쌓지 않고 지금 칸의 주소만 되돌린다. [이동]이면 부르는 쪽이 다시 바꿔 놓는다.
      if (restore) window.history.replaceState(null, "", docUrl(projectId, latest.current.docId));
      setConfirm({ proceed, login: false });
      return true;
    });
    return () => setLeaveGuard(null);
  }, [projectId, setLeaveGuard]);

  // Why: 뒤로·앞으로 가기는 주소가 이미 바뀐 뒤에 온다. 물어야 하면 주소를 지금 문서로 되돌리고 묻는다.
  useEffect(() => {
    const onPopState = () => {
      if (docsProjectId(window.location.pathname) !== projectId) return;
      const next = docParam(window.location.search);
      const shown = latest.current.docId;
      if (next === shown) return;
      const target = `${window.location.pathname}${window.location.search}`;
      const go = () => {
        focusHeading.current = true;
        setDocId(next);
      };
      if (latest.current.dirty) {
        // Why: pushState로 되돌리면 물을 때마다 기록이 쌓인다. 지금 칸의 주소만 바꿨다가 [이동]이면 원래대로 둔다.
        window.history.replaceState(null, "", docUrl(projectId, shown));
        setConfirm({
          login: false,
          proceed: () => {
            window.history.replaceState(null, "", target);
            go();
          },
        });
        return;
      }
      go();
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, [projectId]);

  useEffect(() => {
    if (!dirty) return;
    const onBeforeUnload = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => window.removeEventListener("beforeunload", onBeforeUnload);
  }, [dirty]);

  const treeStatus = tree.isError ? httpStatus(tree.error) : null;
  const signedOut = live.connection === "signedOut" || treeStatus === 401;
  useEffect(() => {
    if (signedOut) requestLogin();
  }, [signedOut, requestLogin]);

  const gone = live.docId === openId ? live.gone : null;
  useEffect(() => {
    if (gone) refreshTree();
  }, [gone, refreshTree]);

  useEffect(() => {
    setCopyNote(null);
    setCopyFallback(null);
    if (!focusHeading.current) return;
    focusHeading.current = false;
    headingRef.current?.focus();
  }, [docId]);

  useEffect(() => {
    if (copyNote === null) return;
    const timer = setTimeout(() => setCopyNote(null), COPY_NOTE_MS);
    return () => clearTimeout(timer);
  }, [copyNote]);

  const shownTitle = (live.docId === docId ? live.title : null) ?? entry?.title ?? null;
  useEffect(() => {
    if (shownTitle !== null) document.title = `${shownTitle} — 문서 — spec-app`;
  }, [shownTitle]);

  function openDoc(next: string) {
    if (next === docId) return;
    const go = () => {
      window.history.pushState(null, "", docUrl(projectId, next));
      focusHeading.current = true;
      setDocId(next);
    };
    if (!ask(go)) go();
  }

  function backToList(event: MouseEvent<HTMLAnchorElement>) {
    if (!plainClick(event)) return;
    event.preventDefault();
    const go = () => navigate("/projects");
    if (!ask(go)) go();
  }

  function retryTree() {
    if (tree.isFetching) return;
    void tree.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  async function copy(text: string) {
    setCopyFallback(null);
    try {
      await navigator.clipboard.writeText(text);
      setCopyNote(TEXT.copied);
    } catch {
      setCopyNote(null);
      setCopyFallback(text);
    }
  }

  function myChanges(): string {
    const { lost, doc } = latest.current;
    return lost ?? (doc ? bodyMarkdown(doc) : "");
  }

  function dismissLost() {
    live.dismissLost();
    // Why: 누른 버튼이 사라진다. 포커스가 문서 처음으로 가지 않게 제목으로 옮긴다.
    headingRef.current?.focus();
  }

  function answer(move: boolean) {
    const current = confirm;
    setConfirm(null);
    setCopyNote(null);
    moving.current = move;
    if (!current) return;
    if (move) {
      setLoginHeld(false);
      current.proceed();
    } else if (current.login) {
      // Why: 로그인하지 않으면 다시 연결할 수 없다. 읽기 전용으로 두고 사용자가 다시 고를 때 로그인으로 간다.
      setLoginHeld(true);
    }
  }

  const noAccess = treeStatus === 404 || live.connection === "noAccess";
  const treeFailed = tree.isError && treeStatus !== 401 && treeStatus !== 404;
  const waiting = openId !== null && live.doc === null && gone === null && !live.joinRetrying;
  const status = tree.isPending
    ? TEXT.treeLoading
    : waiting && live.connection === "connecting" && !live.offline
      ? TEXT.connecting
      : waiting && live.connection === "open"
        ? TEXT.receiving
        : "";
  const showBody = live.doc !== null && openId !== null && live.docId === openId && gone === null;
  const readOnly = !live.editable || loginHeld;
  const reason = live.tooLarge
    ? TEXT.tooLarge
    : live.unavailable
      ? TEXT.unavailable
      : live.connection === "signedOut"
        ? TEXT.signedOut
        : TEXT.viewer;
  const offline = live.offline && live.connection === "connecting";
  // Why: 다시 연결하는 동안이면 곧 보낸다고 알린다. 로그인을 미뤘거나 권한이 없으면 저절로 보내지 않으므로 짧게 알린다.
  const unsentText = !live.unsaved
    ? null
    : offline || live.unavailable
      ? TEXT.unsent
      : loginHeld || live.connection === "noAccess"
        ? TEXT.unsentHeld
        : null;

  // Why: 편집하던 문서가 읽기 전용이 되면 화면 읽기 프로그램이 이유를 한 번 읽게 한다. 처음 열 때나 서버 상태로 다시 만드는 동안은 알리지 않는다.
  const editKey = showBody ? openId : null;
  const [lockSeen, setLockSeen] = useState<{ key: string | null; editable: boolean }>({ key: null, editable: false });
  const [lockNote, setLockNote] = useState<string | null>(null);
  if (!live.resetting && (lockSeen.key !== editKey || lockSeen.editable !== live.editable)) {
    const lost = editKey !== null && lockSeen.key === editKey && lockSeen.editable && !live.editable;
    setLockSeen({ key: editKey, editable: live.editable });
    setLockNote(lost && live.connection !== "signedOut" ? `${TEXT.locked} ${reason}` : null);
  }

  const copyResult = (
    <>
      <p role="status" className="text-sm text-muted-foreground">
        {copyNote ?? ""}
      </p>
      {copyFallback !== null && (
        <div className="grid gap-2">
          <p role="alert" className="text-sm text-destructive">
            {TEXT.copyFailed}
          </p>
          <textarea
            readOnly
            aria-label="내 변경"
            value={copyFallback}
            className="min-h-32 rounded-md border p-2 font-mono text-sm"
          />
        </div>
      )}
    </>
  );

  function skipToBody(event: MouseEvent<HTMLAnchorElement>) {
    event.preventDefault();
    headingRef.current?.focus();
  }

  return (
    <div className="grid gap-6 lg:grid-cols-[16rem_minmax(0,1fr)]">
      <div className="grid content-start gap-4">
        {/* Why: 좁은 화면에서는 트리가 본문 위에 쌓인다. 키보드로 트리를 다 지나지 않고 본문으로 갈 수 있게 한다. */}
        <a
          href={`#${titleId}`}
          onClick={skipToBody}
          className="sr-only text-sm underline underline-offset-4 focus:not-sr-only lg:hidden"
        >
          본문으로 건너뛰기
        </a>
        <a href="/projects" className="text-sm underline underline-offset-4" onClick={backToList}>
          <span aria-hidden="true">← </span>프로젝트 목록
        </a>
        {docs !== null && <DocTreeNav projectId={projectId} docs={docs} current={docId} onOpen={openDoc} />}
      </div>
      <div className="grid min-w-0 content-start gap-4">
        <h1
          id={titleId}
          ref={headingRef}
          tabIndex={-1}
          className="font-heading text-2xl font-semibold break-all outline-none"
        >
          {shownTitle ?? "문서"}
        </h1>
        <p role="status" className="min-h-5 text-sm text-muted-foreground">
          {status}
        </p>
        <p role="status" className="sr-only">
          {lockNote ?? ""}
        </p>
        {/* Why: 문구가 여러 개 함께 바뀐다. 새로 생긴 문구만 읽게 한다. */}
        <div role="alert" aria-atomic="false" aria-relevant="additions text" className="grid gap-1 text-sm text-destructive">
          {treeFailed && <p id={errorId}>{TEXT.treeFailed}</p>}
          {noAccess && <p>{TEXT.noAccess}</p>}
          {notFound && <p>{TEXT.notFound}</p>}
          {gone && <p>{GONE_TEXT[gone]}</p>}
          {live.joinRetrying && <p>{TEXT.joinRetry}</p>}
          {offline && <p>{TEXT.offline}</p>}
          {unsentText !== null && <p>{unsentText}</p>}
          {live.unavailable && !showBody && <p>{TEXT.unavailable}</p>}
          {live.lostChanges !== null && <p>{TEXT.lost}</p>}
          {loginHeld && <p>{TEXT.signedOut}</p>}
        </div>
        {treeFailed && (
          <div>
            <Button
              type="button"
              variant="outline"
              aria-disabled={tree.isFetching || undefined}
              aria-describedby={errorId}
              onClick={retryTree}
            >
              다시 시도
            </Button>
          </div>
        )}
        {(live.lostChanges !== null || loginHeld) && (
          <div className="grid gap-2">
            <div className="flex flex-wrap gap-2">
              {live.lostChanges !== null && (
                <>
                  <Button type="button" variant="outline" onClick={() => void copy(live.lostChanges ?? "")}>
                    내 변경 복사
                  </Button>
                  <Button type="button" variant="outline" onClick={dismissLost}>
                    닫기
                  </Button>
                </>
              )}
              {loginHeld && (
                <>
                  {live.lostChanges === null && live.unsaved && (
                    <Button type="button" variant="outline" onClick={() => void copy(myChanges())}>
                      내 변경 복사
                    </Button>
                  )}
                  <Button type="button" onClick={requestLogin}>
                    로그인
                  </Button>
                </>
              )}
            </div>
            {/* Why: 대화상자가 열려 있으면 바깥은 읽히지 않는다. 그동안 복사 결과는 대화상자 안에 그린다. */}
            {confirm === null && copyResult}
          </div>
        )}
        {docs !== null && docId === null && <p className="text-sm text-muted-foreground">{TEXT.pick}</p>}
        {showBody && live.doc && (
          <CollabBody
            // Why: reset은 새 Y.Doc이다. Collaboration 확장은 처음 받은 문서에 묶이므로 편집기를 새로 만든다.
            key={live.doc.guid}
            doc={live.doc}
            docId={openId}
            title={live.title ?? entry?.title ?? ""}
            readOnly={readOnly}
            reason={readOnly ? reason : null}
            presence={live.presence}
            fromReset={live.source === "reset"}
            rootRef={bodyRef}
            leftFocus={leftFocus}
            extensions={collabWebExtensions}
            injectCSS={false}
            layout="columns"
            renderProperties={(meta, onChange) => (
              // Why: 웹 트리에는 볼 수 있는 문서만 있다. 숨은 문서를 없는 ID로 잘못 경고하지 않게 확인하지 않는다.
              <PropertiesFields meta={meta} onChange={onChange} knownDocIds={null} className="grid content-start gap-y-3" />
            )}
          />
        )}
      </div>
      <AlertDialog
        open={confirm !== null}
        onOpenChange={(open) => {
          if (!open) answer(false);
        }}
      >
        <AlertDialogContent
          // Why: [이동]이면 새 화면의 제목이 포커스를 받는다. 대화상자를 연 요소로 되돌리지 않는다.
          finalFocus={() => (moving.current ? (headingRef.current ?? false) : true)}
        >
          <AlertDialogHeader>
            <AlertDialogTitle>{TEXT.leave}</AlertDialogTitle>
          </AlertDialogHeader>
          {confirm?.login && copyResult}
          {/* Why: 공용 footer는 좁은 화면에서 순서를 뒤집는다. 보이는 순서와 Tab 순서를 맞춘다. */}
          <AlertDialogFooter className="flex-col">
            {confirm?.login && (
              <Button variant="outline" onClick={() => void copy(myChanges())}>
                내 변경 복사
              </Button>
            )}
            <Button variant="outline" onClick={() => answer(false)}>
              머무르기
            </Button>
            <Button onClick={() => answer(true)}>이동</Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
