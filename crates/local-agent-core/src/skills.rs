use crate::config::SkillsConfig;
use crate::types::{AssistantMode, SessionOverrides, SkillActivationState, SkillDetail, SkillSummary};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tar::Archive;
use url::Url;

const MAX_TARBALL_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: usize = 50 * 1024 * 1024;
const MAX_EXTRACTED_FILES: usize = 1_500;

pub const BUILTIN_STARTER_SKILLS: &[(&str, &str)] = &[
    (
        "windows-terminal",
        include_str!("../../../skills/windows-terminal/SKILL.md"),
    ),
    (
        "long-form-writer",
        include_str!("../../../skills/long-form-writer/SKILL.md"),
    ),
    (
        "deep-researcher",
        include_str!("../../../skills/deep-researcher/SKILL.md"),
    ),
    (
        "document-analyst",
        include_str!("../../../skills/document-analyst/SKILL.md"),
    ),
    (
        "skill-creator",
        include_str!("../../../skills/skill-creator/SKILL.md"),
    ),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CuratedSkillPack {
    pub id: &'static str,
    pub label: &'static str,
    pub source: &'static str,
    pub description: &'static str,
}

pub const CURATED_SKILL_PACKS: &[CuratedSkillPack] = &[
    CuratedSkillPack {
        id: "anthropic-official",
        label: "Anthropic Official Skills",
        source: "anthropics/skills",
        description: "PDF, DOCX, XLSX, PPTX, MCP Builder, Frontend Design, Webapp Testing & more",
    },
    CuratedSkillPack {
        id: "obra-superpowers",
        label: "Obra Superpowers",
        source: "obra/superpowers",
        description: "TDD, Systematic Debugging, Verification, Code Review, Plans & Brainstorming",
    },
    CuratedSkillPack {
        id: "roblox-skills",
        label: "Roblox & Luau Dev",
        source: "AshExplained/roblox-skills",
        description: "Luau architecture, DataStore, RemoteEvents security, Roblox Studio & live ops",
    },
    CuratedSkillPack {
        id: "gamedev-awesome",
        label: "Game Dev (Godot/Unity/Unreal/Phaser)",
        source: "gamedev-skills/awesome-gamedev-agent-skills",
        description: "Game engine playbooks for Godot, Unity, Unreal Engine, and Phaser",
    },
    CuratedSkillPack {
        id: "addyosmani-engineering",
        label: "Addy Osmani Engineering Skills",
        source: "addyosmani/agent-skills",
        description: "Production software engineering lifecycle: Define, Plan, Build, Verify, Review, Ship",
    },
];

pub fn infer_skill_category(name: &str, description: &str, source: &str) -> String {
    if source == "builtin" {
        return "Built-in".to_string();
    }
    let hay = format!("{} {}", name.to_ascii_lowercase(), description.to_ascii_lowercase());
    if hay.contains("roblox")
        || hay.contains("luau")
        || hay.contains("godot")
        || hay.contains("unity")
        || hay.contains("unreal")
        || hay.contains("phaser")
        || hay.contains("blender")
        || hay.contains("three.js")
        || hay.contains("gamedev")
        || hay.contains("game dev")
    {
        return "Roblox & GameDev".to_string();
    }
    if hay.contains("python")
        || hay.contains("java")
        || hay.contains("rust")
        || hay.contains("golang")
        || hay.contains(" go ")
        || hay.contains("c++")
        || hay.contains("cpp")
        || hay.contains("csharp")
        || hay.contains("c#")
        || hay.contains("typescript")
        || hay.contains("javascript")
        || hay.contains("sql")
    {
        if hay.contains("react")
            || hay.contains("next")
            || hay.contains("nest")
            || hay.contains("fastapi")
            || hay.contains("django")
            || hay.contains("spring")
            || hay.contains("tailwind")
            || hay.contains("flutter")
            || hay.contains("android")
            || hay.contains("frontend")
            || hay.contains("webapp")
            || hay.contains("playwright")
        {
            return "Web & Frameworks".to_string();
        }
        if hay.contains("pandas")
            || hay.contains("numpy")
            || hay.contains("pytorch")
            || hay.contains("scikit")
            || hay.contains("duckdb")
            || hay.contains("ollama")
            || hay.contains("huggingface")
            || hay.contains("gguf")
            || hay.contains("machine learning")
        {
            return "Data & AI".to_string();
        }
        return "Core Languages".to_string();
    }
    if hay.contains("react")
        || hay.contains("next.js")
        || hay.contains("tailwind")
        || hay.contains("nestjs")
        || hay.contains("fastapi")
        || hay.contains("spring")
        || hay.contains("flutter")
        || hay.contains("android")
        || hay.contains("frontend")
        || hay.contains("playwright")
        || hay.contains("web-artifacts")
    {
        return "Web & Frameworks".to_string();
    }
    if hay.contains("pandas")
        || hay.contains("pytorch")
        || hay.contains("ollama")
        || hay.contains("llama.cpp")
        || hay.contains("huggingface")
        || hay.contains("duckdb")
        || hay.contains("claude-api")
        || hay.contains("mcp")
    {
        return "Data & AI".to_string();
    }
    if hay.contains("powershell")
        || hay.contains("windows")
        || hay.contains("docker")
        || hay.contains("wsl")
        || hay.contains("ffmpeg")
        || hay.contains("imagemagick")
        || hay.contains("yt-dlp")
        || hay.contains("pandoc")
        || hay.contains("git")
        || hay.contains("github cli")
        || hay.contains("terminal")
        || hay.contains("bash")
        || hay.contains("latex")
        || hay.contains("typst")
    {
        return "Windows & CLI".to_string();
    }
    if hay.contains("pdf")
        || hay.contains("docx")
        || hay.contains("xlsx")
        || hay.contains("pptx")
        || hay.contains("spreadsheet")
        || hay.contains("document")
    {
        return "Documents".to_string();
    }
    if hay.contains("debug")
        || hay.contains("test")
        || hay.contains("review")
        || hay.contains("refactor")
        || hay.contains("security")
        || hay.contains("architecture")
        || hay.contains("plan")
        || hay.contains("verification")
        || hay.contains("superpower")
    {
        return "Engineering".to_string();
    }
    "Creative & General".to_string()
}

#[derive(Debug, Clone)]
pub struct LoadedSkill {
    pub summary: SkillSummary,
    pub dir: PathBuf,
    pub body: String,
    pub references: Vec<String>,
    pub scripts: Vec<String>,
}

/// Sanitize a skill name into safe lowercase `[a-z0-9_-]` characters.
pub fn sanitize_skill_name(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            last_dash = false;
        } else if (ch == '-' || ch.is_whitespace() || ch == '.') && !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').chars().take(64).collect()
}

