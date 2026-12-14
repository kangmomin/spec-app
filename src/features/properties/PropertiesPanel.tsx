import { Select as SelectPrimitive } from "@base-ui/react/select";
import { useId, useMemo, useState, type ReactNode } from "react";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useTree } from "@/features/tree/useTree";
import { DOC_STATUSES, type DocMeta, type DocStatus, type TreeNode } from "@/lib/ipc";

export type PropertiesPanelProps = {
  meta: DocMeta;
  /** 사용자가 값을 바꿀 때만 부른다. 자동 저장 연결은 부모가 한다 */
  onChange: (meta: DocMeta) => void;
};

type ListKey = "features" | "related" | "qa";

const STATUS_LABELS: Record<DocStatus, string> = {
  draft: "초안",
  review: "검토 중",
  approved: "확정",
  undecided: "미확정",
};

const STATUS_ITEMS = DOC_STATUSES.map((value) => ({ value, label: STATUS_LABELS[value] }));

const ROW = "grid grid-cols-[5.5rem_minmax(0,1fr)] items-center gap-x-3";

function joinList(values: string[]): string {
  return values.join(", ");
}

function splitList(text: string): string[] {
  return text
    .split(",")
    .map((item) => item.trim())
    .filter((item) => item !== "");
}

function sameList(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((item, i) => item === b[i]);
}

function collectDocIds(nodes: TreeNode[], out: Set<string>): Set<string> {
  for (const node of nodes) {
    if (node.kind === "doc" && node.id) out.add(node.id);
    if (node.children) collectDocIds(node.children, out);
  }
  return out;
}

export function PropertiesPanel({ meta, onChange }: PropertiesPanelProps) {
  const tree = useTree();
  // Why: 트리를 아직 읽지 못했으면 모든 ID가 없는 것으로 보이므로 경고하지 않는다.
  const knownIds = useMemo(() => (tree.data ? collectDocIds(tree.data, new Set()) : null), [tree.data]);
  const unknownRelated = knownIds ? meta.related.filter((id) => !knownIds.has(id)) : [];

  function changeVersion(text: string) {
    const version = text.trim();
    if (version !== meta.version) onChange({ ...meta, version });
  }

  function changeList(key: ListKey, text: string) {
    const values = splitList(text);
    if (!sameList(values, meta[key])) onChange({ ...meta, [key]: values });
  }

  return (
    <section aria-label="문서 속성" className="grid gap-x-8 gap-y-2 border-b px-6 py-3 md:grid-cols-2">
      <div className={ROW}>
        <span className="text-sm font-medium">문서 ID</span>
        <span className="font-mono text-sm">{meta.id}</span>
      </div>
      <StatusField value={meta.status} onChange={(status) => onChange({ ...meta, status })} />
      <MetaTextField label="적용 버전" value={meta.version} onValueChange={changeVersion} />
      <MetaTextField
        label="관련 기능"
        value={joinList(meta.features)}
        onValueChange={(text) => changeList("features", text)}
      />
      <MetaTextField
        label="관련 문서"
        value={joinList(meta.related)}
        onValueChange={(text) => changeList("related", text)}
        warning={
          unknownRelated.length > 0 ? (
            <>
              <span>없는 문서 ID입니다</span>: {joinList(unknownRelated)}
            </>
          ) : null
        }
      />
      <MetaTextField label="관련 QA" value={joinList(meta.qa)} onValueChange={(text) => changeList("qa", text)} />
    </section>
  );
}

function StatusField({ value, onChange }: { value: DocStatus; onChange: (status: DocStatus) => void }) {
  return (
    <div className={ROW}>
      <Select
        items={STATUS_ITEMS}
        value={value}
        onValueChange={(next) => {
          if (next !== null && next !== value) onChange(next);
        }}
      >
        <SelectPrimitive.Label className="text-sm font-medium">상태</SelectPrimitive.Label>
        <SelectTrigger className="w-full">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {STATUS_ITEMS.map((item) => (
            <SelectItem key={item.value} value={item.value}>
              {item.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

type MetaTextFieldProps = {
  label: string;
  /** 정리된 값. 입력 중이 아닐 때 표시한다 */
  value: string;
  onValueChange: (text: string) => void;
  warning?: ReactNode;
};

function MetaTextField({ label, value, onValueChange, warning }: MetaTextFieldProps) {
  const id = useId();
  const warningId = `${id}-warning`;
  // Why: 목록은 해석하면 끝의 쉼표·공백이 사라지므로 입력 중에는 사용자가 친 글자를 그대로 보인다.
  const [draft, setDraft] = useState<string | null>(null);
  const shownWarning = draft === null ? warning : null;

  return (
    <div className={ROW}>
      <Label htmlFor={id}>{label}</Label>
      <Input
        id={id}
        value={draft ?? value}
        onChange={(e) => {
          setDraft(e.target.value);
          onValueChange(e.target.value);
        }}
        onBlur={() => setDraft(null)}
        autoComplete="off"
        spellCheck={false}
        aria-describedby={shownWarning ? warningId : undefined}
      />
      {shownWarning && (
        <p id={warningId} className="col-start-2 pt-1 text-xs text-amber-700 dark:text-amber-400">
          {shownWarning}
        </p>
      )}
    </div>
  );
}
