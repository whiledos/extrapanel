-- Phase 1: what a site was created from, its app port, and certificate metadata.
ALTER TABLE sites ADD COLUMN template TEXT;
ALTER TABLE sites ADD COLUMN template_values TEXT NOT NULL DEFAULT '{}';
ALTER TABLE sites ADD COLUMN app_port INTEGER;
ALTER TABLE sites ADD COLUMN error TEXT;

-- Metadata only: the private key lives on disk, written by the agent.
CREATE TABLE site_certs (
    site_id    TEXT PRIMARY KEY NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    mode       TEXT NOT NULL,
    info       TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
