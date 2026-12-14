import type { ReactNode } from "react";

export type RecordDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
};

// Phase 5.1 스텁. DocHeader(U4)가 연결하고, 구현은 U8이 한다.
export const RecordDialog: (props: RecordDialogProps) => ReactNode = () => null;
