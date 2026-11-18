---
version: 1
slug: "web-src-layout-shell-tsx"
primary_target: "web/src/layout/Shell.tsx"
related_targets: []
---

# Panel shell and core screens (Operate)

Scope: whole web UI (shell, kit, dashboard, sites, jobs, settings). Mode: Operate. Redesign of a generic dark-graphite/blue look.

Audience and task: self-hosters and small agencies manage sites, certificates, services and jobs on their own VPS, in Russian or English, laptop by day, phone at night when something breaks.

## Direction contract

THESIS: A drafting sheet, not a dashboard. The panel records every change as a revision, the way an engineering drawing carries a title block, so each sheet states what it is, which revision, who changed it and its status. Refuses the dark-graphite-plus-blue-accent SaaS default.

OWN-WORLD: Tracing-paper ground (warm off-white, graphite-blue-black in dark), ink text, pencil-grey rules at 1px, one committed stamp-blue (ballpoint and rubber-stamp ink) carrying the left rail and every primary action, red revision-pencil for failure, amber and green only as state. Near-square corners (2-3px), no shadows except a single soft one on floating layers, status shown as flat bordered stamps. Golos Text (Cyrillic-native) for UI, JetBrains Mono only for figures, paths and config.

STORY: The operator reads the sheet, sees the state at a glance, acts, and sees a new revision appear in the title block with the job that made it.

FIRST VIEWPORT: Left rail 224px in solid stamp blue with paper-coloured active tab; top bar on paper with search/command, language, theme; dashboard is a 12-column grid of ruled panels (host load, services, sites, recent jobs) with the primary figures in tabular numerals; a full-width title block strip closes the page (host, panel version, agent, uptime). Primary action sits top right of the page header.

FORM: The Russian drawing title block (ЕСКД основная надпись) as the persistent signature, seed:c2d36f111e77f09b, candidate 7 of my grounded list (transit map, timetable, Swiss grid, departure board, container yard, Crouwel grid, drawing title block).

SIGNATURE MOVE: `TitleBlock` strip pinned to the bottom of dashboard, site and job sheets: ruled cells (Rev / Changed / By / Status), status as a stamp.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
