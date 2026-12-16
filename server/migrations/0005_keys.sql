-- Why: key마다 내부 사용자를 두어 실시간 편집·자동 기록의 "고친 사람"으로 쓴다. 초대·로그인 조회는 'google'만 본다.
ALTER TABLE users ADD COLUMN kind TEXT NOT NULL DEFAULT 'google' CHECK (kind IN ('google', 'key'));

-- Why: DB가 새어도 key를 쓸 수 없게 원문 대신 SHA-256만 둔다.
CREATE TABLE access_keys (
    id BIGSERIAL PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (name <> ''),
    token_hash BYTEA NOT NULL UNIQUE,
    scope TEXT NOT NULL CHECK (scope IN ('read', 'full')),
    user_id BIGINT NOT NULL REFERENCES users (id),
    created_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ,
    last_used_at TIMESTAMPTZ
);

CREATE INDEX access_keys_project_idx ON access_keys (project_id);
