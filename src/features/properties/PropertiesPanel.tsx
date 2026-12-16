import { useMemo } from "react";
import { useTree } from "@/features/tree/useTree";
import type { DocMeta, TreeNode } from "@/lib/ipc";
import { PropertiesFields } from "./PropertiesFields";

export type PropertiesPanelProps = {
  meta: DocMeta;
  onChange: (meta: DocMeta) => void;
};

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
  return <PropertiesFields meta={meta} onChange={onChange} knownDocIds={knownIds} />;
}
