pub mod documents;
pub mod editing;
pub mod files;
pub mod guard;
pub mod memory;
pub mod net_diff;
pub mod notify;
pub mod process;
pub mod shell;
pub mod skill_script;
pub mod web;
pub mod writer;

use crate::types::{ToolCall, ToolGroup};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSubset {
    All,
    PlannerReadOnly,
    CriticReadOnly,
}

pub const PLANNER_TOOL_NAMES: &[&str] = &[
    "list_dir",
    "list_tree",
    "find_similar_files",
    "search_in_files",
    "stat_file",
    "read_file",
    "read_scratchpad",
    "read_history",
    "recall_memory",
    "manage_artifact",
    "ask_user",
];

pub const PLANNER_WEB_TOOL_NAMES: &[&str] = &["web_search"];
pub const PLANNER_SKILL_TOOL_NAMES: &[&str] = &["load_skill", "search_skills"];

pub const CRITIC_TOOL_NAMES: &[&str] = &[
    "stat_file",
    "read_file",
    "read_file_lines",
    "read_document",
    "read_scratchpad",
    "read_history",
    "list_dir",
    "list_tree",
    "search_in_files",
    "diff_files",
    "manage_artifact",
];

pub const MUTATING_TOOL_NAMES: &[&str] = &[
    "run_command",
    "run_skill_script",
    "write_file",
    "edit_file",
    "edit_file_lines",
    "manage_files",
    "move_file",
    "copy_file",
    "delete_file",
    "make_dir",
    "manage_process",
    "start_process",
    "send_process_input",
    "stop_process",
    "download_file",
    "clipboard",
    "clipboard_write",
    "manage_schedule",
];

pub fn is_mutating_tool(name: &str) -> bool {
    MUTATING_TOOL_NAMES.contains(&name)
}

/// Action-aware mutating check for consolidated multi-mode tools.
pub fn is_mutating_tool_call(name: &str, args: &Value) -> bool {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match name {
        "manage_process" => !matches!(action.as_str(), "read" | "list" | "status"),
        "clipboard" => !matches!(action.as_str(), "" | "read" | "get"),
        "manage_schedule" => !matches!(action.as_str(), "" | "list" | "get"),
        "manage_artifact" => false,
        "manage_files" => true,
        _ => is_mutating_tool(name),
    }
}

/// Core workspace tool schemas (backward-compatible helper).
pub fn tools_schema(subset: ToolSubset) -> Vec<Value> {
    tools_schema_with_groups(subset, false, false, &[])
}

/// Dynamic tool schema builder without extra on-demand groups (backward-compatible helper).
pub fn tools_schema_for(subset: ToolSubset, web_enabled: bool, skills_enabled: bool) -> Vec<Value> {
    tools_schema_with_groups(subset, web_enabled, skills_enabled, &[])
}

