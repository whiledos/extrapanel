-- DNS zones and records. Zones of kind `local` are served by the PowerDNS on this host; the panel keeps
-- the records and pushes whole zones. `cloudflare` zones live at Cloudflare (remote_id is its zone id).
CREATE TABLE dns_zones (
    id         TEXT PRIMARY KEY NOT NULL,
    name       TEXT NOT NULL UNIQUE,
    kind       TEXT NOT NULL DEFAULT 'local',
    remote_id  TEXT,
    serial     INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE dns_records (
    id         TEXT PRIMARY KEY NOT NULL,
    zone_id    TEXT NOT NULL REFERENCES dns_zones(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,            -- relative to the zone, '@' for the apex
    rtype      TEXT NOT NULL,
    content    TEXT NOT NULL,
    ttl        INTEGER NOT NULL,
    priority   INTEGER,
    proxied    INTEGER NOT NULL DEFAULT 0,
    remote_id  TEXT,
    auto_site  TEXT,                     -- the site whose creation added this record
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX dns_records_zone ON dns_records(zone_id, name);
CREATE INDEX dns_records_site ON dns_records(auto_site) WHERE auto_site IS NOT NULL;
