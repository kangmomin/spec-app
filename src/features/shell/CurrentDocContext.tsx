import { createContext, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from "react";
import { useFlushBeforeAction } from "./SaveFailedDialog";

export type CurrentDocValue = {
  /** 열린 문서의 경로(문서 위치 기준). 없으면 null */
  path: string | null;
  /** 자동 저장을 flush 한 다음 문서를 바꾼다. flush가 실패하면 SaveFailedDialog를 표시한다 */
  openDoc: (path: string) => Promise<void>;
  /** 이름 변경·이동 결과를 반영한다. 열린 문서가 oldPath이거나 그 아래에 있을 때만 경로를 바꾼다 */
  replacePath: (oldPath: string, newPath: string) => void;
  /** 편집기를 닫는다(열린 문서 없음) */
  closeDoc: () => void;
};

export type DocRenameValue = {
  // Why: 이름 변경 중의 본문 입력은 이전 경로에 저장되므로 편집기는 renaming이면 읽기 전용이다.
  renaming: boolean;
  beginRename: () => () => void;
};

// Why: 단위 테스트처럼 셸 밖에서 그릴 때 쓰는 기본값. 주 화면은 항상 provider 안에 있다.
const noopCurrentDoc: CurrentDocValue = {
  path: null,
  openDoc: async () => {},
  replacePath: () => {},
  closeDoc: () => {},
};
const noopRename: DocRenameValue = { renaming: false, beginRename: () => () => {} };

const CurrentDocContext = createContext<CurrentDocValue>(noopCurrentDoc);
const DocRenameContext = createContext<DocRenameValue>(noopRename);

type CurrentDocProviderProps = {
  children: ReactNode;
  // Why: 설정 화면에서 이미 열린 문서를 다시 골라도 문서 화면으로 돌아가야 한다.
  onOpen?: () => void;
};

export function CurrentDocProvider({ children, onOpen }: CurrentDocProviderProps) {
  const flushBeforeAction = useFlushBeforeAction();
  const [path, setPathState] = useState<string | null>(null);
  const pathRef = useRef<string | null>(null);
  const [renaming, setRenaming] = useState(false);
  const renameDone = useRef<Promise<void> | null>(null);
  const openSeq = useRef(0);

  const setPath = useCallback((next: string | null) => {
    pathRef.current = next;
    setPathState(next);
  }, []);

  const openDoc = useCallback(
    async (next: string) => {
      const seq = ++openSeq.current;
      // Why: 이름 변경 중에 편집기가 내려가면 남은 입력을 옮기기 전 경로에 저장하려 한다.
      while (renameDone.current) await renameDone.current;
      if (seq !== openSeq.current) return;
      if (pathRef.current !== next) {
        if (!(await flushBeforeAction())) return;
        // Why: flush를 기다리는 동안 다른 문서를 골랐으면 마지막 선택을 따른다.
        if (seq !== openSeq.current) return;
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

  const closeDoc = useCallback(() => setPath(null), [setPath]);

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

  const value = useMemo(() => ({ path, openDoc, replacePath, closeDoc }), [path, openDoc, replacePath, closeDoc]);
  const rename = useMemo(() => ({ renaming, beginRename }), [renaming, beginRename]);

  return (
    <CurrentDocContext.Provider value={value}>
      <DocRenameContext.Provider value={rename}>{children}</DocRenameContext.Provider>
    </CurrentDocContext.Provider>
  );
}

export function useCurrentDoc(): CurrentDocValue {
  return useContext(CurrentDocContext);
}

export function useDocRename(): DocRenameValue {
  return useContext(DocRenameContext);
}
