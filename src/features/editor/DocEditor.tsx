import type { ReactNode } from "react";

export type DocEditorProps = {
  /** 문서 위치 기준 경로. 부모는 key를 projectPath + path로 준다 */
  path: string;
};

// Phase 5.1 스텁. 구현은 U6가 한다.
export const DocEditor: (props: DocEditorProps) => ReactNode = () => null;
