export const queryKeys = {
  project: ["project"] as const,
  recent: ["recent"] as const,
  tree: ["tree"] as const,
  doc: (path: string) => ["doc", path] as const,
  docs: ["doc"] as const,
  status: ["status"] as const,
  author: ["author"] as const,
  mcp: ["mcp"] as const,
  remote: ["remote"] as const,
  account: ["account"] as const,
};
