import {
  ChevronDownIcon,
  ChevronRightIcon,
  CloudOffIcon,
  FileTextIcon,
  FolderIcon,
  PlusIcon,
  TriangleAlertIcon,
} from "lucide-react";
import { useId, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { useLinkedSync, useServerActionGate } from "@/features/collab/useSync";
import { useCurrentDoc } from "@/features/shell/CurrentDocContext";
import { useStatus } from "@/features/shell/useStatus";
import { toAppError, type TreeNode } from "@/lib/ipc";
import { cn } from "@/lib/utils";
import { CreateDocDialog } from "./CreateDocDialog";
import { CreateFolderDialog } from "./CreateFolderDialog";
import { DeleteEntryDialog } from "./DeleteEntryDialog";
import { EntryMenu, type EntryAction } from "./EntryMenu";
import { MoveDialog } from "./MoveDialog";
import { RenameDialog } from "./RenameDialog";
import { ancestorsOf, covers, displayName, parentOf, useTree } from "./useTree";

type VisibleItem = { node: TreeNode; level: number };
type CreateTarget = { folderPath: string; fromMenu: boolean };

function flattenVisible(nodes: TreeNode[], expanded: ReadonlySet<string>, level = 1, out: VisibleItem[] = []) {
  for (const node of nodes) {
    out.push({ node, level });
    if (node.children && expanded.has(node.path)) flattenVisible(node.children, expanded, level + 1, out);
  }
  return out;
}

function withAncestors(expanded: ReadonlySet<string>, path: string): ReadonlySet<string> {
  const missing = ancestorsOf(path).filter((p) => !expanded.has(p));
  return missing.length === 0 ? expanded : new Set([...expanded, ...missing]);
}

function renameExpanded(expanded: ReadonlySet<string>, oldPath: string, newPath: string): ReadonlySet<string> {
  if (![...expanded].some((p) => covers(oldPath, p))) return expanded;
  return new Set([...expanded].map((p) => (covers(oldPath, p) ? newPath + p.slice(oldPath.length) : p)));
}

// Why: 닫히는 동안(애니메이션)에도 대화 상자가 대상 값을 그려야 하므로 open과 값을 따로 둔다.
function useDialogState<T>() {
  const [state, setState] = useState<{ value: T; open: boolean } | null>(null);
  return {
    value: state?.value ?? null,
    open: state?.open ?? false,
    show: (value: T) => setState({ value, open: true }),
    onOpenChange: (open: boolean) => {
      if (!open) setState((s) => s && { ...s, open: false });
    },
  };
}

export function DocTree() {
  const tree = useTree();
  const status = useStatus();
  const sync = useLinkedSync();
  const gate = useServerActionGate();
  const { path: openPath, openDoc } = useCurrentDoc();
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() =>
    openPath ? withAncestors(new Set(), openPath) : new Set(),
  );
  const [seenOpenPath, setSeenOpenPath] = useState(openPath);
  const [activePath, setActivePath] = useState<string | null>(null);
  const [menuPath, setMenuPath] = useState<string | null>(null);
  const renameDialog = useDialogState<TreeNode>();
  const moveDialog = useDialogState<TreeNode>();
  const deleteDialog = useDialogState<TreeNode>();
  const docDialog = useDialogState<CreateTarget>();
  const folderDialog = useDialogState<CreateTarget>();
  const treeRef = useRef<HTMLUListElement>(null);
  const rootReasonId = useId();
  const newDocRef = useRef<HTMLButtonElement>(null);
  const itemEls = useRef(new Map<string, HTMLElement>());
  // Why: 이름 변경·이동·삭제 뒤에는 원래 항목이 사라지므로 대화 상자가 닫힐 때 포커스할 항목을 따로 정한다.
  const focusAfterDialog = useRef<string | null>(null);

  // Why: 머리말·새 문서 등 트리 밖에서 연 문서도 보이도록 상위 폴더를 펼친다.
  if (seenOpenPath !== openPath) {
    setSeenOpenPath(openPath);
    if (openPath) setExpanded((prev) => withAncestors(prev, openPath));
  }

  const visible = useMemo(() => (tree.data ? flattenVisible(tree.data, expanded) : []), [tree.data, expanded]);
  const indexOf = useMemo(() => new Map(visible.map((item, i) => [item.node.path, i])), [visible]);
  const changed = useMemo(() => new Set(status.data?.changedDocs ?? []), [status.data]);
  const pending = useMemo(() => new Set(sync?.pendingPaths ?? []), [sync]);
  const rootBlocked = gate("");
  const pick = (path: string | null) => (path !== null && indexOf.has(path) ? path : null);
  const tabStop = pick(activePath) ?? pick(openPath) ?? visible[0]?.node.path ?? null;

  const itemEl = (path: string | null) => (path === null ? null : (itemEls.current.get(path) ?? null));
  const fallbackFocus = () =>
    treeRef.current?.querySelector<HTMLElement>('[role="treeitem"][tabindex="0"]') ?? newDocRef.current;

  function focusItem(path: string) {
    setActivePath(path);
    itemEl(path)?.focus();
  }

  function toggle(path: string, open?: boolean) {
    setExpanded((prev) => {
      const want = open ?? !prev.has(path);
      if (want === prev.has(path)) return prev;
      const next = new Set(prev);
      if (want) next.add(path);
      else next.delete(path);
      return next;
    });
  }

  function activate(node: TreeNode) {
    setActivePath(node.path);
    if (node.kind === "folder") toggle(node.path);
    else void openDoc(node.path, node.id);
  }

  function openMenu(path: string) {
    setActivePath(path);
    setMenuPath(path);
  }

  function itemFromEvent(event: { target: EventTarget; currentTarget: Element }): VisibleItem | null {
    const target = event.target as Element;
    // Why: 메뉴와 대화 상자는 포털이지만 React 이벤트는 이 트리까지 올라온다. DOM 안의 이벤트만 처리한다.
    if (!event.currentTarget.contains(target)) return null;
    const path = target.closest<HTMLElement>('[role="treeitem"]')?.dataset.path;
    const index = path === undefined ? undefined : indexOf.get(path);
    return index === undefined ? null : visible[index];
  }

  function onClick(event: MouseEvent<HTMLUListElement>) {
    if ((event.target as Element).closest("button")) return;
    const item = itemFromEvent(event);
    if (item) activate(item.node);
  }

  function onContextMenu(event: MouseEvent<HTMLUListElement>) {
    const item = itemFromEvent(event);
    if (!item) return;
    event.preventDefault();
    openMenu(item.node.path);
  }

  function onKeyDown(event: KeyboardEvent<HTMLUListElement>) {
    if ((event.target as Element).getAttribute("role") !== "treeitem") return;
    const item = itemFromEvent(event);
    if (!item) return;
    const index = indexOf.get(item.node.path) ?? 0;
    const { node } = item;
    const isOpen = node.kind === "folder" && expanded.has(node.path);

    if ((event.key === "F10" && event.shiftKey) || event.key === "ContextMenu") {
      openMenu(node.path);
    } else if (event.key === "ArrowDown") {
      if (index + 1 < visible.length) focusItem(visible[index + 1].node.path);
    } else if (event.key === "ArrowUp") {
      if (index > 0) focusItem(visible[index - 1].node.path);
    } else if (event.key === "Home") {
      focusItem(visible[0].node.path);
    } else if (event.key === "End") {
      focusItem(visible[visible.length - 1].node.path);
    } else if (event.key === "ArrowRight") {
      if (node.kind === "folder" && !isOpen) toggle(node.path, true);
      else if (isOpen && node.children?.length) focusItem(visible[index + 1].node.path);
    } else if (event.key === "ArrowLeft") {
      if (isOpen) toggle(node.path, false);
      else if (parentOf(node.path)) focusItem(parentOf(node.path));
    } else if (event.key === "Enter") {
      activate(node);
    } else {
      return;
    }
    event.preventDefault();
  }

  function onMenuSelect(node: TreeNode, action: EntryAction) {
    focusAfterDialog.current = null;
    if (action === "newDoc") docDialog.show({ folderPath: node.path, fromMenu: true });
    else if (action === "newFolder") folderDialog.show({ folderPath: node.path, fromMenu: true });
    else if (action === "rename") renameDialog.show(node);
    else if (action === "move") moveDialog.show(node);
    else deleteDialog.show(node);
  }

  function afterEntryChange(focusPath: string | null) {
    focusAfterDialog.current = focusPath;
    setActivePath(focusPath);
  }

  function entryFinalFocus(node: TreeNode | null) {
    return () => {
      const target = focusAfterDialog.current ?? node?.path ?? null;
      focusAfterDialog.current = null;
      return itemEl(target) ?? fallbackFocus() ?? true;
    };
  }

  function createFinalFocus(target: CreateTarget | null) {
    return target?.fromMenu ? () => itemEl(target.folderPath) ?? fallbackFocus() ?? true : undefined;
  }

  function renderItem({ node, level }: VisibleItem): ReactNode {
    const isFolder = node.kind === "folder";
    const isOpen = isFolder && expanded.has(node.path);
    const isSelected = !isFolder && node.path === openPath;
    const isChanged = !isFolder && changed.has(node.path);
    const isPending = !isFolder && pending.has(node.path);
    const name = displayName(node);
    const label = [name, isChanged && "기록 안 한 변경 있음", isPending && "보내지 않은 변경", node.metaError && "속성 오류"]
      .filter(Boolean)
      .join(", ");
    const children = isOpen ? (node.children ?? []) : [];

    return (
      <li
        key={node.path}
        role="treeitem"
        aria-level={level}
        aria-expanded={isFolder ? isOpen : undefined}
        aria-selected={isFolder ? undefined : isSelected}
        aria-label={label}
        tabIndex={node.path === tabStop ? 0 : -1}
        data-path={node.path}
        ref={(el) => {
          if (!el) return;
          itemEls.current.set(node.path, el);
          return () => {
            if (itemEls.current.get(node.path) === el) itemEls.current.delete(node.path);
          };
        }}
        className="outline-none [&:focus-visible>[data-tree-row]]:ring-2 [&:focus-visible>[data-tree-row]]:ring-ring"
      >
        <div
          data-tree-row=""
          className={cn(
            "flex cursor-default items-center gap-1 rounded-md py-0.5 pr-1 text-sm hover:bg-muted",
            isSelected && "bg-muted font-medium",
          )}
          style={{ paddingLeft: `${0.25 + (level - 1) * 0.75}rem` }}
        >
          {isFolder ? (
            isOpen ? (
              <ChevronDownIcon aria-hidden="true" className="size-4 shrink-0" />
            ) : (
              <ChevronRightIcon aria-hidden="true" className="size-4 shrink-0" />
            )
          ) : (
            <span className="size-4 shrink-0" />
          )}
          {isFolder ? (
            <FolderIcon aria-hidden="true" className="size-4 shrink-0 text-muted-foreground" />
          ) : (
            <FileTextIcon aria-hidden="true" className="size-4 shrink-0 text-muted-foreground" />
          )}
          <span className="min-w-0 flex-1 truncate">{name}</span>
          {isChanged && (
            <span aria-hidden="true" title="기록 안 한 변경 있음" className="font-semibold text-primary">
              *
            </span>
          )}
          {isPending && (
            <span aria-hidden="true" title="보내지 않은 변경" className="text-amber-700 dark:text-amber-400">
              <CloudOffIcon className="size-4" />
            </span>
          )}
          {node.metaError && (
            <span aria-hidden="true" title="속성 오류" className="text-destructive">
              <TriangleAlertIcon className="size-4" />
            </span>
          )}
          <EntryMenu
            node={node}
            label={name}
            open={menuPath === node.path}
            onOpenChange={(open) => {
              if (open) openMenu(node.path);
              else setMenuPath((current) => (current === node.path ? null : current));
            }}
            onSelect={(action) => onMenuSelect(node, action)}
            getReturnElement={() => itemEl(node.path)}
            disabledReason={gate(node.path)}
            renameDisabledReason={gate(parentOf(node.path))}
          />
        </div>
        {children.length > 0 && (
          <ul role="group">{children.map((child) => renderItem({ node: child, level: level + 1 }))}</ul>
        )}
      </li>
    );
  }

  return (
    <div className="grid gap-2">
      {tree.isError ? (
        <div className="grid justify-items-start gap-2 px-2">
          <p role="alert" className="text-sm text-destructive">
            문서 목록을 읽지 못했습니다: {toAppError(tree.error).message}
          </p>
          <Button variant="outline" size="sm" onClick={() => void tree.refetch()}>
            다시 읽기
          </Button>
        </div>
      ) : tree.data?.length === 0 ? (
        <p className="px-2 text-sm text-muted-foreground">문서를 만드십시오</p>
      ) : tree.data ? (
        <ul
          ref={treeRef}
          role="tree"
          aria-label="문서"
          onClick={onClick}
          onContextMenu={onContextMenu}
          onKeyDown={onKeyDown}
        >
          {tree.data.map((node) => renderItem({ node, level: 1 }))}
        </ul>
      ) : null}
      {tree.data && (
        <div className="grid gap-1 px-1">
          <div className="flex gap-1">
            <Button
              ref={newDocRef}
              variant="ghost"
              size="sm"
              aria-label="새 문서"
              disabled={rootBlocked !== null}
              aria-describedby={rootBlocked ? rootReasonId : undefined}
              onClick={() => docDialog.show({ folderPath: "", fromMenu: false })}
            >
              <PlusIcon aria-hidden="true" />
              문서
            </Button>
            <Button
              variant="ghost"
              size="sm"
              aria-label="새 폴더"
              disabled={rootBlocked !== null}
              aria-describedby={rootBlocked ? rootReasonId : undefined}
              onClick={() => folderDialog.show({ folderPath: "", fromMenu: false })}
            >
              <PlusIcon aria-hidden="true" />
              폴더
            </Button>
          </div>
          {rootBlocked && (
            <p id={rootReasonId} className="px-2 text-xs text-muted-foreground">
              {rootBlocked}
            </p>
          )}
        </div>
      )}

      <CreateDocDialog
        open={docDialog.open}
        onOpenChange={docDialog.onOpenChange}
        folderPath={docDialog.value?.folderPath ?? ""}
        onCreated={(path) => setExpanded((prev) => withAncestors(prev, path))}
        finalFocus={createFinalFocus(docDialog.value)}
      />
      <CreateFolderDialog
        open={folderDialog.open}
        onOpenChange={folderDialog.onOpenChange}
        parentPath={folderDialog.value?.folderPath ?? ""}
        onCreated={(folder) => setExpanded((prev) => withAncestors(prev, folder.path))}
        finalFocus={createFinalFocus(folderDialog.value)}
      />
      <RenameDialog
        open={renameDialog.open}
        onOpenChange={renameDialog.onOpenChange}
        node={renameDialog.value}
        onRenamed={(oldPath, newPath) => {
          setExpanded((prev) => renameExpanded(prev, oldPath, newPath));
          afterEntryChange(newPath);
        }}
        finalFocus={entryFinalFocus(renameDialog.value)}
      />
      <MoveDialog
        open={moveDialog.open}
        onOpenChange={moveDialog.onOpenChange}
        node={moveDialog.value}
        onMoved={(newPath) => {
          setExpanded((prev) => withAncestors(prev, newPath));
          afterEntryChange(newPath);
        }}
        finalFocus={entryFinalFocus(moveDialog.value)}
      />
      <DeleteEntryDialog
        open={deleteDialog.open}
        onOpenChange={deleteDialog.onOpenChange}
        node={deleteDialog.value}
        onDeleted={(path) => afterEntryChange(parentOf(path) || null)}
        finalFocus={entryFinalFocus(deleteDialog.value)}
      />
    </div>
  );
}
