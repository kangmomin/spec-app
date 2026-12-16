import { createContext, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from "react";
import { movedPath, type PathMove } from "./movedPath";
import { useFlushBeforeAction } from "./SaveFailedDialog";

export type CurrentDocValue = {
  /** Why: 프로젝트 폴더가 아니라 문서 위치 기준 경로다. Rust 명령이 문서 위치 아래에서 파일을 찾는다 */
  path: string | null;
  /** Why: 연결된 프로젝트에서는 docId가 문서의 1차 키다. 이름 변경·이동 뒤에도 같은 문서를 가리킨다 */
  docId?: string | null;
  openDoc: (path: string, docId?: string | null) => Promise<void>;
  replacePath: (oldPath: string, newPath: string) => void;
  closeDoc: () => void;
};

/** 다른 곳에서 한 번에 옮긴 문서들을 열린 문서 경로에 반영한다. 모두 옮기기 전 경로 기준이다 */
export type ApplyMoves = (moves: readonly PathMove[]) => void;

export type DocRenameValue = {
  // Why: 이름 변경 중의 본문 입력은 이전 경로에 저장되므로 편집기는 renaming이면 읽기 전용이다.
  renaming: boolean;
  beginRename: () => () => void;
};

// Why: 단위 테스트처럼 셸 밖에서 그릴 때 쓰는 기본값. 주 화면은 항상 provider 안에 있다.
const noopCurrentDoc: CurrentDocValue = {
  path: null,
  docId: null,
  openDoc: async () => {},
  replacePath: () => {},
  closeDoc: () => {},
};
const noopRename: DocRenameValue = { renaming: false, beginRename: () => () => {} };

const CurrentDocContext = createContext<CurrentDocValue>(noopCurrentDoc);
const DocRenameContext = createContext<DocRenameValue>(noopRename);
const ApplyMovesContext = createContext<ApplyMoves>(() => {});

type CurrentDocProviderProps = {
  children: ReactNode;
  // Why: 설정 화면에서 이미 열린 문서를 다시 골라도 문서 화면으로 돌아가야 한다.
  onOpen?: () => void;
};

export function CurrentDocProvider({ children, onOpen }: CurrentDocProviderProps) {
  const flushBeforeAction = useFlushBeforeAction();
  const [path, setPathState] = useState<string | null>(null);
  const [docId, setDocId] = useState<string | null>(null);
  const pathRef = useRef<string | null>(null);
  const [renaming, setRenaming] = useState(false);
  const renameDone = useRef<Promise<void> | null>(null);
  const openSeq = useRef(0);

  const setPath = useCallback((next: string | null) => {
    pathRef.current = next;
    setPathState(next);
  }, []);

  const openDoc = useCallback(
    async (next: string, nextDocId: string | null = null) => {
      const seq = ++openSeq.current;
      // Why: 이름 변경 중에 편집기가 내려가면 남은 입력을 옮기기 전 경로에 저장하려 한다.
      while (renameDone.current) await renameDone.current;
      if (seq !== openSeq.current) return;
      if (pathRef.current !== next) {
        if (!(await flushBeforeAction())) return;
        // Why: flush를 기다리는 동안 다른 문서를 골랐으면 마지막 선택을 따른다.
        if (seq !== openSeq.current) return;
        setDocId(nextDocId);
        setPath(next);
      }
      onOpen?.();
    },
    [flushBeforeAction, onOpen, setPath],
  );

  const replacePath = useCallback(
    (oldPath: string, newPath: string) => {
      const current = pathRef.current;
      if (current === oldPath) setPath(newPath);
      else if (current?.startsWith(`${oldPath}/`)) setPath(newPath + current.slice(oldPath.length));
    },
    [setPath],
  );

  const applyMoves = useCallback(
    (moves: readonly PathMove[]) => {
      const current = pathRef.current;
      if (current === null) return;
      const next = movedPath(current, moves);
      if (next !== current) setPath(next);
    },
    [setPath],
  );

  // Why: replacePath는 docId를 그대로 둔다. 같은 문서의 경로만 바뀐 것이다.
  const closeDoc = useCallback(() => {
    setDocId(null);
    setPath(null);
  }, [setPath]);

  const beginRename = useCallback(() => {
    let finish!: () => void;
    const done = new Promise<void>((resolve) => {
      finish = resolve;
    });
    renameDone.current = done;
    setRenaming(true);
    return () => {
      if (renameDone.current === done) {
        renameDone.current = null;
        setRenaming(false);
      }
      finish();
    };
  }, []);

  const value = useMemo(
    () => ({ path, docId, openDoc, replacePath, closeDoc }),
    [path, docId, openDoc, replacePath, closeDoc],
  );
  const rename = useMemo(() => ({ renaming, beginRename }), [renaming, beginRename]);

  return (
    <CurrentDocContext.Provider value={value}>
      <DocRenameContext.Provider value={rename}>
        <ApplyMovesContext.Provider value={applyMoves}>{children}</ApplyMovesContext.Provider>
      </DocRenameContext.Provider>
    </CurrentDocContext.Provider>
  );
}

export function useCurrentDoc(): CurrentDocValue {
  return useContext(CurrentDocContext);
}

export function useDocRename(): DocRenameValue {
  return useContext(DocRenameContext);
}

export function useApplyMoves(): ApplyMoves {
  return useContext(ApplyMovesContext);
}
