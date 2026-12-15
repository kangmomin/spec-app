import { Select as SelectPrimitive } from "@base-ui/react/select";
import { useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ROLE_LABEL } from "@/features/server/roles";
import { useApplyServerLink, useServerLinkValue } from "@/features/server/useServerLink";
import {
  inviteMember,
  listMembers,
  removeMember,
  setMemberRole,
  toAppError,
  type AppError,
  type Member,
  type Role,
} from "@/lib/ipc";
import { queryKeys } from "@/lib/queryKeys";

type RoleItem = { value: Role; label: string };

function items(roles: Role[]): RoleItem[] {
  return roles.map((value) => ({ value, label: ROLE_LABEL[value] }));
}

// Why: admin은 admin을 줄 수 없다(서버가 403으로 거부한다). 화면은 고를 수 있는 역할만 보인다.
function assignableRoles(myRole: Role): Role[] {
  return myRole === "owner" ? ["admin", "editor", "viewer"] : ["editor", "viewer"];
}

const ALL_ITEMS = items(["admin", "editor", "viewer"]);

function isManager(role: Role | null): role is "owner" | "admin" {
  return role === "owner" || role === "admin";
}

export function MembersSection() {
  const link = useServerLinkValue();
  const myRole = link?.role ?? null;
  const visible = isManager(myRole);
  const members = useQuery({ queryKey: queryKeys.members, queryFn: listMembers, enabled: visible });

  if (!isManager(myRole)) return null;
  // Why: 제목과 표를 함께 보인다. 제목만 먼저 보이면 화면 읽기 프로그램이 빈 절을 읽는다.
  if (members.isPending) {
    return (
      <p role="status" className="text-sm text-muted-foreground">
        서버 프로젝트 멤버를 읽는 중입니다
      </p>
    );
  }
  return <MembersBody myRole={myRole} members={members} />;
}

type MemberChange = {
  call: () => Promise<Member[]>;
  progress: string;
  done: string;
  refreshIf: (members: Member[]) => boolean;
  onError: (error: AppError) => void;
};

// Why: 제거된 행의 버튼이 사라지면 포커스를 잃는다. 다음 행의 제거 버튼, 없으면 절 제목으로 옮긴다.
function nextRemoveTarget(before: Member[], removedId: string, after: Member[]): string | null {
  const removable = new Set(after.filter((m) => m.role !== "owner").map((m) => m.id));
  const index = before.findIndex((m) => m.id === removedId);
  return before.slice(index + 1).find((m) => removable.has(m.id))?.id ?? null;
}

