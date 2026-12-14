import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState, useSyncExternalStore } from "react";
import { readDoc, toAppError, writeDoc, type AppError, type DocFile, type DocMeta, type ProjectInfo } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { registerSaveGuard, type FlushResult, type SaveGuard } from "@/lib/saveGuard";

export const AUTOSAVE_DELAY_MS = 1000;

export type DocContent = { meta: DocMeta; body: string };

type Pending = DocContent & { projectPath: string | null; path: string };

export type AutosaveView = {
  saving: boolean;
  dirty: boolean;
  saved: boolean;
  error: AppError | null;
  conflictOpen: boolean;
  conflictPending: boolean;
  resolving: boolean;
};

type Deps = {
  path: string;
  getProjectPath: () => string | null;
  onSaved: (content: DocContent, hash: string) => void;
  onNotFound: () => void;
};

const OK: FlushResult = { ok: true };

function sameList(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((item, i) => item === b[i]);
}

function sameContent(a: DocContent, b: DocContent | null): boolean {
  if (b === null || a.body !== b.body) return false;
  const [x, y] = [a.meta, b.meta];
  return (
    x.id === y.id &&
    x.title === y.title &&
    x.status === y.status &&
    x.version === y.version &&
    sameList(x.features, y.features) &&
    sameList(x.related, y.related) &&
    sameList(x.qa, y.qa)
  );
}

