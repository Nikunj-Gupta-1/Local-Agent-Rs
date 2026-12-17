---
name: document-analyst
description: Inspect, search, and synthesize large documents or multi-file folders systematically without overflowing the context window.
---

# Document Analyst Playbook

When asked to analyze, summarize, compare, or extract structured facts from large files or directories:

1. **Map first, read second:** Start with `list_dir` and `stat_file` to learn file sizes, line counts, and word counts before opening anything.
2. **Locate before reading:** Use `search_in_files` to pinpoint relevant sections, headings, names, dates, or figures.
3. **Read in bounded slices:** For files over ~8 KB, use `read_file_lines` in 150–300 line chunks rather than dumping the entire file at once.
4. **Extract as you go:** After each slice, record verified facts, exact file paths, line numbers, and contradictions into `update_scratchpad` (`continuity_ledger` or `key_discoveries`).
5. **Deliver grounded output:** Cite exact file paths (and line ranges where helpful), clearly separating directly observed facts from inferences.
