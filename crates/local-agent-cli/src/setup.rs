use local_agent_core::config::AppConfig;
use local_agent_core::providers::build_provider;
use local_agent_core::types::ProviderKind;
use std::io::{self, Write};
use std::path::Path;
use tokio_util::sync::CancellationToken;

fn prompt_input(label: &str, default: Option<&str>) -> String {
    if let Some(d) = default {
        print!("{label} [{d}]: ");
    } else {
        print!("{label}: ");
    }
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return default.unwrap_or_default().to_string();
    }
    let trimmed = line.trim();
    if trimmed.is_empty() {
        default.unwrap_or_default().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Interactive terminal setup wizard saving directly to `config.toml` (`0600`).
pub async fn run_setup_wizard(cfg: &mut AppConfig, config_path: &Path) -> bool {
    println!("Welcome to Local-Agent-Rs Setup Wizard");
    println!("Select active AI provider:");
    for (idx, kind) in ProviderKind::ALL.iter().enumerate() {
        let marker = if *kind == cfg.active_provider { "*" } else { " " };
        println!("  {} {}. {}", marker, idx + 1, kind.display_name());
    }

    let default_idx = ProviderKind::ALL
        .iter()
        .position(|k| *k == cfg.active_provider)
        .map(|i| (i + 1).to_string())
        .unwrap_or_else(|| "1".to_string());
    let choice = prompt_input("Provider (1-5)", Some(&default_idx));
    if let Ok(num) = choice.parse::<usize>()
        && (1..=ProviderKind::ALL.len()).contains(&num)
    {
        cfg.active_provider = ProviderKind::ALL[num - 1];
    } else if let Some(kind) = ProviderKind::from_str_lossy(&choice) {
        cfg.active_provider = kind;
    }

    let kind = cfg.active_provider;
    if kind.editable_endpoint() {
        let cur_url = cfg.provider_settings(kind).url.clone();
        let raw_url = prompt_input(kind.endpoint_label(), Some(&cur_url));
        let normalized = cfg.set_provider_url(kind, &raw_url);
        println!("  Normalized URL: {normalized}");
    }

    if kind != ProviderKind::Ollama {
        let existing_key = cfg.resolved_api_key(kind);
        let hint = if existing_key.is_empty() {
            "none set"
        } else {
            "configured (leave blank to keep)"
        };
        let key_in = prompt_input(&format!("API key ({hint})"), None);
        if !key_in.is_empty() {
            cfg.provider_settings_mut(kind).api_key = key_in;
        }
    }

    println!("Testing connection to {}...", kind.display_name());
    let provider = build_provider(cfg, kind);
    let res = provider.test_connection(CancellationToken::new()).await;
    if res.ok {
        println!("  Connected: {}", res.message);
    } else {
        println!("  Warning: {}", res.message);
    }

    let choices = cfg.saved_models(kind, &res.models);
    if !choices.is_empty() {
        println!("Available models:");
        for (idx, m) in choices.iter().take(12).enumerate() {
            println!("  {}. {m}", idx + 1);
        }
    }
    let cur_model = cfg.provider_settings(kind).model.clone();
    let model_in = prompt_input("Model name or number", Some(&cur_model));
    let chosen_model = if let Ok(idx) = model_in.parse::<usize>()
        && (1..=choices.len()).contains(&idx)
    {
        choices[idx - 1].clone()
    } else {
        model_in
    };
    cfg.set_provider_model(kind, &chosen_model, true);

    let ws_default = cfg
        .resolved_workspace_roots()
        .first()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| ".".to_string());
    let ws_in = prompt_input("Workspace root", Some(&ws_default));
    let ws_path = local_agent_core::config::expand_tilde(Path::new(&ws_in));
    if ws_path.is_dir() {
        cfg.workspace.roots = vec![ws_path];
    }

    if let Err(err) = cfg.save_atomic(config_path) {
        eprintln!("Failed to save config to {}: {err}", config_path.display());
        return false;
    }
    println!("Saved configuration to {}\n", config_path.display());
    true
}