/// Full dynamic tool schema builder: always includes permanent core tools, plus Web/Skills tools
/// when enabled, plus only the Router-activated / pinned On-Demand `ToolGroup`s so zero schema tokens are wasted.
pub fn tools_schema_with_groups(
    subset: ToolSubset,
    web_enabled: bool,
    skills_enabled: bool,
    active_groups: &[ToolGroup],
) -> Vec<Value> {
    let mut all = vec![
        json!({
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "List files and folders inside an allowed directory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Directory path to list (relative to workspace root or absolute)"}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "list_tree",
                "description": "Render a bounded recursive directory tree (skips .git, node_modules, target) in a single call.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Root directory path (defaults to workspace root)"},
                        "max_depth": {"type": "integer", "description": "Max recursion depth (1-8, default 3)"},
                        "max_entries": {"type": "integer", "description": "Max entries to return (default 150)"}
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "find_similar_files",
                "description": "Search for files whose filename contains keywords from the query (respects .gitignore).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Keywords to match against filenames"},
                        "root": {"type": "string", "description": "Directory to search inside"}
                    },
                    "required": ["query", "root"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_in_files",
                "description": "Search text or regex patterns inside workspace files (ripgrep-style, respects .gitignore). Returns matching paths, exact line numbers, and optional surrounding context lines.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Literal text or regex pattern to search for"},
                        "root": {"type": "string", "description": "Directory to search inside (defaults to workspace root)"},
                        "file_glob": {"type": "string", "description": "Optional filename glob filter, e.g. '*.rs' or '*.py'"},
                        "context_lines": {"type": "integer", "description": "Optional number of surrounding context lines before/after each match (0-5, default 0)"}
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Universal file reader for ALL file types: code/text (with optional start_line/end_line and 1-indexed line numbers by default), .pdf (with page_start/page_end), .pptx (slides + speaker notes), .docx, .xlsx, .csv/.tsv, .odt/.ods/.odp, .epub, .rtf, and images (.png/.jpg/.webp/.gif for vision-capable models). Safely paginates large files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "File path to read (workspace or uploaded file)"},
                        "start_line": {"type": "integer", "description": "Optional 1-indexed start line for text/code files"},
                        "end_line": {"type": "integer", "description": "Optional 1-indexed inclusive end line for text/code files"},
                        "include_line_numbers": {"type": "boolean", "description": "Prefix text lines with 1-indexed line numbers (default true)"},
                        "page_start": {"type": "integer", "description": "Optional 1-indexed start page for .pdf files"},
                        "page_end": {"type": "integer", "description": "Optional 1-indexed inclusive end page for .pdf files"},
                        "start_char": {"type": "integer", "description": "Optional character offset for paginating large extracted documents (default 0)"},
                        "max_chars": {"type": "integer", "description": "Optional max characters to return for documents (default 12000)"}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "stat_file",
                "description": "Get file metadata (size, modified date, total lines, word count) without reading content.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "File or directory path"}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Run a shell command inside the workspace (or optional cwd subdirectory) and return stdout, stderr, and exit code. On Windows defaults to PowerShell (use ';' not '&&'), or set shell='cmd' or shell='wsl'.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cmd": {"type": "string", "description": "Shell command to execute"},
                        "cwd": {"type": "string", "description": "Optional working subdirectory inside the workspace"},
                        "shell": {"type": "string", "description": "Optional shell selector: 'powershell' (default on Windows), 'cmd', or 'wsl'"}
                    },
                    "required": ["cmd"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create, overwrite, or append to a file inside the allowed workspace or output directory (subdirectories created automatically). Set append=true to build long documents/chapters incrementally. Returns words_written and total_file_words.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "File path relative to workspace root (or filename)"},
                        "content": {"type": "string", "description": "Text content to write or append"},
                        "append": {"type": "boolean", "description": "Append to existing file instead of overwriting"}
                    },
                    "required": ["path", "content"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Unified file editor supporting (1) single exact search-and-replace (`target` + `replacement`), (2) atomic multi-edit batch (`edits: [{target, replacement, replace_all?}]` — all succeed or none apply), or (3) line-range replacement (`start_line`, `end_line`, `new_text`).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "File path to edit"},
                        "target": {"type": "string", "description": "Exact existing text to locate and replace (without line number prefixes)"},
                        "replacement": {"type": "string", "description": "Exact replacement text"},
                        "replace_all": {"type": "boolean", "description": "Replace every occurrence instead of requiring a unique match (default false)"},
                        "edits": {
                            "type": "array",
                            "description": "Optional atomic list of non-overlapping {target, replacement, replace_all?} edits applied in one call",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "target": {"type": "string"},
                                    "replacement": {"type": "string"},
                                    "replace_all": {"type": "boolean"}
                                },
                                "required": ["target", "replacement"]
                            }
                        },
                        "start_line": {"type": "integer", "description": "Optional 1-indexed starting line for line-range replacement mode"},
                        "end_line": {"type": "integer", "description": "Optional 1-indexed inclusive ending line for line-range replacement mode"},
                        "new_text": {"type": "string", "description": "Replacement text for line-range mode"}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "alert_user",
                "description": "Send a native desktop notification to the user for status updates or attention.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "title": {"type": "string", "description": "Notification title"},
                        "message": {"type": "string", "description": "Notification message"}
                    },
                    "required": ["title", "message"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "ask_user",
                "description": "Ask the user a clarification question before continuing. Optionally provide clickable `options` (and `multi_select: true`) for fast structured answers.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "question": {"type": "string", "description": "Clarification question"},
                        "options": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Optional list of clickable choices (UI automatically includes an 'Other' custom text field)"
                        },
                        "multi_select": {"type": "boolean", "description": "Allow selecting multiple options when `options` is provided (default false)"}
                    },
                    "required": ["question"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "manage_artifact",
                "description": "Create, update, read, or list rich commentable Markdown Artifacts (plans, long chapters, specs, reports) in this session so the user can inspect and leave inline review comments.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["create", "update", "read", "list"], "description": "Artifact action"},
                        "artifact_id": {"type": "string", "description": "Target artifact_id (for update/read)"},
                        "title": {"type": "string", "description": "Artifact title (for create/update)"},
                        "kind": {"type": "string", "description": "Artifact kind: 'plan', 'document', 'report', 'story', or 'spec' (default 'document')"},
                        "content": {"type": "string", "description": "Full Markdown content (supports KaTeX, Mermaid diagrams, and html-widget blocks)"}
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "manage_schedule",
                "description": "List, create, pause, resume, delete, or trigger 24/7 scheduled automations (cron expressions or one-shot timers). Read-only by default unless allow_writes=true.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["list", "create", "pause", "resume", "delete", "run_now"], "description": "Schedule action"},
                        "schedule_id": {"type": "string", "description": "Target schedule id (for pause/resume/delete/run_now)"},
                        "name": {"type": "string", "description": "Short label for the automation (for create)"},
                        "prompt": {"type": "string", "description": "Prompt to run automatically when triggered (for create)"},
                        "trigger_kind": {"type": "string", "enum": ["cron", "once"], "description": "Recurring 'cron' or one-shot 'once' (default 'cron')"},
                        "cron_expr": {"type": "string", "description": "Standard 5-field cron expression in host local time, e.g. '0 8 * * *' for daily 8 AM"},
                        "run_at": {"type": "string", "description": "ISO-8601 UTC timestamp for one-shot schedules"},
                        "web_enabled": {"type": "boolean", "description": "Enable web search during scheduled runs (default true)"},
                        "allow_writes": {"type": "boolean", "description": "Allow file writes/shell commands unattended (default false = read-only safe mode)"}
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_scratchpad",
                "description": "Read the full, untruncated session scratchpad / working memory (goal, pinned_facts, rolling_summary, continuity_ledger, plan, files, discoveries, notes, evidence, user_prompts). Use whenever you need complete working memory details.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "section": {
                            "type": "string",
                            "description": "Optional section to read: 'all' (default), 'goal', 'pinned_facts', 'rolling_summary', 'continuity_ledger', 'plan', 'files', 'discoveries', 'notes', 'evidence', or 'user_prompts'"
                        }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_history",
                "description": "Fetch or keyword-search earlier conversation turns (and optionally tool/plan/steering timeline highlights) from this session beyond the recent sliding window so you can confirm exact past user requests or outputs.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "last_n": {"type": "integer", "description": "Number of most recent messages/turns to return (default 8, max 30)"},
                        "query": {"type": "string", "description": "Optional keyword filter to search earlier turns and timeline highlights"},
                        "include_tools": {"type": "boolean", "description": "Include compact tool/plan/steering timeline highlights alongside chat messages (default false)"}
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "update_scratchpad",
                "description": "Update working memory: maintain a structured continuity_ledger (story bible, project state, plot beats, research notes), pin non-negotiable facts, or save discoveries and reminders.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "continuity_ledger": {"type": "string", "description": "Complete updated structured running state (replaces old ledger by default so it stays concise and non-duplicated)"},
                        "replace_ledger": {"type": "boolean", "description": "If true (default), replace continuity_ledger with this updated version; set false only to append"},
                        "pinned_facts": {"type": "string", "description": "A hard user constraint or key fact to pin permanently"},
                        "key_discoveries": {"type": "string", "description": "New facts, findings, or architecture details"},
                        "notes": {"type": "string", "description": "Important reminders or next steps"}
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "recall_memory",
                "description": "Search long-term project memory for past architectural decisions, bug fixes, or conventions.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Search query or concept to recall"}
                    },
                    "required": ["query"]
                }
            }
        }),
    ];

    if web_enabled {
        all.push(json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the internet and return fast pre-indexed titles, URLs, and concise snippets (no full-page scraping). Use this first for up-to-date facts or research.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Focused web search query"},
                        "max_results": {"type": "integer", "description": "Optional number of results (1-12, default 6)"}
                    },
                    "required": ["query"]
                }
            }
        }));
        all.push(json!({
            "type": "function",
            "function": {
                "name": "fetch_url",
                "description": "Fetch a specific webpage URL and extract clean Markdown locally. Provide focus_query so only the most relevant excerpts enter context on long pages.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {"type": "string", "description": "Target http:// or https:// URL to read"},
                        "focus_query": {"type": "string", "description": "Optional specific question or keywords to filter relevant sections from long pages"}
                    },
                    "required": ["url"]
                }
            }
        }));
    }

    if skills_enabled {
        all.push(json!({
            "type": "function",
            "function": {
                "name": "load_skill",
                "description": "Load the full SKILL.md playbook instructions (plus exact skill_dir, references, and bundled scripts) for an installed local Agent Skill.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "description": "Exact skill name from the Available Local Skills catalog or search_skills"}
                    },
                    "required": ["name"]
                }
            }
        }));
        all.push(json!({
            "type": "function",
            "function": {
                "name": "search_skills",
                "description": "Search installed local Agent Skills by keyword when looking for a specialized workflow not listed in the top catalog.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Keywords describing the task or domain"}
                    },
                    "required": ["query"]
                }
            }
        }));
        all.push(json!({
            "type": "function",
            "function": {
                "name": "run_skill_script",
                "description": "Run a bundled script from an installed skill's `scripts/` folder inside your workspace cwd. Automatically resolves absolute script path and runtime (.py -> python, .js/.cjs -> node, .ps1 -> PowerShell, .sh -> WSL bash).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "skill_name": {"type": "string", "description": "Exact installed skill name (e.g. 'docx', 'pdf', 'brainstorming')"},
                        "script": {"type": "string", "description": "Script path inside the skill's scripts/ directory (e.g. 'scripts/office/validate.py')"},
                        "args": {"type": "array", "items": {"type": "string"}, "description": "Optional CLI arguments passed to the script"},
                        "cwd": {"type": "string", "description": "Optional working subdirectory inside workspace (defaults to workspace root)"}
                    },
                    "required": ["skill_name", "script"]
                }
            }
        }));
    }

    // On-Demand Router-gated Tool Groups (consolidated multi-mode tools)
    if active_groups.contains(&ToolGroup::FileManagement) {
        all.push(json!({
            "type": "function",
            "function": {
                "name": "manage_files",
                "description": "Move/rename, copy, delete, or create directories inside the allowed workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["move", "copy", "delete", "mkdir"], "description": "File operation to perform"},
                        "from": {"type": "string", "description": "Source path (for move/copy)"},
                        "to": {"type": "string", "description": "Destination path (for move/copy)"},
                        "path": {"type": "string", "description": "Target path (for delete/mkdir)"},
                        "recursive": {"type": "boolean", "description": "Required when deleting a non-empty directory (default false)"}
                    },
                    "required": ["action"]
                }
            }
        }));
    }

    if active_groups.contains(&ToolGroup::BackgroundProcesses) {
        all.push(json!({
            "type": "function",
            "function": {
                "name": "manage_process",
                "description": "Manage long-running or interactive background processes: start a command, read output logs, send interactive stdin input, list active processes, or stop a process tree.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["start", "read", "send_input", "stop", "list"], "description": "Process lifecycle action"},
                        "cmd": {"type": "string", "description": "Command to launch (for action='start')"},
                        "cwd": {"type": "string", "description": "Optional working subdirectory inside workspace (for start)"},
                        "shell": {"type": "string", "description": "Optional shell: 'powershell', 'cmd', 'wsl', 'bash', or 'zsh' (for start)"},
                        "process_id": {"type": "string", "description": "Target process_id (for read/send_input/stop)"},
                        "input": {"type": "string", "description": "Text to send to process stdin (for send_input)"},
                        "append_newline": {"type": "boolean", "description": "Append trailing newline to stdin input (default true)"},
                        "close_stdin": {"type": "boolean", "description": "Close stdin EOF after writing (default false)"},
                        "max_chars": {"type": "integer", "description": "Max trailing characters to return (for read, default 4000)"}
                    },
                    "required": ["action"]
                }
            }
        }));
    }

    if active_groups.contains(&ToolGroup::ApiAndDiff) || subset == ToolSubset::CriticReadOnly {
        all.push(json!({
            "type": "function",
            "function": {
                "name": "diff_files",
                "description": "Generate a unified diff comparing two workspace files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path_a": {"type": "string", "description": "Original / first file path"},
                        "path_b": {"type": "string", "description": "Modified / second file path"}
                    },
                    "required": ["path_a", "path_b"]
                }
            }
        }));
    }
    if active_groups.contains(&ToolGroup::ApiAndDiff) {
        all.push(json!({
            "type": "function",
            "function": {
                "name": "http_request",
                "description": "Make an HTTP request (GET, POST, PUT, PATCH, DELETE) to a local dev server (e.g. http://localhost:3000/health) or REST API without shell escaping issues.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "method": {"type": "string", "description": "HTTP method (default GET)"},
                        "url": {"type": "string", "description": "Target http:// or https:// URL"},
                        "headers": {"type": "object", "description": "Optional map of HTTP request headers"},
                        "body": {"type": "string", "description": "Optional raw/JSON request body string"},
                        "timeout_secs": {"type": "integer", "description": "Timeout in seconds (default 15)"}
                    },
                    "required": ["url"]
                }
            }
        }));
    }

    if active_groups.contains(&ToolGroup::DocumentsAndOs) {
        all.push(json!({
            "type": "function",
            "function": {
                "name": "download_file",
                "description": "Download a file from an http:// or https:// URL directly into the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {"type": "string", "description": "Source URL"},
                        "path": {"type": "string", "description": "Destination file path inside the workspace"}
                    },
                    "required": ["url", "path"]
                }
            }
        }));
        all.push(json!({
            "type": "function",
            "function": {
                "name": "clipboard",
                "description": "Read or write text on the host system clipboard.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["read", "write"], "description": "Clipboard action (default 'read')"},
                        "text": {"type": "string", "description": "Text to copy to clipboard (required when action='write')"}
                    },
                    "required": ["action"]
                }
            }
        }));
    }

    match subset {
        ToolSubset::All => all,
        ToolSubset::PlannerReadOnly => all
            .into_iter()
            .filter(|t| {
                t["function"]["name"]
                    .as_str()
                    .map(|n| {
                        PLANNER_TOOL_NAMES.contains(&n)
                            || (web_enabled && PLANNER_WEB_TOOL_NAMES.contains(&n))
                            || (skills_enabled && PLANNER_SKILL_TOOL_NAMES.contains(&n))
                    })
                    .unwrap_or(false)
            })
            .collect(),
        ToolSubset::CriticReadOnly => all
            .into_iter()
            .filter(|t| {
                t["function"]["name"]
                    .as_str()
                    .map(|n| CRITIC_TOOL_NAMES.contains(&n))
                    .unwrap_or(false)
            })
            .collect(),
    }
}