function MembersBody({ myRole, members }: { myRole: "owner" | "admin"; members: UseQueryResult<Member[]> }) {
  const headingId = useId();
  const queryClient = useQueryClient();
  const { refresh } = useApplyServerLink();
  const headingRef = useRef<HTMLHeadingElement>(null);
  const removeButtons = useRef(new Map<string, HTMLButtonElement>());
  // Why: 역할 변경·제거·초대는 같은 목록을 바꾼다. 한 번에 1건만 보낸다.
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState<AppError | null>(null);
  const [notice, setNotice] = useState("");
  const [focusTarget, setFocusTarget] = useState<{ memberId: string | null } | null>(null);

  useEffect(() => {
    if (!focusTarget) return;
    const button = focusTarget.memberId ? removeButtons.current.get(focusTarget.memberId) : undefined;
    (button ?? headingRef.current)?.focus();
  }, [focusTarget]);

  async function run(change: MemberChange): Promise<Member[] | null> {
    if (busyRef.current) return null;
    busyRef.current = true;
    setBusy(true);
    setNotice(change.progress);
    let next: Member[];
    try {
      next = await change.call();
    } catch (e) {
      setNotice("");
      change.onError(toAppError(e));
      busyRef.current = false;
      setBusy(false);
      return null;
    }
    queryClient.setQueryData(queryKeys.members, next);
    setNotice(change.done);
    // Why: 바뀐 행이 나이면 내 권한이 바뀌었을 수 있다. 확인이 실패해도 변경은 성공했으므로 오류로 알리지 않는다.
    if (change.refreshIf(next)) await refresh();
    busyRef.current = false;
    setBusy(false);
    return next;
  }

  function changeRole(member: Member, role: Role) {
    setError(null);
    void run({
      call: () => setMemberRole(member.id, role),
      progress: "역할을 바꾸는 중입니다",
      done: `${member.email}의 역할을 ${ROLE_LABEL[role]}(으)로 바꿨습니다`,
      refreshIf: () => member.isMe,
      onError: setError,
    });
  }

  async function remove(member: Member) {
    setError(null);
    const before = members.data ?? [];
    const next = await run({
      call: () => removeMember(member.id),
      progress: "제거하는 중입니다",
      done: `${member.email}을(를) 제거했습니다`,
      refreshIf: () => member.isMe,
      onError: setError,
    });
    if (next) setFocusTarget({ memberId: nextRemoveTarget(before, member.id, next) });
  }

  function retry() {
    if (members.isFetching) return;
    void members.refetch().then((result) => {
      // Why: 성공하면 다시 시도 버튼이 사라진다. 포커스를 절 제목으로 옮긴다.
      if (result.isSuccess) headingRef.current?.focus();
    });
  }

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <div className="grid gap-1">
        <h3 ref={headingRef} id={headingId} tabIndex={-1} className="font-medium outline-none">
          서버 프로젝트 멤버
        </h3>
        <p className="text-sm text-muted-foreground">
          이 프로젝트를 함께 쓰는 사람입니다. 여기서는 프로젝트 전체 대상으로만 초대하고 역할을 바꿀 수 있습니다.
        </p>
      </div>
      {members.isError && (
        <div className="grid justify-items-start gap-2">
          <p role="alert" className="text-sm text-destructive">
            멤버 목록을 읽지 못했습니다. {toAppError(members.error).message}
          </p>
          <Button type="button" variant="outline" aria-disabled={members.isFetching || undefined} onClick={retry}>
            다시 시도
          </Button>
        </div>
      )}
      {members.data && (
        <MemberTable
          myRole={myRole}
          members={members.data}
          busy={busy}
          removeButtons={removeButtons.current}
          onRoleChange={changeRole}
          onRemove={(member) => void remove(member)}
        />
      )}
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <InviteForm myRole={myRole} busy={busy} run={run} clearNotice={() => setNotice("")} />
      {/* Why: 진행·결과 문구 영역은 절에 1개만 둔다. 같은 요소의 내용만 바뀌어야 화면 읽기 프로그램이 읽는다. */}
      <p role="status" className="min-h-5 text-sm text-muted-foreground">
        {notice}
      </p>
    </section>
  );
}

type MemberTableProps = {
  myRole: "owner" | "admin";
  members: Member[];
  busy: boolean;
  removeButtons: Map<string, HTMLButtonElement>;
  onRoleChange: (member: Member, role: Role) => void;
  onRemove: (member: Member) => void;
};

