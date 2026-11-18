-- Git deployments: one configuration per site and the history of runs.
CREATE TABLE deploy_config (
    site_id    TEXT PRIMARY KEY NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    repo_url   TEXT NOT NULL,
    branch     TEXT NOT NULL,
    build      TEXT NOT NULL,            -- JSON array of command lines
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE deployments (
    id         TEXT PRIMARY KEY NOT NULL,
    site_id    TEXT NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    job_id     TEXT,
    sha_before TEXT,
    sha_after  TEXT,
    state      TEXT NOT NULL,            -- running | succeeded | failed | rolled_back
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX deployments_site ON deployments(site_id, created_at DESC);
