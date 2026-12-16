export type PathMove = { from: string; to: string };

/**
 * 옮기기 전 경로 `current`의 새 경로. 이동 목록 전체를 1번만 대어 본다.
 * Why: 하나씩 차례로 적용하면 교환(a↔b)·연쇄(a→b, b→c)에서 이미 옮긴 경로를 다시 옮긴다.
 */
export function movedPath(current: string, moves: readonly PathMove[]): string {
  const exact = moves.find((move) => move.from === current);
  if (exact) return exact.to;
  const parent = moves.find((move) => current.startsWith(`${move.from}/`));
  return parent ? parent.to + current.slice(parent.from.length) : current;
}