function MemberTable({ myRole, members, busy, removeButtons, onRoleChange, onRemove }: MemberTableProps) {
  const id = useId();
  const reasonId = `${id}-reason`;
  // Why: admin은 다른 admin(자신 포함)을 바꾸거나 제거할 수 없다(서버 규칙). 이유를 한 곳에 적고 연결한다.
  const lockedForAdmin = (member: Member) => myRole === "admin" && member.target.type === "project" && member.role === "admin";
  const anyLocked = members.some(lockedForAdmin);

  return (
    <div className="grid gap-2">
      <table className="w-full text-sm">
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
              <span className="sr-only">작업</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {members.map((member) => {
            const locked = lockedForAdmin(member);
            const owner = member.role === "owner";
            const name = member.isMe ? "나" : member.email;
            const personId = `${id}-person-${member.id}`;
            return (
              <tr key={member.id} className="border-t align-middle">
                <td id={personId} className="py-2 pr-2 break-all">
                  {name}
                  {member.pending && <span className="ml-2 text-xs text-muted-foreground">초대 대기</span>}
                </td>
                <td className="py-2 pr-2">
                  {owner || member.target.type !== "project" ? (
                    ROLE_LABEL[member.role]
                  ) : (
                    <Select
                      items={locked ? ALL_ITEMS : items(assignableRoles(myRole))}
                      value={member.role}
                      disabled={locked}
                      onValueChange={(next) => {
                        if (next !== null && next !== member.role && !busy) onRoleChange(member, next);
                      }}
                    >
                      <SelectTrigger
                        size="sm"
                        aria-label={`${name} 역할`}
                        aria-describedby={locked ? reasonId : undefined}
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {(locked ? ALL_ITEMS : items(assignableRoles(myRole))).map((item) => (
                          <SelectItem key={item.value} value={item.value}>
                            {item.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}
                </td>
                <td className="py-2 pr-2 break-all">
                  {member.target.type === "project" ? "프로젝트 전체" : member.target.path}
                </td>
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
                      aria-disabled={locked || busy || undefined}
                      // Why: 행마다 같은 `제거` 이름이다. 누구를 제거하는지 행의 사람 칸으로 설명한다.
                      aria-describedby={locked ? `${personId} ${reasonId}` : personId}
                      onClick={() => {
                        if (!locked && !busy) onRemove(member);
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
      {anyLocked && (
        <p id={reasonId} className="text-xs text-muted-foreground">
          관리자는 다른 관리자의 역할을 바꾸거나 제거할 수 없습니다. 소유자에게 요청하십시오
        </p>
      )}
    </div>
  );
}

type InviteFormProps = {
  myRole: "owner" | "admin";
  busy: boolean;
  run: (change: MemberChange) => Promise<Member[] | null>;
  clearNotice: () => void;
};

function InviteForm({ myRole, busy, run, clearNotice }: InviteFormProps) {
  const id = useId();
  const errorId = `${id}-error`;
  const roles = items(assignableRoles(myRole));
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<Role>("editor");
  const [error, setError] = useState<AppError | null>(null);
  const emailError = error?.code === "INVALID_INPUT";

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    setError(null);
    const invited = email.trim();
    const next = await run({
      call: () => inviteMember(invited, role),
      progress: "초대하는 중입니다",
      done: "초대했습니다",
      refreshIf: (members) => members.some((m) => m.isMe && m.email.toLowerCase() === invited.toLowerCase()),
      onError: setError,
    });
    if (next) setEmail("");
  }

  return (
    <form className="grid gap-3" onSubmit={(e) => void submit(e)}>
      <div className="grid gap-2">
        <Label htmlFor={`${id}-email`}>이메일</Label>
        <Input
          id={`${id}-email`}
          value={email}
          onChange={(e) => {
            setEmail(e.target.value);
            setError(null);
            clearNotice();
          }}
          inputMode="email"
          autoComplete="off"
          spellCheck={false}
          aria-invalid={emailError || undefined}
          aria-describedby={emailError ? errorId : undefined}
        />
      </div>
      <div className="grid gap-2">
        <Select
          items={roles}
          value={role}
          onValueChange={(next) => {
            if (next !== null) setRole(next);
          }}
        >
          <SelectPrimitive.Label className="text-sm font-medium">역할</SelectPrimitive.Label>
          <SelectTrigger className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {roles.map((item) => (
              <SelectItem key={item.value} value={item.value}>
                {item.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      {error && (
        <p id={errorId} role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}
      <div>
        <Button type="submit" aria-disabled={busy || undefined}>
          초대
        </Button>
      </div>
    </form>
  );
}