/// Resilient `agentskills.io` `SKILL.md` parser handling CRLF, quoted strings,
/// multiline YAML scalars (`|`, `>`, `|-`, `>-`), and arbitrary extra frontmatter fields.
pub fn parse_skill_md(raw: &str, fallback_name: &str) -> (String, String, String) {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim_start_matches('\u{feff}');

    let mut name = String::new();
    let mut description = String::new();
    let mut body = trimmed.to_string();

    if let Some(rest) = trimmed.strip_prefix("---\n")
        && let Some(end_idx) = rest.find("\n---")
    {
        let fm = &rest[..end_idx];
        let after = &rest[end_idx + 4..];
        body = after.trim_start_matches(['\r', '\n']).to_string();

        let lines: Vec<&str> = fm.lines().collect();
        let mut i = 0usize;
        while i < lines.len() {
            let line = lines[i];
            if line.starts_with(' ') || line.starts_with('\t') || line.trim().is_empty() || line.trim_start().starts_with('#') {
                i += 1;
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val_raw = v.trim();
                let value = if matches!(val_raw, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
                    let mut block = Vec::new();
                    i += 1;
                    while i < lines.len() {
                        let next = lines[i];
                        if next.starts_with(' ') || next.starts_with('\t') || next.trim().is_empty() {
                            block.push(next.trim());
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    block.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
                } else {
                    i += 1;
                    unquote_yaml_scalar(val_raw)
                };

                if key == "name" && !value.is_empty() {
                    name = value;
                } else if key == "description" && !value.is_empty() {
                    description = value;
                }
            } else {
                i += 1;
            }
        }
    }

    let final_name = {
        let candidate = sanitize_skill_name(if name.is_empty() { fallback_name } else { &name });
        if candidate.is_empty() {
            sanitize_skill_name(fallback_name)
        } else {
            candidate
        }
    };

    if description.is_empty() {
        description = body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("Local agent skill")
            .chars()
            .take(180)
            .collect();
    }

    (final_name, description, body)
}

fn unquote_yaml_scalar(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\n", " ")
            .trim()
            .to_string()
    } else {
        trimmed.to_string()
    }
}

/// Seed the 4 built-in starter general-purpose skills into `global_skills_dir` if missing.
pub fn seed_builtin_skills(global_skills_dir: &Path) {
    let _ = std::fs::create_dir_all(global_skills_dir);
    for (name, content) in BUILTIN_STARTER_SKILLS {
        let dir = global_skills_dir.join(name);
        let md_path = dir.join("SKILL.md");
        if !md_path.exists() && std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(&md_path, content);
        }
    }
}

