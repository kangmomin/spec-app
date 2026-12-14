import type { ReactNode } from "react";
import type { DocMeta } from "@/lib/ipc";

export type PropertiesPanelProps = {
  meta: DocMeta;
  /** 사용자가 값을 바꿀 때만 부른다. 자동 저장 연결은 부모가 한다 */
  onChange: (meta: DocMeta) => void;
};

// Phase 5.1 스텁. 구현은 U7이 한다.
export const PropertiesPanel: (props: PropertiesPanelProps) => ReactNode = () => null;
