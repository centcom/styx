use std::{collections::HashMap, path::Path};

use styx::config::{Config, LoggingConfig};

fn first_toml_block(page: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/src")
        .join(page);
    let text = std::fs::read_to_string(&path).unwrap();
    let block = text
        .split("```toml\n")
        .nth(1)
        .unwrap_or_else(|| panic!("{page} has no toml example"));
    block.split("```").next().unwrap().to_string()
}

#[test]
fn the_minimal_config_loads() {
    let block = first_toml_block("configuration/overview.md");
    let cfg: Config = toml::from_str(&block).unwrap_or_else(|e| panic!("{e}\n{block}"));
    cfg.validate().unwrap();
    assert!(cfg.forks.contains_key("wizards"));
}

#[test]
fn the_logging_example_loads() {
    let block = first_toml_block("monitoring/logging.md");
    let cfg: HashMap<String, LoggingConfig> =
        toml::from_str(&block).unwrap_or_else(|e| panic!("{e}\n{block}"));
    assert!(cfg["logging"].loki.is_some());
}

#[test]
fn the_fork_examples_load() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/src/configuration/forks.md");
    let text = std::fs::read_to_string(path).unwrap();
    for block in text.split("```toml\n").skip(1) {
        let block = block.split("```").next().unwrap();
        let cfg: Config = toml::from_str(block).unwrap_or_else(|e| panic!("{e}\n{block}"));
        cfg.validate().unwrap();
    }
}