fn list_subdir_rel_files(base: &Path, sub: &str) -> Vec<String> {
    let dir = base.join(sub);
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stack = vec![dir];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file()
                && let Ok(rel) = p.strip_prefix(base)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out.sort();
    out
}

#[derive(Debug, Clone)]
pub struct SkillRegistry {
    skills: BTreeMap<String, LoadedSkill>,
}

impl SkillRegistry {
    /// Discover all installed skills from `global_skills_dir` and optional `workspace_root/.skills/`.
    pub fn discover(
        global_skills_dir: &Path,
        workspace_root: Option<&Path>,
        cfg: &SkillsConfig,
    ) -> Self {
        let builtin_names: HashSet<&str> = BUILTIN_STARTER_SKILLS.iter().map(|(n, _)| *n).collect();
        let disabled: HashSet<String> = cfg
            .disabled_skills
            .iter()
            .map(|s| sanitize_skill_name(s))
            .collect();

        let mut map: BTreeMap<String, LoadedSkill> = BTreeMap::new();

        // 1. Global skills directory (includes seeded built-in starters)
        Self::scan_root(global_skills_dir, "global", &builtin_names, &disabled, &mut map);

        // 2. Workspace-local `.skills/` directory (overrides global by name)
        if let Some(ws) = workspace_root {
            let ws_skills = ws.join(".skills");
            if ws_skills.is_dir() {
                Self::scan_root(&ws_skills, "workspace", &builtin_names, &disabled, &mut map);
            }
        }

        Self { skills: map }
    }