/// Defensively parse a `ToolCall`'s JSON arguments, repairing trailing commas or markdown fences
/// commonly emitted by small quantized models (e.g. 1.7B Q4).
pub fn parse_tool_call_args(tc: &ToolCall) -> Value {
    let raw = tc.function.arguments.trim();
    if raw.is_empty() {
        return json!({});
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) {
        return Value::Object(map);
    }
    // Strip markdown code fences if present
    let cleaned = raw
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(cleaned) {
        return Value::Object(map);
    }
    // Attempt simple trailing-comma repair
    let repaired = cleaned.replace(",}", "}").replace(",]", "]");
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&repaired) {
        return Value::Object(map);
    }
    json!({})
}

/// Lenient string extractor (handles missing keys and converts primitives safely).
pub fn arg_str(args: &Value, keys: &[&str]) -> String {
    for &k in keys {
        if let Some(v) = args.get(k) {
            if let Some(s) = v.as_str() {
                return s.to_string();
            }
            if !v.is_null() {
                return v.to_string();
            }
        }
    }
    String::new()
}

/// Lenient usize extractor accepting integers, floats, or stringified integers (`"15"` -> `15`).
pub fn arg_usize(args: &Value, key: &str, default: usize) -> usize {
    match args.get(key) {
        Some(Value::Number(n)) => n
            .as_u64()
            .map(|v| v as usize)
            .or_else(|| n.as_f64().filter(|&f| f >= 0.0).map(|f| f as usize))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<usize>().unwrap_or(default),
        _ => default,
    }
}

