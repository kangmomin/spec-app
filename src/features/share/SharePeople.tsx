import { Select as SelectPrimitive } from "@base-ui/react/select";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { Member, Role } from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";
import { shareErrorCode, shareErrorMessage, shareReadErrorDetail, type ShareOp } from "./messages";
import { allowedRoles, LOCK_ADMIN, LOCK_OWNER, ROLE_LABEL, rowLock, type ManagerRole } from "./roles";
import { PROJECT_TARGET, shareTargets, targetKey, targetLabel } from "./targets";
import type { ShareApi, ShareTargetOption } from "./types";

type SharePeopleProps = {
  api: ShareApi;
  myRole: ManagerRole;
  onMyAccessChanged: () => void;
  // Why: 프로젝트 id를 받아 프로젝트마다 목록 캐시를 나눈다.
  queryScope: string;
  // Why: 웹은 페이지 제목(h1) 바로 아래라 사람 절 제목을 h2로 쓴다.
  headingLevel?: 2 | 3;
};

type Item<T> = { value: T; label: string };

const ROLE_ORDER: Role[] = ["admin", "editor", "viewer"];
const PROJECT_KEY = targetKey(PROJECT_TARGET);
const LOCK_REASONS = [LOCK_OWNER, LOCK_ADMIN];

function roleItems(roles: Role[]): Item<Role>[] {
  return ROLE_ORDER.filter((r) => roles.includes(r)).map((value) => ({ value, label: ROLE_LABEL[value] }));
}

type Change = {
  op: ShareOp;
  call: () => Promise<Member[]>;
  progress: string;
  done: string;
  mine: (next: Member[]) => boolean;
};

// Why: 제거된 행의 버튼이 사라지면 포커스를 잃는다. 다음 행의 제거 버튼, 없으면 이메일 칸으로 옮긴다.
function nextRemoveTarget(before: Member[], removedId: string, after: Member[], myRole: ManagerRole): string | null {
  const removable = new Set(after.filter((m) => rowLock(myRole, m, after) === null).map((m) => m.id));
  const index = before.findIndex((m) => m.id === removedId);
  return before.slice(index + 1).find((m) => removable.has(m.id))?.id ?? null;
}