    fn scan_root(
        root: &Path,
        default_source: &str,
        builtin_names: &HashSet<&str>,
        disabled: &HashSet<String>,
        out: &mut BTreeMap<String, LoadedSkill>,
    ) {
        if !root.is_dir() {
            return;
        }
        let Ok(rd) = std::fs::read_dir(root) else {
            return;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let dir = entry.path();
            let md_path = dir.join("SKILL.md");
            if !md_path.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&md_path) else {
                continue;
            };
            let fallback_name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("skill");
            let (name, description, body) = parse_skill_md(&raw, fallback_name);
            if name.is_empty() {
                continue;
            }
            let references = list_subdir_rel_files(&dir, "references");
            let scripts = list_subdir_rel_files(&dir, "scripts");
            let source = if default_source == "global" && builtin_names.contains(name.as_str()) {
                "builtin".to_string()
            } else {
                default_source.to_string()
            };
            let enabled = !disabled.contains(&name);
            let category = infer_skill_category(&name, &description, &source);
            let summary = SkillSummary {
                name: name.clone(),
                description,
                source,
                category,
                path: md_path.to_string_lossy().to_string(),
                enabled,
                has_scripts: !scripts.is_empty(),
                has_references: !references.is_empty(),
            };
            out.insert(
                name,
                LoadedSkill {
                    summary,
                    dir,
                    body,
                    references,
                    scripts,
                },
            );
        }
    }

    pub fn list_summaries(&self) -> Vec<SkillSummary> {
        self.skills.values().map(|s| s.summary.clone()).collect()
    }

    pub fn get_detail(&self, name: &str) -> Option<SkillDetail> {
        let key = sanitize_skill_name(name);
        self.skills.get(&key).map(|s| SkillDetail {
            summary: s.summary.clone(),
            body: s.body.clone(),
            references: s.references.clone(),
            scripts: s.scripts.clone(),
        })
    }

    /// Return enabled skill root directories so `read_file` / `read_file_lines` can read `references/`.
    pub fn skill_dirs(&self) -> Vec<PathBuf> {
        self.skills
            .values()
            .filter(|s| s.summary.enabled)
            .map(|s| s.dir.clone())
            .collect()
    }

    /// Return ALL installed skill root directories (so Router-activated skills can always read references/scripts).
    pub fn all_skill_dirs(&self) -> Vec<PathBuf> {
        self.skills.values().map(|s| s.dir.clone()).collect()
    }

    /// Resolve the directory of a specific installed skill by name.
    pub fn skill_dir_for(&self, name: &str) -> Option<PathBuf> {
        let key = sanitize_skill_name(name);
        self.skills.get(&key).map(|s| s.dir.clone())
    }

    /// Compute the effective per-session activation state for any installed skill.
    pub fn activation_state_for(
        &self,
        name: &str,
        mode: AssistantMode,
        cfg: &SkillsConfig,
        overrides: &SessionOverrides,
    ) -> SkillActivationState {
        let key = sanitize_skill_name(name);
        let Some(skill) = self.skills.get(&key) else {
            return SkillActivationState::Off;
        };
        if overrides.pinned_skills_off.contains(&key) {
            return SkillActivationState::PinnedOff;
        }
        if overrides.pinned_skills_on.contains(&key) {
            return SkillActivationState::PinnedOn;
        }
        if !skill.summary.enabled {
            return SkillActivationState::Off;
        }
        if mode == AssistantMode::Light {
            if cfg.light_mode_builtin_only {
                if skill.summary.source == "builtin" {
                    SkillActivationState::Builtin
                } else {
                    SkillActivationState::Off
                }
            } else if skill.summary.source == "builtin" {
                SkillActivationState::Builtin
            } else {
                SkillActivationState::RouterReady
            }
        } else {
            // Deep Mode: respect Router's active_skills if it has routed; otherwise default to built-ins + enabled
            let router_on = overrides.skill_router_enabled.unwrap_or(cfg.router_enabled);
            if router_on {
                if let Some(ref routed) = overrides.active_skills {
                    if overrides.injected_skills.contains(&key) {
                        SkillActivationState::RouterInjected
                    } else if routed.contains(&key) {
                        SkillActivationState::RouterReady
                    } else {
                        SkillActivationState::Off
                    }
                } else if skill.summary.source == "builtin" {
                    SkillActivationState::Builtin
                } else {
                    SkillActivationState::Off
                }
            } else if skill.summary.source == "builtin" {
                SkillActivationState::Builtin
            } else {
                SkillActivationState::RouterReady
            }
        }
    }

    /// Return the effective active skill names for a session/mode.
    pub fn effective_active_skills(
        &self,
        mode: AssistantMode,
        cfg: &SkillsConfig,
        overrides: &SessionOverrides,
    ) -> Vec<String> {
        if !cfg.enabled {
            return Vec::new();
        }
        self.skills
            .keys()
            .filter(|name| {
                !matches!(
                    self.activation_state_for(name, mode, cfg, overrides),
                    SkillActivationState::Off | SkillActivationState::PinnedOff
                )
            })
            .cloned()
            .collect()
    }

    /// Compact 1-line catalog of ALL installed skills for the Deep Mode Capability Router (no pre-filtering).
    pub fn build_router_catalog(&self, overrides: &SessionOverrides) -> String {
        let mut lines = Vec::with_capacity(self.skills.len());
        for s in self.skills.values() {
            let status = if overrides.pinned_skills_on.contains(&s.summary.name) {
                "PINNED_ON"
            } else if overrides.pinned_skills_off.contains(&s.summary.name) {
                "PINNED_OFF"
            } else if !s.summary.enabled {
                "GLOBALLY_OFF"
            } else if overrides
                .active_skills
                .as_ref()
                .map(|a| a.contains(&s.summary.name))
                .unwrap_or(s.summary.source == "builtin")
            {
                "ON"
            } else {
                "OFF"
            };
            let desc: String = s
                .summary
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(120)
                .collect();
            let extra = if s.summary.has_scripts { " [has scripts]" } else { "" };
            lines.push(format!("- {} [{}]: {desc}{extra}", s.summary.name, status));
        }
        lines.join("\n")
    }

    /// Auto-inject full bodies of top 1-2 Router-selected skills (with `skill_dir`, `scripts`, and `references` headers)
    /// capped at `cfg.max_injected_chars` (~12,000 chars / ~3k tokens).
    pub fn build_injected_skills_block(
        &self,
        injected_names: &[String],
        cfg: &SkillsConfig,
    ) -> String {
        if !cfg.enabled || injected_names.is_empty() {
            return String::new();
        }
        let budget = cfg.max_injected_chars.max(2_000);
        let mut used = 0usize;
        let mut sections = Vec::new();
        for name in injected_names.iter().take(cfg.max_injected_skills.clamp(1, 3)) {
            let key = sanitize_skill_name(name);
            let Some(skill) = self.skills.get(&key) else {
                continue;
            };
            let mut header = format!(
                "### Skill: `{}`\n- skill_dir: `{}`\n",
                skill.summary.name,
                skill.dir.to_string_lossy()
            );
            if !skill.scripts.is_empty() {
                header.push_str(&format!(
                    "- bundled scripts (run via `run_skill_script(skill_name=\"{}\", script=\"...\", args=[...])`): {}\n",
                    skill.summary.name,
                    skill.scripts.iter().take(12).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            if !skill.references.is_empty() {
                header.push_str(&format!(
                    "- references (read via `read_file` using full path `<skill_dir>/<ref>`): {}\n",
                    skill.references.iter().take(12).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            let remaining = budget.saturating_sub(used + header.len() + 64);
            if remaining < 400 {
                break;
            }
            let body_clip: String = skill.body.chars().take(remaining).collect();
            let block = format!("{header}\n{body_clip}");
            used += block.len();
            sections.push(block);
        }
        if sections.is_empty() {
            return String::new();
        }
        format!(
            "\n## Active Specialized Skills (Auto-Loaded by Capability Router)\n\
             Follow these loaded playbooks directly:\n\n{}",
            sections.join("\n\n---\n\n")
        )
    }

    /// Stage 1 Progressive Disclosure: compact catalog for the session's active (non-injected) skills.
    pub fn build_session_catalog(
        &self,
        mode: AssistantMode,
        cfg: &SkillsConfig,
        overrides: &SessionOverrides,
    ) -> String {
        if !cfg.enabled {
            return String::new();
        }
        let active_names = self.effective_active_skills(mode, cfg, overrides);
        let injected_set: HashSet<&str> = overrides.injected_skills.iter().map(String::as_str).collect();
        let ready: Vec<&LoadedSkill> = active_names
            .iter()
            .filter(|n| !injected_set.contains(n.as_str()))
            .filter_map(|n| self.skills.get(n))
            .collect();
        if ready.is_empty() {
            return String::new();
        }
        let cap = cfg.max_catalog_entries.max(1);
        let mut lines = vec![
            String::new(),
            "## Available Local Skills (Progressive Disclosure)".to_string(),
            "Call `load_skill(name)` when a task matches one of these skills to load its full playbook (and use `run_skill_script` for bundled scripts):".to_string(),
        ];
        for s in ready.iter().take(cap) {
            let desc: String = s.summary.description.chars().take(160).collect();
            lines.push(format!("- `{}`: {desc}", s.summary.name));
        }
        if ready.len() > cap {
            lines.push(format!(
                "- _(... and {} more active skills — call `search_skills(query)` to find them.)_",
                ready.len() - cap
            ));
        }
        lines.join("\n")
    }

    /// Stage 1 Progressive Disclosure: compact static catalog (`name: description`) for KV-cached prompt.
    pub fn build_static_catalog(&self, cfg: &SkillsConfig) -> String {
        if !cfg.enabled {
            return String::new();
        }
        let enabled: Vec<&LoadedSkill> = self.skills.values().filter(|s| s.summary.enabled).collect();
        if enabled.is_empty() {
            return String::new();
        }
        let cap = cfg.max_catalog_entries.max(1);
        let mut lines = vec![
            String::new(),
            "## Available Local Skills (Progressive Disclosure)".to_string(),
            "Call `load_skill(name)` when a task matches one of these skills to load its full playbook:".to_string(),
        ];
        for s in enabled.iter().take(cap) {
            let desc: String = s.summary.description.chars().take(160).collect();
            lines.push(format!("- `{}`: {desc}", s.summary.name));
        }
        if enabled.len() > cap {
            lines.push(format!(
                "- _(... and {} more enabled skills — call `search_skills(query)` to find them.)_",
                enabled.len() - cap
            ));
        }
        lines.join("\n")
    }

    /// Stage 2 Progressive Disclosure: load full `SKILL.md` playbook on demand.
    pub fn load_skill_tool(&self, name: &str) -> Value {
        let key = sanitize_skill_name(name);
        let Some(skill) = self.skills.get(&key) else {
            let available: Vec<&str> = self
                .skills
                .values()
                .filter(|s| s.summary.enabled)
                .take(15)
                .map(|s| s.summary.name.as_str())
                .collect();
            return json!({
                "ok": false,
                "error": format!("Skill '{name}' not found. Call search_skills or check available skills."),
                "available_skills": available,
            });
        };
        if !skill.summary.enabled {
            return json!({
                "ok": false,
                "error": format!("Skill '{}' is currently disabled. Enable it in Skills Manager to use it.", skill.summary.name),
            });
        }
        let ref_abs: Vec<String> = skill
            .references
            .iter()
            .map(|r| skill.dir.join(r).to_string_lossy().to_string())
            .collect();
        json!({
            "ok": true,
            "name": skill.summary.name,
            "source": skill.summary.source,
            "category": skill.summary.category,
            "skill_dir": skill.dir.to_string_lossy(),
            "description": skill.summary.description,
            "instructions": skill.body,
            "references": skill.references,
            "reference_paths": ref_abs,
            "scripts": skill.scripts,
            "note": if skill.scripts.is_empty() {
                "Follow the instructions above."
            } else {
                "To run any bundled script above, call `run_skill_script(skill_name, script, args)` — it automatically resolves the script's absolute path and runtime (.py/.js/.ps1/.sh) in your workspace cwd."
            }
        })
    }

    /// Search across all installed skills (including those beyond `max_catalog_entries`).
    pub fn search_skills_tool(&self, query: &str) -> Value {
        let q = query.trim().to_ascii_lowercase();
        let terms: Vec<&str> = q.split_whitespace().filter(|w| !w.is_empty()).collect();
        let mut hits: Vec<(usize, &LoadedSkill)> = self
            .skills
            .values()
            .filter(|s| s.summary.enabled)
            .filter_map(|s| {
                if terms.is_empty() {
                    return Some((1, s));
                }
                let hay = format!(
                    "{} {}",
                    s.summary.name.to_ascii_lowercase(),
                    s.summary.description.to_ascii_lowercase()
                );
                let score: usize = terms.iter().filter(|&&t| hay.contains(t)).count();
                if score > 0 { Some((score, s)) } else { None }
            })
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.summary.name.cmp(&b.1.summary.name)));
        let matches: Vec<Value> = hits
            .into_iter()
            .take(20)
            .map(|(_, s)| {
                json!({
                    "name": s.summary.name,
                    "description": s.summary.description,
                    "source": s.summary.source,
                    "enabled": s.summary.enabled,
                    "has_scripts": s.summary.has_scripts,
                    "has_references": s.summary.has_references,
                })
            })
            .collect();
        json!({
            "ok": true,
            "query": query,
            "count": matches.len(),
            "matches": matches,
        })
    }
}

/// Parse GitHub repo URL or `owner/repo` shorthand into `(owner, repo, optional_branch, optional_subpath)`.
pub fn parse_github_source(raw: &str) -> Option<(String, String, Option<String>, Option<String>)> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains("://") && !trimmed.starts_with("github.com") {
        let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() == 2
            && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        {
            return Some((parts[0].to_string(), parts[1].trim_end_matches(".git").to_string(), None, None));
        }
        return None;
    }

    let normalized = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&normalized).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "github.com" && host != "www.github.com" {
        return None;
    }
    let segs: Vec<&str> = parsed
        .path_segments()?
        .filter(|s| !s.is_empty())
        .collect();
    if segs.len() < 2 {
        return None;
    }
    let owner = segs[0].to_string();
    let repo = segs[1].trim_end_matches(".git").to_string();
    if segs.len() >= 4 && segs[2] == "tree" {
        let branch = segs[3].to_string();
        let subpath = if segs.len() > 4 {
            Some(segs[4..].join("/"))
        } else {
            None
        };
        Some((owner, repo, Some(branch), subpath))
    } else {
        Some((owner, repo, None, None))
    }
}

/// Safe recursive copy of a skill directory (skipping symlinks & hidden `.git` dirs).
fn copy_skill_dir_safe(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("Failed creating {}: {e}", dst.display()))?;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    let mut file_count = 0usize;
    while let Some((cur_src, cur_dst)) = stack.pop() {
        let rd = std::fs::read_dir(&cur_src)
            .map_err(|e| format!("Failed reading {}: {e}", cur_src.display()))?;
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            if name == ".git" || name == "node_modules" {
                continue;
            }
            let next_src = entry.path();
            let next_dst = cur_dst.join(&name);
            if ft.is_dir() {
                std::fs::create_dir_all(&next_dst)
                    .map_err(|e| format!("Failed creating dir: {e}"))?;
                stack.push((next_src, next_dst));
            } else if ft.is_file() {
                file_count += 1;
                if file_count > MAX_EXTRACTED_FILES {
                    return Err("Skill exceeds maximum file limit.".to_string());
                }
                std::fs::copy(&next_src, &next_dst)
                    .map_err(|e| format!("Failed copying {}: {e}", next_src.display()))?;
            }
        }
    }
    Ok(())
}

