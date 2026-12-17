---
name: long-form-writer
description: Write complete, high-quality multi-thousand-word chapters, fiction, articles, or reports incrementally without placeholders while preserving continuity across scenes and chapters.
---

# Long-Form Writer Playbook

Use this workflow whenever writing a long chapter (1,500+ words), multi-chapter story, or detailed long-form document:

## 1. Establish Continuity & Outline First
- Check `<working_memory>` (Rolling Summary, Continuity Ledger, Pinned Facts) before writing.
- If continuing an existing file, read ONLY the last ~35 lines via `read_file_lines` to match exact voice, tone, and trailing paragraph — do NOT re-read the entire book into context.
- Break the target length into concrete scenes or sections of ~800–1,200 words each.

## 2. Write Incrementally (Never Truncate or Stub)
- Write Section 1 with `write_file(path, content, append=false)` (or `append=true` if continuing an existing file).
- Write each subsequent section using `write_file(path, content, append=true)` with a clean blank-line separator.
- **Never** insert placeholders like `[scene continues]`, `[describe battle here]`, or `TODO`. Write full, vivid, complete prose in every chunk.
- Monitor `total_file_words` returned by `write_file` (or call `stat_file`) to confirm you genuinely reach the requested word count.

## 3. Maintain the Continuity Ledger
- After completing each major scene or chapter, call `update_scratchpad` with `continuity_ledger` (set `replace_ledger: true` to keep it crisp and updated) recording:
  - Characters introduced/present, relationships, and current emotional/physical states
  - Key plot events, timeline/setting details, and established rules/facts
  - Unresolved hooks, foreshadowing, and exact ending state of the chapter
  - Exact filename and current word count
- Pin non-negotiable user constraints (POV, tense, forbidden tropes, tone) via `pinned_facts`.

## 4. Final Quality Check
- Verify the file exists and meets the target word count with `stat_file`.
- Spot-check transitions with `read_file_lines` if needed before reporting completion.
