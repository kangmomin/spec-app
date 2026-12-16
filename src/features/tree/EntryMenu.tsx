import { EllipsisIcon } from "lucide-react";
import { useId, useRef } from "react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { TreeNode } from "@/lib/ipc";

export type EntryAction = "newDoc" | "newFolder" | "rename" | "move" | "delete";

type EntryMenuProps = {
  node: TreeNode;
  label: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSelect: (action: EntryAction) => void;
  getReturnElement: () => HTMLElement | null;
  /** 연결된 프로젝트에서 이 항목을 지금 바꿀 수 없는 이유. 있으면 모든 항목이 비활성이다 */
  disabledReason?: string | null;
  /** 이름 변경만 막는 이유(상위 폴더를 바꿀 수 없음). 없으면 `disabledReason`을 따른다 */
  renameDisabledReason?: string | null;
};

export function EntryMenu({
  node,
  label,
  open,
  onOpenChange,
  onSelect,
  getReturnElement,
  disabledReason = null,
  renameDisabledReason = null,
}: EntryMenuProps) {
  // Why: 항목을 고르면 대화 상자가 포커스를 받는다. 이때 메뉴가 트리 항목으로 포커스를 되돌리면 대화 상자의 포커스를 빼앗는다.
  const picked = useRef(false);
  const reasonId = useId();
  const renameReasonId = useId();
  const disabled = disabledReason !== null;
  const itemProps = disabled ? { disabled: true, "aria-describedby": reasonId } : {};
  const renameOnly = !disabled && renameDisabledReason !== null;
  const renameProps = renameOnly ? { disabled: true, "aria-describedby": renameReasonId } : itemProps;

  function pick(action: EntryAction) {
    picked.current = true;
    onSelect(action);
  }

  return (
    <DropdownMenu
      open={open}
      onOpenChange={(next) => {
        if (next) picked.current = false;
        onOpenChange(next);
      }}
    >
      {/* Why: 트리의 tab 정지점은 1개이다. 키보드 사용자는 Shift+F10으로 이 메뉴를 연다. */}
      <DropdownMenuTrigger
        tabIndex={-1}
        aria-label={`${label} 메뉴`}
        render={<Button variant="ghost" size="icon-xs" className="shrink-0 text-muted-foreground" />}
      >
        <EllipsisIcon aria-hidden="true" />
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="end"
        finalFocus={() => (picked.current ? false : (getReturnElement() ?? true))}
      >
        {/* Why: menu 안의 메뉴 아닌 글은 읽히지 않을 수 있다. 이유는 비활성 항목의 aria-describedby로만 읽는다. */}
        {disabled && (
          <p id={reasonId} aria-hidden="true" className="max-w-56 px-1.5 py-1 text-xs text-muted-foreground">
            {disabledReason}
          </p>
        )}
        {renameOnly && (
          <p id={renameReasonId} aria-hidden="true" className="max-w-56 px-1.5 py-1 text-xs text-muted-foreground">
            {renameDisabledReason}
          </p>
        )}
        {node.kind === "folder" && (
          <>
            <DropdownMenuItem {...itemProps} onClick={() => pick("newDoc")}>
              새 문서
            </DropdownMenuItem>
            <DropdownMenuItem {...itemProps} onClick={() => pick("newFolder")}>
              새 폴더
            </DropdownMenuItem>
            <DropdownMenuSeparator />
          </>
        )}
        <DropdownMenuItem {...renameProps} onClick={() => pick("rename")}>
          이름 변경
        </DropdownMenuItem>
        {node.kind === "doc" && (
          <DropdownMenuItem {...itemProps} onClick={() => pick("move")}>
            이동
          </DropdownMenuItem>
        )}
        <DropdownMenuItem
          {...itemProps}
          variant="destructive"
          className="data-[variant=destructive]:text-red-700 data-[variant=destructive]:focus:text-red-700"
          onClick={() => pick("delete")}
        >
          삭제
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