/// Discover every directory containing a `SKILL.md` under `root` and import each into `dest_skills_dir`.
pub fn import_skills_from_dir(
    root: &Path,
    dest_skills_dir: &Path,
) -> Result<Vec<SkillSummary>, String> {
    if !root.is_dir() {
        return Err(format!("Directory does not exist: {}", root.display()));
    }
    std::fs::create_dir_all(dest_skills_dir)
        .map_err(|e| format!("Failed creating skills dir: {e}"))?;

    let mut skill_dirs = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 {
            continue;
        }
        let md = dir.join("SKILL.md");
        if md.is_file() {
            skill_dirs.push(dir);
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if matches!(name.to_str(), Some(".git" | "node_modules" | "target" | "__pycache__")) {
                continue;
            }
            stack.push((entry.path(), depth + 1));
        }
    }

    if skill_dirs.is_empty() {
        return Err("No SKILL.md files found in source directory.".to_string());
    }

    skill_dirs.sort();
    let mut imported = Vec::new();
    for sdir in skill_dirs {
        let md_path = sdir.join("SKILL.md");
        let Ok(raw) = std::fs::read_to_string(&md_path) else {
            continue;
        };
        let fallback = sdir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("imported-skill");
        let (name, description, _body) = parse_skill_md(&raw, fallback);
        if name.is_empty() {
            continue;
        }
        let dest = dest_skills_dir.join(&name);
        let same_dir = dest.exists()
            && std::fs::canonicalize(&sdir)
                .ok()
                .zip(std::fs::canonicalize(&dest).ok())
                .is_some_and(|(a, b)| a == b);
        if !same_dir {
            if dest.exists() {
                let _ = std::fs::remove_dir_all(&dest);
            }
            copy_skill_dir_safe(&sdir, &dest)?;
        }
        let refs = list_subdir_rel_files(&dest, "references");
        let scripts = list_subdir_rel_files(&dest, "scripts");
        let category = infer_skill_category(&name, &description, "global");
        imported.push(SkillSummary {
            name,
            description,
            source: "global".to_string(),
            category,
            path: dest.join("SKILL.md").to_string_lossy().to_string(),
            enabled: true,
            has_scripts: !scripts.is_empty(),
            has_references: !refs.is_empty(),
        });
    }
    Ok(imported)
}

