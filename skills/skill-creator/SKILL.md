---
name: skill-creator
description: Create a new reusable local Agent Skill (SKILL.md) following the agentskills.io standard with clean YAML frontmatter and focused step-by-step instructions.
---

# Skill Creator Playbook

When the user asks you to create a new reusable skill:

1. **Choose a clean kebab-case name:** lowercase letters, digits, and hyphens only (e.g., `meeting-notes-formatter`, `travel-planner`).
2. **Write a crisp description:** 1–2 sentences explaining *what* the skill does and *when* the assistant should load it (this description appears in the compact startup catalog).
3. **Keep instructions modular and concrete:**
   - Put clear numbered steps, checklists, and output formatting rules inside `SKILL.md`.
   - Keep `SKILL.md` focused (~50–250 lines). Put bulky templates or schemas in `references/` so they are loaded only when needed.
   - If helper scripts are included under `scripts/`, keep them minimal, self-contained, and clearly documented (remember they require user approval before execution).
4. **Format:**
```markdown
---
name: your-skill-name
description: Concise description of what this skill does and when to trigger it.
---

# Skill Title
Step-by-step instructions...
```
5. **Save location:** Save workspace-specific skills to `.skills/<skill-name>/SKILL.md` inside the workspace root (or tell the user they can import it globally via the Skills Manager).
