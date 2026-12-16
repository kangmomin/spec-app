-- Why: DB가 새어도 링크를 열 수 없게 토큰 원문 대신 SHA-256만 둔다.
CREATE TABLE links (
    id BIGSERIAL PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    token_hash BYTEA NOT NULL UNIQUE,
    object_type TEXT NOT NULL CHECK (object_type IN ('folder', 'doc')),
    object_path TEXT NOT NULL CHECK (object_path <> ''),
    created_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ
);

CREATE INDEX links_project_idx ON links (project_id);
