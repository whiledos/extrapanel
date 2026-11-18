# Product

<!-- impeccable:product-schema 1 -->

<!-- Inferred from PLAN.md and the build conversation; the user asked to proceed without an interview. -->

## Platform

web

## Users

Self-hosters, freelancers and small agencies who run their own Linux VPS and host several sites (PHP/WordPress, Node, Python, static). They open the panel to create a site, issue a certificate, check a service, read a log, restore a backup. Often on a phone at night when something is down; mostly on a laptop. Many speak Russian, many English.

## Product Purpose

ExtraPanel is a web control panel for Linux servers, an alternative to FastPanel and CloudPanel. It manages sites, web servers (nginx, Apache), certificates, databases, backups, cron, files and services through a small unprivileged panel that talks to a root agent over a typed RPC. Success: a non-expert creates a working HTTPS site in under a minute, and an expert can still reach every setting.

## Positioning

Every change goes through one pipeline (snapshot, write, validate, reload, roll back) and is visible as a job with steps. The panel shows what it did and can undo it. No generic shell execution anywhere.

## Operating Context

Lists of sites, services and jobs; long-running tasks with live progress; config text; destructive actions that need care; two user modes (Simple, Full); RBAC by section and level; command palette; English and Russian.

## Capabilities and Constraints

React + TypeScript + Vite + Tailwind 4 front end, bundled into the Rust binary. Must stay light (served from a small VPS). Both languages ship complete; strings live in `web/src/lib/i18n.tsx`. Licensing model and final domain are undecided.

## Brand Commitments

Name: ExtraPanel. No logo exists yet. No fixed palette; the current look is judged generic and is to be replaced.

## Evidence on Hand

No customers, testimonials or benchmarks. Do not invent any.

## Product Principles

1. Show what the panel did: jobs, steps, diffs, history.
2. Safe by default, reversible where possible; destructive actions cost a deliberate second step.
3. Simple mode hides nothing it cannot explain; Full mode hides nothing.
4. Calm under failure: errors say what broke and what to do.

## Accessibility & Inclusion

Keyboard-complete, visible focus, WCAG AA contrast, reduced-motion respected, works at phone width.