/// Safely unpack a gzipped tarball into `dest` rejecting `tar-slip` (`../`, root paths),
/// symlinks, zip bombs (>50MB), and excessive file counts.
pub fn extract_tar_gz_safe(bytes: &[u8], dest: &Path) -> Result<PathBuf, String> {
    let gz = GzDecoder::new(bytes);
    let mut archive = Archive::new(gz);
    let mut total_bytes = 0usize;
    let mut total_files = 0usize;
    let mut top_dir: Option<PathBuf> = None;

    for entry_res in archive
        .entries()
        .map_err(|e| format!("Invalid tar.gz archive: {e}"))?
    {
        let mut entry = entry_res.map_err(|e| format!("Corrupt tar entry: {e}"))?;
        let etype = entry.header().entry_type();
        if etype.is_symlink() || etype.is_hard_link() {
            continue;
        }
        if !etype.is_file() && !etype.is_dir() {
            continue;
        }
        let rel = entry
            .path()
            .map_err(|e| format!("Invalid entry path: {e}"))?
            .into_owned();

        // Strict tar-slip validation
        let mut normal_comps = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(c) => normal_comps.push(c),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!("Blocked unsafe path in archive: {}", rel.display()));
                }
            }
        }
        if top_dir.is_none()
            && (etype.is_dir() || normal_comps.len() >= 2)
            && let Some(first) = normal_comps.first()
        {
            top_dir = Some(dest.join(first));
        }

        total_files += 1;
        if total_files > MAX_EXTRACTED_FILES {
            return Err("Archive exceeds maximum entry count (1,500).".to_string());
        }

        let target = dest.join(&rel);
        if etype.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| format!("Extract dir failed: {e}"))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Extract parent failed: {e}"))?;
        }
        let mut buf = Vec::new();
        let cap = (MAX_EXTRACTED_BYTES.saturating_sub(total_bytes) + 1) as u64;
        entry
            .by_ref()
            .take(cap)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Extract read failed: {e}"))?;
        total_bytes = total_bytes.saturating_add(buf.len());
        if total_bytes > MAX_EXTRACTED_BYTES {
            return Err("Archive exceeds maximum extracted size (50 MB).".to_string());
        }
        std::fs::write(&target, &buf).map_err(|e| format!("Extract write failed: {e}"))?;
    }

    Ok(top_dir.filter(|p| p.is_dir()).unwrap_or_else(|| dest.to_path_buf()))
}

