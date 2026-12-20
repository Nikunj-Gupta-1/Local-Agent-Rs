use local_agent_core::config::SkillsConfig;
use local_agent_core::skills::{import_from_github, SkillRegistry};

/// Live integration test (run with `--ignored --nocapture`) that downloads real large
/// multi-skill GitHub repositories (`anthropics/skills` and `obra/superpowers`) into a
/// temporary directory and verifies tarball extraction, YAML frontmatter parsing,
/// progressive disclosure catalog capping, `search_skills`, and `load_skill`.
#[tokio::test]
#[ignore = "Live network test downloading public GitHub skill packs"]
async fn live_import_anthropics_and_superpowers_skill_packs() {
    let td = tempfile::tempdir().unwrap();
    let dest = td.path().join("skills");

    // 1. Import anthropics/skills
    let anthropics = import_from_github("https://github.com/anthropics/skills", &dest)
        .await
        .expect("import anthropics/skills must succeed");
    println!(
        "[LIVE TEST] anthropics/skills imported {} skill(s): {:?}",
        anthropics.len(),
        anthropics.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
    );
    assert!(
        anthropics.len() >= 5,
        "Expected multiple skills from anthropics/skills, got {}",
        anthropics.len()
    );

    // 2. Import obra/superpowers
    let superpowers = import_from_github("https://github.com/obra/superpowers", &dest)
        .await
        .expect("import obra/superpowers must succeed");
    println!(
        "[LIVE TEST] obra/superpowers imported {} skill(s): {:?}",
        superpowers.len(),
        superpowers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>()
    );
    assert!(
        superpowers.len() >= 3,
        "Expected multiple skills from obra/superpowers, got {}",
        superpowers.len()
    );

    // 3. Verify SkillRegistry discovery & progressive disclosure catalog cap
    let cfg = SkillsConfig {
        enabled: true,
        max_catalog_entries: 12,
        disabled_skills: vec![],
        ..Default::default()
    };
    let reg = SkillRegistry::discover(&dest, None, &cfg);
    let summaries = reg.list_summaries();
    println!(
        "[LIVE TEST] Total discovered unique skills in temp registry: {}",
        summaries.len()
    );
    assert!(summaries.len() >= anthropics.len());

    let catalog_block = reg.build_static_catalog(&cfg);
    println!(
        "[LIVE TEST] Catalog prompt block ({} chars):\n{}",
        catalog_block.len(),
        &catalog_block[..catalog_block.len().min(700)]
    );
    assert!(catalog_block.contains("Available Local Skills"));
    // Verify progressive disclosure cap works (doesn't dump all 30+ full bodies into system prompt!)
    assert!(
        catalog_block.len() < 4500,
        "Catalog block must remain compact for local models, got {} chars",
        catalog_block.len()
    );

    // 4. Verify search_skills and load_skill on real imported skills
    let first_anthropic = &anthropics[0].name;
    let loaded = reg.load_skill_tool(first_anthropic);
    assert_eq!(loaded["ok"], true, "load_skill failed for {first_anthropic}: {loaded}");
    assert!(
        loaded["instructions"].as_str().unwrap_or("").len() > 50,
        "Expected substantive SKILL.md instructions for {first_anthropic}"
    );

    let first_superpower = &superpowers[0].name;
    let loaded_sp = reg.load_skill_tool(first_superpower);
    assert_eq!(loaded_sp["ok"], true, "load_skill failed for {first_superpower}: {loaded_sp}");

    let search_res = reg.search_skills_tool("debug test plan");
    assert_eq!(search_res["ok"], true);
    let match_count = search_res["matches"].as_array().map(|a| a.len()).unwrap_or(0);
    println!(
        "[LIVE TEST] search_skills('debug test plan') matched {} skill(s)",
        match_count
    );
    assert!(match_count > 0);
}
