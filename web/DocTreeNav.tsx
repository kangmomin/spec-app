import { ChevronDownIcon, ChevronRightIcon } from "lucide-react";
import { useMemo, useState, type MouseEvent } from "react";
import type { TreeDoc } from "./api";
import { buildDocTree, type TreeItem } from "./docTree";
import { docUrl } from "./routes";

type DocTreeNavProps = {
  projectId: string;
  docs: TreeDoc[];
  current: string | null;
  onOpen: (docId: string) => void;
};

function plainClick(event: MouseEvent<HTMLAnchorElement>): boolean {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
}

/** 왼쪽 문서 트리. 폴더는 펼치기 버튼, 문서는 링크다. 트리 조작은 앱에서 한다 */
export function DocTreeNav({ projectId, docs, current, onOpen }: DocTreeNavProps) {
  const items = useMemo(() => buildDocTree(docs), [docs]);
  // Why: 접은 폴더만 기억한다. 새로 생긴 폴더는 펼친 채로 보인다.
  const [collapsed, setCollapsed] = useState<ReadonlySet<string>>(() => new Set());

  function toggle(path: string) {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }

  function renderItems(list: TreeItem[]) {
    return (
      <ul className="grid gap-0.5">
        {list.map((item) => {
          if (item.kind === "folder") {
            const open = !collapsed.has(item.path);
            return (
              <li key={`f:${item.path}`}>
                <button
                  type="button"
                  aria-expanded={open}
                  onClick={() => toggle(item.path)}
                  className="flex w-full items-center gap-1 rounded-md px-2 py-1 text-left break-all hover:bg-muted"
                >
                  {open ? (
                    <ChevronDownIcon aria-hidden="true" className="size-4 shrink-0" />
                  ) : (
                    <ChevronRightIcon aria-hidden="true" className="size-4 shrink-0" />
                  )}
                  {item.name}
                </button>
                {open && <div className="pl-4">{renderItems(item.children)}</div>}
              </li>
            );
          }
          const { doc } = item;
          return (
            <li key={`d:${doc.docId}`}>
              <a
                href={docUrl(projectId, doc.docId)}
                aria-current={doc.docId === current ? "page" : undefined}
                onClick={(event) => {
                  // Why: 새 탭·새 창으로 여는 클릭은 브라우저에 맡긴다.
                  if (!plainClick(event)) return;
                  event.preventDefault();
                  onOpen(doc.docId);
                }}
                className="block rounded-r-md border-l-2 border-transparent px-2 py-1 break-all hover:bg-muted aria-[current=page]:border-l-primary aria-[current=page]:bg-muted aria-[current=page]:font-medium"
              >
                {doc.title}
              </a>
            </li>
          );
        })}
      </ul>
    );
  }

  return (
    <nav aria-label="문서" className="text-sm">
      {docs.length === 0 ? <p className="text-muted-foreground">볼 수 있는 문서가 없습니다</p> : renderItems(items)}
    </nav>
  );
}