/// Download and import single-skill or multi-skill GitHub repos (e.g., `anthropics/skills`,
/// `obra/superpowers`, or `.../tree/main/skills/docx`) using pure-Rust tarball extraction.
pub async fn import_from_github(
    raw_url: &str,
    dest_skills_dir: &Path,
) -> Result<Vec<SkillSummary>, String> {
    let (owner, repo, branch_opt, subpath_opt) = parse_github_source(raw_url)
        .ok_or_else(|| format!("Unsupported GitHub URL or repo shorthand: '{raw_url}'"))?;

    let branches: Vec<String> = match branch_opt {
        Some(b) => vec![b],
        None => vec!["main".to_string(), "master".to_string()],
    };

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(60))
        .user_agent("Local-Agent-Rs/1.5")
        .build()
        .expect("github client builds");

    let mut downloaded: Option<Vec<u8>> = None;
    let mut last_err = String::new();

    for br in &branches {
        let tar_url = format!("https://codeload.github.com/{owner}/{repo}/tar.gz/{br}");
        match client.get(&tar_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                let mut bytes = Vec::new();
                let mut stream = resp.bytes_stream();
                use futures_util::StreamExt;
                while let Some(chunk_res) = stream.next().await {
                    let chunk = chunk_res.map_err(|e| format!("Download error: {e}"))?;
                    if bytes.len() + chunk.len() > MAX_TARBALL_DOWNLOAD_BYTES {
                        return Err("GitHub archive exceeds 25 MB safety limit.".to_string());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                downloaded = Some(bytes);
                break;
            }
            Ok(resp) => {
                last_err = format!("HTTP {} for branch '{br}'", resp.status().as_u16());
            }
            Err(err) => {
                last_err = err.to_string();
            }
        }
    }

    let bytes = downloaded.ok_or_else(|| {
        format!("Could not download GitHub repo '{owner}/{repo}' ({last_err})")
    })?;

    let tmp = tempfile::tempdir().map_err(|e| format!("Temp dir failed: {e}"))?;
    let root_dir = extract_tar_gz_safe(&bytes, tmp.path())?;
    let scan_target = match subpath_opt {
        Some(ref sub) => {
            let candidate = root_dir.join(sub);
            if !candidate.is_dir() {
                return Err(format!("Subpath '{sub}' not found in '{owner}/{repo}'."));
            }
            candidate
        }
        None => root_dir,
    };

    import_skills_from_dir(&scan_target, dest_skills_dir)
}

