import type { ReactNode } from "react";

export type CreateFolderDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 새 폴더를 만들 부모 폴더 경로. 문서 위치의 루트는 "" */
  parentPath: string;
};

// Phase 5.1 스텁. 구현은 U5가 한다.
export const CreateFolderDialog: (props: CreateFolderDialogProps) => ReactNode = () => null;
