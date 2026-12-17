---
name: deep-researcher
description: Perform fast, token-efficient two-stage web research using web_search snippets first and targeted query-filtered fetch_url calls only when deeper detail is needed, producing a well-cited report.
---

# Deep Researcher Playbook

Follow this two-stage grounding workflow to stay fast, accurate, and context-efficient:

## Stage 1 — Broad Discovery (Zero Scraping)
1. Formulate 1–3 focused `web_search` queries covering the core question, recent dates/versions, and contrasting viewpoints.
2. Read the returned titles, URLs, and snippets carefully. If snippets already answer the question with authoritative sources, synthesize directly without fetching full pages.

## Stage 2 — Targeted Deep Read
1. Pick only the top 1–3 highest-signal URLs (official docs, primary announcements, peer-reviewed or canonical sources).
2. Call `fetch_url(url, focus_query="<specific question you need answered from this page>")` so only the most relevant excerpts enter context.
3. If `fetch_url` offloads a long page to an `artifact_path` and you need a specific section, inspect targeted line ranges with `read_file_lines`.

## Stage 3 — Synthesize & Cite
1. Record key verified facts, dates, metrics, and URLs in `update_scratchpad` (`continuity_ledger`) during multi-step research.
2. Distinguish clearly between verified facts from sources and open uncertainties.
3. Always include clickable Markdown source links `[Title](url)` for claims drawn from the web.
