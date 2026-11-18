-- Databases the panel created (the passwords are shown once and never stored),
-- and the command that runs a site's own process (Node.js, Python).
CREATE TABLE databases (
    id         TEXT PRIMARY KEY NOT NULL,
    site_id    TEXT REFERENCES sites(id) ON DELETE SET NULL,
    engine     TEXT NOT NULL,            -- mysql | postgres
    name       TEXT NOT NULL,
    db_user    TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (engine, name)
) STRICT;

CREATE TABLE site_process (
    site_id    TEXT PRIMARY KEY NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    exec       TEXT NOT NULL,            -- JSON array of arguments
    workdir    TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