pub fn delete_user_skill(name: &str, global_skills_dir: &Path) -> Result<bool, String> {
    let key = sanitize_skill_name(name);
    if key.is_empty() {
        return Ok(false);
    }
    if BUILTIN_STARTER_SKILLS.iter().any(|(n, _)| *n == key) {
        return Err(format!(
            "Built-in starter skill '{key}' cannot be deleted — toggle it OFF to disable it instead."
        ));
    }
    let dir = global_skills_dir.join(&key);
    if !dir.is_dir() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&dir).map_err(|e| format!("Failed deleting skill '{key}': {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    #[test]
    fn parses_crlf_multiline_frontmatter_and_rejects_tar_slip() {
        let md = "---\r\nname: \"My Cool Skill!\"\r\ndescription: >-\r\n  Handles multi-line\r\n  descriptions cleanly.\r\nlicense: MIT\r\n---\r\n\r\n# Instructions\r\nDo step 1.\r\n";
        let (name, desc, body) = parse_skill_md(md, "fallback");
        assert_eq!(name, "my-cool-skill");
        assert_eq!(desc, "Handles multi-line descriptions cleanly.");
        assert!(body.contains("Do step 1."));

        // Build a malicious tar.gz containing ../escape.txt
        let mut tar_bytes = Vec::new();
        {
            let gz = GzEncoder::new(&mut tar_bytes, Compression::default());
            let mut builder = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(4);
            header.set_cksum();
            // Write raw path bypassing tar::Builder's safe check using raw bytes header
            let path_bytes = b"../escape.txt";
            header.as_gnu_mut().unwrap().name[..path_bytes.len()].copy_from_slice(path_bytes);
            header.set_cksum();
            builder.append(&header, &b"evil"[..]).unwrap();
            builder.finish().unwrap();
        }
        let td = tempfile::tempdir().unwrap();
        assert!(extract_tar_gz_safe(&tar_bytes, td.path()).is_err());
    }

    #[test]
    fn seeds_builtins_discovers_and_imports_multi_skill_pack() {
        let td = tempfile::tempdir().unwrap();
        let skills_dir = td.path().join("skills");
        seed_builtin_skills(&skills_dir);

        let cfg = SkillsConfig::default();
        let reg = SkillRegistry::discover(&skills_dir, None, &cfg);
        assert_eq!(reg.list_summaries().len(), 5);
        assert!(reg.build_static_catalog(&cfg).contains("windows-terminal"));
        assert!(reg.build_static_catalog(&cfg).contains("long-form-writer"));
        let loaded = reg.load_skill_tool("long-form-writer");
        assert_eq!(loaded["ok"], true);
        assert!(loaded["instructions"].as_str().unwrap().contains("write_file"));

        // Create a multi-skill source pack and import it
        let pack = td.path().join("pack");
        std::fs::create_dir_all(pack.join("skills/alpha/references")).unwrap();
        std::fs::write(
            pack.join("skills/alpha/SKILL.md"),
            "---\nname: alpha-skill\ndescription: Alpha helper\n---\n# Alpha\nUse ref.",
        )
        .unwrap();
        std::fs::write(pack.join("skills/alpha/references/guide.md"), "Guide text").unwrap();

        let imported = import_skills_from_dir(&pack, &skills_dir).unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].name, "alpha-skill");
        assert!(imported[0].has_references);

        let reg2 = SkillRegistry::discover(&skills_dir, None, &cfg);
        assert_eq!(reg2.list_summaries().len(), 6);
        assert_eq!(reg2.search_skills_tool("alpha")["count"], 1);
    }
}