/// Lenient bool extractor accepting booleans or `"true"` / `"false"` / `"1"` strings.
pub fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            _ => default,
        },
        Some(Value::Number(n)) => n.as_u64().map(|v| v != 0).unwrap_or(default),
        _ => default,
    }
}

/// Extract a compact grounded evidence line so downstream subtasks preserve verified facts.
pub fn summarize_tool_result(name: &str, result: &Value) -> String {
    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
    if !ok {
        let err = result
            .get("error")
            .or_else(|| result.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("failed");
        return format!("{name} -> ERROR: {err}");
    }
    match name {
        "list_dir" => {
            let entries = result.get("entries").and_then(Value::as_array);
            let count = entries.map(|e| e.len()).unwrap_or(0);
            let names: Vec<&str> = entries
                .into_iter()
                .flatten()
                .take(15)
                .filter_map(|e| e.get("name").and_then(Value::as_str))
                .collect();
            format!(
                "list_dir({}) -> {count} items: {}",
                result.get("path").and_then(Value::as_str).unwrap_or(""),
                names.join(", ")
            )
        }
        "read_scratchpad" => format!(
            "read_scratchpad({}) -> ok",
            result.get("section").and_then(Value::as_str).unwrap_or("all")
        ),
        "read_history" => format!(
            "read_history -> {} message(s)",
            result.get("count").and_then(Value::as_u64).unwrap_or(0)
        ),
        "list_tree" => format!(
            "list_tree({}) -> {} entries",
            result.get("path").and_then(Value::as_str).unwrap_or(""),
            result.get("shown_entries").and_then(Value::as_u64).unwrap_or(0)
        ),
        "edit_file" => format!(
            "edit_file({}) -> {} replacement(s)",
            result.get("path").and_then(Value::as_str).unwrap_or(""),
            result.get("replacements").and_then(Value::as_u64).unwrap_or(1)
        ),
        "run_skill_script" => format!(
            "run_skill_script({}/{}) -> exit={}",
            result.get("skill").and_then(Value::as_str).unwrap_or(""),
            result.get("script").and_then(Value::as_str).unwrap_or(""),
            result.get("exit_code").and_then(Value::as_i64).unwrap_or(0)
        ),
        "move_file" | "copy_file" => format!(
            "{name}({} -> {})",
            result.get("from").and_then(Value::as_str).unwrap_or(""),
            result.get("to").and_then(Value::as_str).unwrap_or("")
        ),
        "delete_file" => format!(
            "delete_file({})",
            result.get("deleted").and_then(Value::as_str).unwrap_or("")
        ),
        "make_dir" => format!(
            "make_dir({})",
            result.get("path").and_then(Value::as_str).unwrap_or("")
        ),
        "manage_files" => "manage_files -> ok".to_string(),
        "manage_process" | "start_process" | "read_process_output" | "stop_process" | "send_process_input" => format!(
            "{name}({}) -> running={}",
            result.get("process_id").and_then(Value::as_str).unwrap_or(""),
            result.get("running").and_then(Value::as_bool).unwrap_or(false)
        ),
        "manage_artifact" => format!(
            "manage_artifact -> {}",
            result
                .get("artifact")
                .and_then(|a| a.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("ok")
        ),
        "manage_schedule" => format!(
            "manage_schedule -> ok ({} schedule(s))",
            result.get("count").and_then(Value::as_u64).unwrap_or(1)
        ),
        "http_request" => format!(
            "http_request({} {}) -> status={}",
            result.get("method").and_then(Value::as_str).unwrap_or("GET"),
            result.get("url").and_then(Value::as_str).unwrap_or(""),
            result.get("status").and_then(Value::as_u64).unwrap_or(0)
        ),
        "diff_files" => format!(
            "diff_files({}, {}) -> identical={}",
            result.get("path_a").and_then(Value::as_str).unwrap_or(""),
            result.get("path_b").and_then(Value::as_str).unwrap_or(""),
            result.get("identical").and_then(Value::as_bool).unwrap_or(false)
        ),
        "read_document" => format!(
            "read_document({}) -> {} ({} chars)",
            result.get("path").and_then(Value::as_str).unwrap_or(""),
            result.get("format").and_then(Value::as_str).unwrap_or("doc"),
            result.get("total_chars").and_then(Value::as_u64).unwrap_or(0)
        ),
        "download_file" => format!(
            "download_file({}) -> {}B",
            result.get("path").and_then(Value::as_str).unwrap_or(""),
            result.get("bytes_written").and_then(Value::as_u64).unwrap_or(0)
        ),
        "find_similar_files" => {
            let paths: Vec<&str> = result
                .get("matches")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(8)
                .filter_map(|m| m.get("path").and_then(Value::as_str))
                .collect();
            format!(
                "find_similar_files({}) -> {}",
                result.get("query").and_then(Value::as_str).unwrap_or(""),
                paths.join(", ")
            )
        }
        "search_in_files" => {
            let count = result.get("count").and_then(Value::as_u64).unwrap_or(0);
            let hits: Vec<String> = result
                .get("matches")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(5)
                .map(|m| {
                    format!(
                        "{}:{}",
                        m.get("path").and_then(Value::as_str).unwrap_or(""),
                        m.get("line").and_then(Value::as_u64).unwrap_or(0)
                    )
                })
                .collect();
            format!(
                "search_in_files({}) -> {count} hits: {}",
                result.get("query").and_then(Value::as_str).unwrap_or(""),
                hits.join(", ")
            )
        }
        "stat_file" => format!(
            "stat_file({}) -> {}B, {} lines, {} words",
            result.get("path").and_then(Value::as_str).unwrap_or(""),
            result.get("size_bytes").and_then(Value::as_u64).unwrap_or(0),
            result
                .get("total_lines")
                .and_then(Value::as_u64)
                .map(|n| n.to_string())
                .unwrap_or_else(|| "?".into()),
            result
                .get("word_count")
                .and_then(Value::as_u64)
                .map(|n| n.to_string())
                .unwrap_or_else(|| "?".into()),
        ),
        "read_file" | "read_file_lines" => {
            let content: String = result
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .replace('\n', "\\n")
                .chars()
                .take(350)
                .collect();
            format!(
                "{name}({}) -> {content}",
                result.get("path").and_then(Value::as_str).unwrap_or("")
            )
        }
        "write_file" => format!(
            "write_file -> {} ({}B, +{} words, total {} words)",
            result.get("path").and_then(Value::as_str).unwrap_or(""),
            result.get("bytes_written").and_then(Value::as_u64).unwrap_or(0),
            result.get("words_written").and_then(Value::as_u64).unwrap_or(0),
            result.get("total_file_words").and_then(Value::as_u64).unwrap_or(0),
        ),
        "web_search" => format!(
            "web_search({}) -> {} results [{}]",
            result.get("query").and_then(Value::as_str).unwrap_or(""),
            result.get("count").and_then(Value::as_u64).unwrap_or(0),
            result.get("backend").and_then(Value::as_str).unwrap_or("web"),
        ),
        "fetch_url" => format!(
            "fetch_url({}) -> {} chars ({})",
            result.get("url").and_then(Value::as_str).unwrap_or(""),
            result.get("total_chars").and_then(Value::as_u64).unwrap_or(0),
            result.get("title").and_then(Value::as_str).unwrap_or("page"),
        ),
        "load_skill" => format!(
            "load_skill({}) -> loaded",
            result.get("name").and_then(Value::as_str).unwrap_or("")
        ),
        "search_skills" => format!(
            "search_skills({}) -> {} matches",
            result.get("query").and_then(Value::as_str).unwrap_or(""),
            result.get("count").and_then(Value::as_u64).unwrap_or(0),
        ),
        "edit_file_lines" => format!(
            "edit_file_lines({}) -> lines {}-{}",
            result.get("path").and_then(Value::as_str).unwrap_or(""),
            result.get("start_line").and_then(Value::as_u64).unwrap_or(0),
            result.get("end_line").and_then(Value::as_u64).unwrap_or(0)
        ),
        "run_command" => {
            let code = result.get("exit_code").and_then(Value::as_i64).unwrap_or(-1);
            let out: String = result
                .get("stdout")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| result.get("stderr").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .replace('\n', " ")
                .chars()
                .take(250)
                .collect();
            format!(
                "run_command(`{}`) -> exit={code} {out}",
                result.get("cmd").and_then(Value::as_str).unwrap_or("")
            )
        }
        "ask_user" => format!(
            "ask_user -> user answered: {}",
            result.get("user_answer").and_then(Value::as_str).unwrap_or("")
        ),
        "recall_memory" => format!(
            "recall_memory -> {} matches",
            result.get("count").and_then(Value::as_u64).unwrap_or(0)
        ),
        _ => format!("{name} -> ok=true"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resilient_arg_coercion_handles_small_model_quirks() {
        let tc = ToolCall::function(
            "tc_1",
            "read_file_lines",
            "```json\n{\"path\": \"a.rs\", \"start_line\": \"5\", \"end_line\": 20, \"append\": \"true\",}\n```",
        );
        let args = parse_tool_call_args(&tc);
        assert_eq!(arg_str(&args, &["path"]), "a.rs");
        assert_eq!(arg_usize(&args, "start_line", 1), 5);
        assert_eq!(arg_usize(&args, "end_line", 1), 20);
        assert!(arg_bool(&args, "append", false));
    }

    #[test]
    fn tool_subsets_filter_properly() {
        let all = tools_schema(ToolSubset::All);
        let planner = tools_schema(ToolSubset::PlannerReadOnly);
        let critic = tools_schema(ToolSubset::CriticReadOnly);
        // 17 core (15 base after merging read_file_lines & edit_file_lines + manage_artifact + manage_schedule)
        assert_eq!(all.len(), 17);
        assert_eq!(planner.len(), PLANNER_TOOL_NAMES.len());
        // CriticReadOnly matches tools present in `all` (excludes legacy alias names not in schema)
        assert!(critic.len() >= 8);

        let with_groups = tools_schema_with_groups(
            ToolSubset::All,
            true,
            true,
            &ToolGroup::ALL,
        );
        // 17 core + 2 web + 3 skills + 1 manage_files + 1 manage_process + 2 api_diff + 2 docs_os = 28
        assert_eq!(with_groups.len(), 28);
    }
}