function createAutosave(deps: Deps, opened: DocContent & { hash: string }) {
  // Why: 열기만 하거나 편집기가 표기를 정리해도 쓰지 않도록 연 직후의 직렬화 결과와 비교한다. null = 비교할 값 없음.
  let baseline: DocContent | null = { meta: opened.meta, body: opened.body };
  // Why: 대기 데이터 밖에 두어 저장 실행 중의 입력도 다음 저장에서 새 해시를 쓴다(거짓 CONFLICT 방지).
  let lastHash = opened.hash;
  let pending: Pending | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let chain: Promise<unknown> = Promise.resolve();
  let writing = false;
  let paused = false;
  let conflict: AppError | null = null;
  let view: AutosaveView = {
    saving: false,
    dirty: false,
    saved: false,
    error: null,
    conflictOpen: false,
    conflictPending: false,
    resolving: false,
  };
  const listeners = new Set<() => void>();

  function update(patch: Partial<AutosaveView> = {}) {
    view = { ...view, ...patch, dirty: pending !== null, conflictPending: conflict !== null };
    listeners.forEach((listener) => listener());
  }

  function clearTimer() {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  }

  function schedule() {
    clearTimer();
    if (pending === null || paused) return;
    timer = setTimeout(() => {
      timer = null;
      void enqueue(false);
    }, AUTOSAVE_DELAY_MS);
  }

  // Why: 저장은 1개씩 실행한다. 다음 저장은 앞 저장이 돌려준 해시를 baseHash로 쓴다.
  function enqueue(askOnConflict: boolean): Promise<FlushResult> {
    const run = chain.then(() => saveOnce(askOnConflict));
    chain = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  async function saveOnce(askOnConflict: boolean): Promise<FlushResult> {
    const p = pending;
    if (p === null || paused) return OK;
    if (conflict) {
      // Why: 선택하기 전에는 쓰지 않는다. 보류한 선택은 타이머가 아니라 사용자 동작(flush)에서만 다시 묻는다.
      if (askOnConflict) update({ conflictOpen: true });
      return { ok: false, error: conflict };
    }
    if (p.projectPath === null || p.projectPath !== deps.getProjectPath()) {
      // Why: 프로젝트가 바뀐 뒤에 쓰면 다른 프로젝트의 같은 경로 파일을 덮는다.
      pending = null;
      update();
      return OK;
    }
    if (sameContent(p, baseline)) {
      pending = null;
      update();
      return OK;
    }

    writing = true;
    update({ saving: true });
    let hash: string;
    try {
      ({ hash } = await writeDoc(p.path, p.meta, p.body, lastHash));
    } catch (e) {
      const error = toAppError(e);
      writing = false;
      if (error.code === "CONFLICT") conflict = error;
      if (error.code === "NOT_FOUND") deps.onNotFound();
      update({ saving: false, saved: false, error, conflictOpen: error.code === "CONFLICT" });
      return { ok: false, error };
    }
    writing = false;
    const saved: DocContent = { meta: p.meta, body: p.body };
    lastHash = hash;
    baseline = saved;
    // Why: 저장 실행 중에 들어온 입력은 다음 저장으로 넘긴다.
    if (pending === p) pending = null;
    update({ saving: false, saved: true, error: null });
    deps.onSaved(saved, hash);
    return OK;
  }

  function edit(content: DocContent) {
    // Why: 저장 실행 중에는 기준값이 곧 바뀌므로 지금 기준값과 같아도 버리지 않는다.
    if (!writing && sameContent(content, baseline)) {
      pending = null;
      clearTimer();
      update();
      return;
    }
    pending = { ...content, projectPath: deps.getProjectPath(), path: deps.path };
    update();
    schedule();
  }

  async function readForResolve(): Promise<DocFile | null> {
    update({ resolving: true });
    try {
      return await readDoc(deps.path);
    } catch (e) {
      const error = toAppError(e);
      if (error.code === "NOT_FOUND") deps.onNotFound();
      update({ resolving: false, conflictOpen: false, error });
      return null;
    }
  }

  async function keepApp(current: DocContent): Promise<void> {
    if (view.resolving) return;
    const file = await readForResolve();
    if (!file) return;
    lastHash = file.hash;
    // Why: 이제 디스크 내용이 비교 기준이다. 앱 내용이 디스크와 같을 때만 쓰지 않는다.
    baseline = file.meta && file.metaError === null ? { meta: file.meta, body: file.body } : null;
    conflict = null;
    pending ??= { ...current, projectPath: deps.getProjectPath(), path: deps.path };
    update({ conflictOpen: false });
    await enqueue(false);
    update({ resolving: false });
  }

  function isClean(): boolean {
    return pending === null && conflict === null && !paused && !view.resolving;
  }

  async function reloadOnce(canApply: () => boolean, apply: (file: DocFile) => DocContent | null): Promise<void> {
    if (!isClean() || !canApply()) return;
    let file: DocFile;
    try {
      file = await readDoc(deps.path);
    } catch {
      // Why: 지워졌거나 옮겨졌으면 편집기를 그대로 둔다. 다음 저장이 기존 방식으로 오류를 알리고 입력을 복사할 수 있게 한다.
      return;
    }
    // Why: 읽는 동안 들어온 입력을 덮지 않는다. 그 입력은 이전 해시로 저장되어 CONFLICT로 선택을 받는다.
    if (file.hash === lastHash || !isClean() || !canApply()) return;
    const applied = apply(file);
    // Why: 편집기 내용을 파일 내용으로 바꾸지 못했으면 옛 해시를 둔다. 읽기 전용 화면으로 바뀌기 전의 입력은 CONFLICT가 되어 새 파일을 덮지 않는다.
    if (applied === null) return;
    lastHash = file.hash;
    baseline = applied;
    update({ saved: false, error: null });
  }

  /** Why: 저장과 같은 순서 큐에서 실행해야 저장 중인 내용과 다른 프로그램의 내용이 섞이지 않는다 */
  function reloadFromFile(canApply: () => boolean, apply: (file: DocFile) => DocContent | null): Promise<void> {
    const run = chain.then(() => reloadOnce(canApply, apply));
    chain = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  /** Why: 편집기가 표기를 정리하므로 기준값은 파일 원문이 아니라 apply가 돌려준 편집기 직렬화 결과이다 */
  async function takeFile(apply: (file: DocFile) => DocContent | null): Promise<void> {
    if (view.resolving) return;
    const file = await readForResolve();
    if (!file) return;
    clearTimer();
    pending = null;
    conflict = null;
    const applied = apply(file);
    // Why: 다시 읽기와 같다. 편집기 내용을 바꾸지 못했으면 그 뒤의 입력이 옛 해시로 저장되어 CONFLICT가 된다.
    if (applied !== null) {
      lastHash = file.hash;
      baseline = applied;
    }
    update({ resolving: false, conflictOpen: false, error: null, saved: false });
  }

  const guard: SaveGuard = {
    flush: () => {
      clearTimer();
      return enqueue(true);
    },
    cancel: () => {
      clearTimer();
      pending = null;
      conflict = null;
      update({ error: null, conflictOpen: false });
    },
    pause: async () => {
      paused = true;
      clearTimer();
      await chain;
    },
    resume: () => {
      paused = false;
      schedule();
    },
    getPendingBody: () => pending?.body ?? null,
  };

  return {
    guard,
    edit,
    keepApp,
    takeFile,
    reloadFromFile,
    deferConflict: () => {
      if (!view.resolving) update({ conflictOpen: false });
    },
    reopenConflict: () => {
      if (conflict !== null && !view.resolving) update({ conflictOpen: true });
    },
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    getView: () => view,
    /** Why: 대기 데이터를 버리는 것은 cancel과 `저장하지 않고 계속`뿐이다. 편집기가 내려가도 남은 입력을 저장한다 */
    dispose: () => {
      clearTimer();
      if (pending !== null && !paused && conflict === null) void enqueue(false);
    },
  };
}

type UseAutosaveOptions = {
  path: string;
  opened: DocContent & { hash: string };
};

export function useAutosave({ path, opened }: UseAutosaveOptions) {
  const queryClient = useQueryClient();
  const [autosave] = useState(() =>
    createAutosave(
      {
        path,
        getProjectPath: () => queryClient.getQueryData<ProjectInfo | null>(queryKeys.project)?.path ?? null,
        onSaved: (content, hash) => {
          queryClient.setQueryData<DocFile>(queryKeys.doc(path), (old) => old && { ...old, ...content, hash });
          void queryClient.invalidateQueries({ queryKey: queryKeys.status });
        },
        // Why: 다른 프로그램이 지운 문서를 트리와 기록 상태에서 없앤다.
        onNotFound: () => {
          void queryClient.invalidateQueries({ queryKey: queryKeys.tree });
          void queryClient.invalidateQueries({ queryKey: queryKeys.status });
        },
      },
      opened,
    ),
  );
  const view = useSyncExternalStore(autosave.subscribe, autosave.getView);

  useEffect(() => {
    const unregister = registerSaveGuard(autosave.guard);
    return () => {
      unregister();
      autosave.dispose();
    };
  }, [autosave]);

  return {
    view,
    edit: autosave.edit,
    keepApp: autosave.keepApp,
    takeFile: autosave.takeFile,
    reloadFromFile: autosave.reloadFromFile,
    deferConflict: autosave.deferConflict,
    reopenConflict: autosave.reopenConflict,
  };
}