export function SharePeople({ api, myRole, onMyAccessChanged, queryScope, headingLevel = 3 }: SharePeopleProps) {
  const id = useId();
  const headingId = `${id}-heading`;
  const errorId = `${id}-error`;
  const membersErrorId = `${id}-members-error`;
  const targetsErrorId = `${id}-targets-error`;
  const targetHelpId = `${id}-target-help`;
  const queryClient = useQueryClient();
  const membersKey = [...queryKeys.share, queryScope, "members"];
  const members = useQuery({ queryKey: membersKey, queryFn: () => api.listMembers() });
  const targets = useQuery({
    queryKey: [...queryKeys.share, queryScope, "targets"],
    queryFn: async () => shareTargets(await api.listTargets()),
  });

  const headingRef = useRef<HTMLHeadingElement>(null);
  const emailRef = useRef<HTMLInputElement>(null);
  const targetTriggerRef = useRef<HTMLButtonElement>(null);
  const removeButtons = useRef(new Map<string, HTMLButtonElement>());
  // Why: 역할 변경·제거·초대는 같은 목록을 바꾼다. 한 번에 1건만 보낸다.
  const busyRef = useRef(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [emailInvalid, setEmailInvalid] = useState(false);
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<Role>("editor");
  const [selectedKey, setSelectedKey] = useState(PROJECT_KEY);
  const [focusTarget, setFocusTarget] = useState<{ memberId: string | null } | null>(null);

  const options: ShareTargetOption[] = targets.isSuccess ? targets.data : [PROJECT_TARGET];
  const selected = options.find((o) => targetKey(o) === selectedKey) ?? PROJECT_TARGET;
  const inviteRoles = roleItems(allowedRoles(myRole, selected.type));
  // Why: 내 역할이 낮아지면 고른 역할(관리자)이 허용 밖이 될 수 있다. 보이는 값과 보내는 값을 같게 편집자로 돌린다.
  const inviteRole: Role = inviteRoles.some((item) => item.value === role) ? role : "editor";

  // Why: 다시 읽은 대상 목록에 고른 대상이 없으면(이름 변경·삭제) 서버가 거부할 대상을 계속 보이지 않게 한다.
  useEffect(() => {
    if (targetKey(selected) !== selectedKey) setSelectedKey(PROJECT_KEY);
  }, [selected, selectedKey]);

  useEffect(() => {
    if (!focusTarget) return;
    const button = focusTarget.memberId ? removeButtons.current.get(focusTarget.memberId) : undefined;
    (button ?? emailRef.current)?.focus();
  }, [focusTarget]);

  async function run(change: Change): Promise<Member[] | null> {
    if (busyRef.current) return null;
    busyRef.current = true;
    setBusy(true);
    setError("");
    setEmailInvalid(false);
    setNotice(change.progress);
    try {
      const next = await change.call();
      // Why: 앞선 오류 뒤 다시 읽기가 진행 중이면, 늦게 끝난 옛 목록이 이 결과를 덮는다.
      await queryClient.cancelQueries({ queryKey: membersKey });
      queryClient.setQueryData(membersKey, next);
      setNotice(change.done);
      // Why: 바뀐 행이 나이면 내 권한이 바뀌었을 수 있다.
      if (change.mine(next)) onMyAccessChanged();
      return next;
    } catch (e) {
      const code = shareErrorCode(e);
      setNotice("");
      setError(shareErrorMessage(code, change.op));
      if (code === "INVALID_INPUT" && change.op === "invite") setEmailInvalid(true);
      if (code === "FORBIDDEN") onMyAccessChanged();
      if (code === "FORBIDDEN" || code === "NOT_FOUND") void members.refetch();
      if (code === "NOT_FOUND" && change.op === "invite") void targets.refetch();
      return null;
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function changeTarget(key: string) {
    const next = options.find((o) => targetKey(o) === key);
    if (!next) return;
    setSelectedKey(key);
    if (!allowedRoles(myRole, next.type).includes(role)) setRole("editor");
  }

  async function invite(event: FormEvent) {
    event.preventDefault();
    const invited = email.trim();
    const target = { type: selected.type, path: selected.path };
    const next = await run({
      op: "invite",
      call: () => api.invite(invited, inviteRole, target),
      progress: "초대하는 중입니다",
      done: "초대했습니다",
      mine: (list) => list.some((m) => m.isMe && m.email.toLowerCase() === invited.toLowerCase()),
    });
    if (next) setEmail("");
  }

  function changeRole(member: Member, next: Role) {
    void run({
      op: "change",
      call: () => api.invite(member.email, next, member.target),
      progress: "역할을 바꾸는 중입니다",
      done: `${member.email}의 역할을 ${ROLE_LABEL[next]}(으)로 바꿨습니다`,
      mine: () => member.isMe,
    });
  }

  async function remove(member: Member) {
    const before = members.data ?? [];
    const next = await run({
      op: "remove",
      call: () => api.remove(member.id),
      progress: "제거하는 중입니다",
      done: `${member.email}을(를) 제거했습니다`,
      mine: () => member.isMe,
    });
    if (next) setFocusTarget({ memberId: nextRemoveTarget(before, member.id, next, myRole) });
  }

  function retryMembers() {
    if (members.isFetching) return;
    void members.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 절 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  function retryTargets() {
    if (targets.isFetching) return;
    void targets.refetch().then((result) => {
      if (result.isSuccess) targetTriggerRef.current?.focus();
    });
  }

  const readDetail = members.isError ? shareReadErrorDetail(shareErrorCode(members.error)) : null;
  const statusLines = [
    notice,
    members.isFetching && !members.isSuccess ? "사람 목록을 읽는 중입니다" : "",
    targets.isFetching && !targets.isSuccess ? "대상 목록을 읽는 중입니다" : "",
  ].filter(Boolean);
  const Heading = headingLevel === 2 ? "h2" : "h3";
  const targetItems: Item<string>[] = options.map((o) => ({ value: targetKey(o), label: o.label }));

  return (
    <div className="grid gap-6">
      <div className="grid justify-items-start gap-2">
        <Select
          items={targetItems}
          value={targetKey(selected)}
          onValueChange={(next) => {
            if (next !== null) changeTarget(next);
          }}
        >
          <SelectPrimitive.Label className="text-sm font-medium">대상</SelectPrimitive.Label>
          <SelectTrigger ref={targetTriggerRef} className="w-72 max-w-full" aria-describedby={targetHelpId}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {targetItems.map((item) => (
              <SelectItem key={item.value} value={item.value}>
                {item.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <p id={targetHelpId} className="text-sm text-muted-foreground">
          초대할 때 권한을 줄 범위입니다.
        </p>
        {targets.isError && (
          <Button
            type="button"
            variant="outline"
            aria-disabled={targets.isFetching || undefined}
            aria-describedby={targetsErrorId}
            onClick={retryTargets}
          >
            다시 시도
          </Button>
        )}
      </div>
      <section aria-labelledby={headingId} className="grid gap-4">
        <Heading ref={headingRef} id={headingId} tabIndex={-1} className="font-medium outline-none">
          사람
        </Heading>
        <form className="grid gap-3" onSubmit={(e) => void invite(e)}>
          <div className="grid gap-2">
            <Label htmlFor={`${id}-email`}>이메일</Label>
            <Input
              ref={emailRef}
              id={`${id}-email`}
              value={email}
              onChange={(e) => {
                setEmail(e.target.value);
                setEmailInvalid(false);
                if (!busyRef.current) {
                  setError("");
                  setNotice("");
                }
              }}
              inputMode="email"
              autoComplete="off"
              spellCheck={false}
              aria-invalid={emailInvalid || undefined}
              aria-describedby={emailInvalid ? errorId : undefined}
            />
          </div>
          <div className="grid justify-items-start gap-2">
            <Select
              items={inviteRoles}
              value={inviteRole}
              onValueChange={(next) => {
                if (next !== null) setRole(next);
              }}
            >
              <SelectPrimitive.Label className="text-sm font-medium">역할</SelectPrimitive.Label>
              <SelectTrigger className="w-40">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {inviteRoles.map((item) => (
                  <SelectItem key={item.value} value={item.value}>
                    {item.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div>
            <Button type="submit" aria-disabled={busy || undefined}>
              초대
            </Button>
          </div>
        </form>
        {members.isError && (
          <div>
            <Button
              type="button"
              variant="outline"
              aria-disabled={members.isFetching || undefined}
              aria-describedby={membersErrorId}
              onClick={retryMembers}
            >
              다시 시도
            </Button>
          </div>
        )}
        {members.data && (
          <MemberTable
            idPrefix={id}
            headingId={headingId}
            myRole={myRole}
            members={members.data}
            busy={busy}
            removeButtons={removeButtons.current}
            onRoleChange={(member, next) => {
              if (!busyRef.current) changeRole(member, next);
            }}
            onRemove={(member) => {
              if (!busyRef.current) void remove(member);
            }}
          />
        )}
        {/* Why: 진행·결과와 오류 영역은 절에 1개씩 처음부터 둔다. 같은 요소의 내용만 바뀌어야 화면 읽기 프로그램이 읽는다. */}
        <div role="status" className="grid min-h-5 gap-1 text-sm text-muted-foreground">
          {statusLines.map((line) => (
            <p key={line}>{line}</p>
          ))}
        </div>
        <div role="alert" className="grid gap-1 text-sm text-destructive">
          {error && <p id={errorId}>{error}</p>}
          {members.isError && (
            <p id={membersErrorId}>{readDetail ? `사람 목록을 읽지 못했습니다. ${readDetail}` : "사람 목록을 읽지 못했습니다"}</p>
          )}
          {targets.isError && <p id={targetsErrorId}>폴더·문서 목록을 읽지 못했습니다</p>}
        </div>
      </section>
    </div>
  );
}

type MemberTableProps = {
  idPrefix: string;
  headingId: string;
  myRole: ManagerRole;
  members: Member[];
  busy: boolean;
  removeButtons: Map<string, HTMLButtonElement>;
  onRoleChange: (member: Member, role: Role) => void;
  onRemove: (member: Member) => void;
};

function MemberTable({ idPrefix, headingId, myRole, members, busy, removeButtons, onRoleChange, onRemove }: MemberTableProps) {
  const reasonId = (reason: string) => `${idPrefix}-lock-${LOCK_REASONS.indexOf(reason)}`;
  const locks = new Map(members.map((m) => [m.id, rowLock(myRole, m, members)]));
  // Why: 소유자 행은 조작 요소가 없어 역할 칸에 이유를 직접 둔다. 여기에는 조작 요소가 있는 잠긴 행의 이유만 적는다.
  const shownReasons = LOCK_REASONS.filter((reason) =>
    members.some((m) => m.role !== "owner" && locks.get(m.id) === reason),
  );

  return (
    <div className="grid gap-2">
      <table aria-labelledby={headingId} className="w-full text-sm">
        <thead className="text-left text-muted-foreground">
          <tr>
            <th scope="col" className="py-1 font-medium">
              사람
            </th>
            <th scope="col" className="py-1 font-medium">
              역할
            </th>
            <th scope="col" className="py-1 font-medium">
              대상
            </th>
            <th scope="col" className="py-1 font-medium">
              상태
            </th>
            <th scope="col" className="py-1 font-medium">
              <span className="sr-only">작업</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {members.map((member) => {
            const lock = locks.get(member.id) ?? null;
            const owner = member.role === "owner";
            const personId = `${idPrefix}-person-${member.id}`;
            const label = targetLabel(member.target);
            const items = roleItems([...allowedRoles(myRole, member.target.type), member.role]);
            return (
              <tr key={member.id} className="border-t align-middle">
                <th scope="row" className="py-2 pr-2 text-left font-normal break-all">
                  {member.name ? <span>{member.name}</span> : <span id={personId}>{member.email}</span>}
                  {member.isMe && <span className="ml-1">(나)</span>}
                  {member.name && (
                    <span id={personId} className="block text-xs text-muted-foreground">
                      {member.email}
                    </span>
                  )}
                </th>
                <td className="py-2 pr-2">
                  {owner ? (
                    <>
                      {ROLE_LABEL[member.role]}
                      <span className="sr-only"> {LOCK_OWNER}</span>
                    </>
                  ) : (
                    // Why: disabled는 포커스를 빼서 키보드 사용자가 잠금 이유를 듣지 못한다. readOnly로 값만 막는다.
                    <Select
                      items={items}
                      value={member.role}
                      readOnly={lock !== null || busy}
                      onValueChange={(next) => {
                        if (next !== null && next !== member.role && lock === null && !busy) onRoleChange(member, next);
                      }}
                    >
                      <SelectTrigger
                        size="sm"
                        className="aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
                        aria-label={`${member.email} ${label} 역할`}
                        aria-disabled={lock !== null || busy || undefined}
                        aria-describedby={lock ? reasonId(lock) : undefined}
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {items.map((item) => (
                          <SelectItem key={item.value} value={item.value}>
                            {item.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}
                </td>
                <td className="py-2 pr-2 break-all">{label}</td>
                <td className="py-2 pr-2 text-xs text-muted-foreground">{member.pending ? "초대 대기" : ""}</td>
                <td className="py-2 text-right">
                  {!owner && (
                    <Button
                      ref={(el: HTMLButtonElement | null) => {
                        if (el) removeButtons.set(member.id, el);
                        else removeButtons.delete(member.id);
                      }}
                      type="button"
                      variant="outline"
                      size="sm"
                      aria-disabled={lock !== null || busy || undefined}
                      // Why: 행마다 같은 `제거` 이름이다. 누구를 제거하는지 행의 사람 칸으로 설명한다.
                      aria-describedby={lock ? `${personId} ${reasonId(lock)}` : personId}
                      onClick={() => {
                        if (lock === null && !busy) onRemove(member);
                      }}
                    >
                      제거
                    </Button>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {shownReasons.map((reason) => (
        <p key={reason} id={reasonId(reason)} className="text-xs text-muted-foreground">
          {reason}
        </p>
      ))}
    </div>
  );
}
