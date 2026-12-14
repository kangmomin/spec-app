import type { ReactNode } from "react";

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

// Phase 5.1 스텁. 구현은 U4가 한다.
export function CurrentDocProvider({ children }: { children: ReactNode }) {
  return <>{children}</>;
}

export function useCurrentDoc(): CurrentDocValue {
  return { path: null, openDoc: async () => {}, replacePath: () => {}, closeDoc: () => {} };
}
