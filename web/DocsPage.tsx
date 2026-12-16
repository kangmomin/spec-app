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
  viewer: "읽기 전용입니다. 편집 권한이 없습니다",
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
  const checked = useRef(new Set<string>());
  if (docId !== null && entry !== null) checked.current.add(docId);
  const openId = docId !== null && tree.isSuccess && checked.current.has(docId) ? docId : null;
  const notFound = docId !== null && tree.isSuccess && openId === null;

  const refreshTree = useCallback(() => void queryClient.invalidateQueries({ queryKey: treeKey }), [queryClient, treeKey]);
  const live = useWebCollabDoc(projectId, openId, refreshTree);

  const headingRef = useRef<HTMLHeadingElement>(null);
  const focusHeading = useRef(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const leftFocus = useRef<LeftFocus>({ inside: false, idle: false });
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [loginHeld, setLoginHeld] = useState(false);
  const [copyNote, setCopyNote] = useState<string | null>(null);
  const [copyFallback, setCopyFallback] = useState<string | null>(null);
  const errorId = useId();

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
      if (restore) window.history.pushState(null, "", docUrl(projectId, latest.current.docId));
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
        window.history.pushState(null, "", docUrl(projectId, shown));
        setConfirm({
          login: false,
          proceed: () => {
            window.history.pushState(null, "", target);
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
    if (!focusHeading.current) return;
    focusHeading.current = false;
    headingRef.current?.focus();
  }, [docId]);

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

  function answer(move: boolean) {
    const current = confirm;
    setConfirm(null);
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
  const status =
    copyNote ??
    (tree.isPending
      ? TEXT.treeLoading
      : waiting && live.connection === "connecting" && !live.offline
        ? TEXT.connecting
        : waiting && live.connection === "open"
          ? TEXT.receiving
          : "");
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

  return (
    <div className="grid gap-6 lg:grid-cols-[16rem_minmax(0,1fr)]">
      <div className="grid content-start gap-4">
        <a href="/projects" className="text-sm underline underline-offset-4" onClick={backToList}>
          <span aria-hidden="true">← </span>프로젝트 목록
        </a>
        {tree.isSuccess && <DocTreeNav projectId={projectId} docs={tree.data.docs} current={docId} onOpen={openDoc} />}
      </div>
      <div className="grid min-w-0 content-start gap-4">
        <h1 ref={headingRef} tabIndex={-1} className="font-heading text-2xl font-semibold break-all outline-none">
          {shownTitle ?? "문서"}
        </h1>
        <p role="status" className="min-h-5 text-sm text-muted-foreground">
          {status}
        </p>
        <div role="alert" className="grid gap-1 text-sm text-destructive">
          {treeFailed && <p id={errorId}>{TEXT.treeFailed}</p>}
          {noAccess && <p>{TEXT.noAccess}</p>}
          {notFound && <p>{TEXT.notFound}</p>}
          {gone && <p>{GONE_TEXT[gone]}</p>}
          {live.joinRetrying && <p>{TEXT.joinRetry}</p>}
          {offline && <p>{TEXT.offline}</p>}
          {offline && live.unsaved && <p>{TEXT.unsent}</p>}
          {live.unavailable && !showBody && <p>{TEXT.unavailable}</p>}
          {live.lostChanges !== null && <p>{TEXT.lost}</p>}
          {loginHeld && <p>{TEXT.signedOut}</p>}
          {copyFallback !== null && <p>{TEXT.copyFailed}</p>}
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
          <div className="flex flex-wrap gap-2">
            {live.lostChanges !== null && (
              <>
                <Button type="button" variant="outline" onClick={() => void copy(live.lostChanges ?? "")}>
                  내 변경 복사
                </Button>
                <Button type="button" variant="outline" onClick={live.dismissLost}>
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
        )}
        {copyFallback !== null && (
          <textarea
            readOnly
            aria-label="내 변경"
            value={copyFallback}
            className="min-h-32 rounded-md border p-2 font-mono text-sm"
          />
        )}
        {tree.isSuccess && docId === null && <p className="text-sm text-muted-foreground">{TEXT.pick}</p>}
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
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{TEXT.leave}</AlertDialogTitle>
          </AlertDialogHeader>
          <AlertDialogFooter>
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
