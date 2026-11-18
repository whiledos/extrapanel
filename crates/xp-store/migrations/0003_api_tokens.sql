-- Phase 2: API tokens. Only the SHA-256 of a token is stored.
CREATE TABLE api_tokens (
    id           TEXT PRIMARY KEY NOT NULL,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    -- first characters of the token, so people can tell tokens apart
    prefix       TEXT NOT NULL,
    -- highest level the token may use: read | write | manage
    scope        TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER,
    expires_at   INTEGER
) STRICT;
CREATE INDEX api_tokens_user ON api_tokens(user_id);
