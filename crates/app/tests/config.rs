use harness_app::config::{CompactionConfig, Config};
use std::fs;
use std::time::Duration;

const VALID_CONFIG: &str = r#"
ip = "127.0.0.1"
port = 18080

[log]
filter = "debug"

[credentials]
path = ".credentials.toml"

[providers]
dir = "providers.d"

[session]
database_path = "data/sessions.sqlite3"

[agent]
system_prompt = "  be concise  "
max_steps = 8

[agent.model_options]
max_tokens = 256
temperature = 0.5
top_p = 0.9
stop_sequences = ["END", "STOP"]
"#;

#[test]
fn parses_valid_config() {
    let config = Config::from_toml(VALID_CONFIG).expect("valid config");

    assert_eq!(config.ip.to_string(), "127.0.0.1");
    assert_eq!(config.port, 18080);
    assert_eq!(config.log_filter, "debug");
    assert_eq!(
        config.credentials.path.to_string_lossy(),
        ".credentials.toml"
    );
    assert_eq!(config.providers_dir.to_string_lossy(), "providers.d");
    assert_eq!(
        config.session.database_path.to_string_lossy(),
        "data/sessions.sqlite3"
    );
    assert_eq!(config.agent.system_prompt.as_deref(), Some("be concise"));
    assert_eq!(config.agent.workspace_root.to_string_lossy(), ".");
    assert_eq!(config.agent.max_steps.get(), 8);
    assert_eq!(config.agent.model_options.max_tokens, Some(256));
    assert_eq!(config.agent.model_options.temperature, Some(0.5));
    assert_eq!(config.agent.model_options.top_p, Some(0.9));
    assert_eq!(
        config.agent.model_options.stop_sequences.as_deref(),
        Some(["END".to_owned(), "STOP".to_owned()].as_slice())
    );
    assert_eq!(
        config.compaction,
        CompactionConfig {
            enabled: true,
            threshold_percent: 85,
            keep_recent_turns: 2,
        }
    );
}

#[test]
fn parses_compaction_section_and_rejects_invalid_bounds() {
    let raw = format!(
        "{VALID_CONFIG}\n[compaction]\nenabled = false\nthreshold_percent = 60\nkeep_recent_turns = 4\n"
    );
    let config = Config::from_toml(&raw).expect("valid compaction config");
    assert_eq!(
        config.compaction,
        CompactionConfig {
            enabled: false,
            threshold_percent: 60,
            keep_recent_turns: 4,
        }
    );

    for threshold in [0_u8, 101] {
        let raw = format!("{VALID_CONFIG}\n[compaction]\nthreshold_percent = {threshold}\n");
        let error = Config::from_toml(&raw).expect_err("invalid threshold must fail");
        assert!(
            format!("{error:#}")
                .contains("`compaction.threshold_percent` must be between 1 and 100"),
            "unexpected error: {error:#}"
        );
    }

    for keep in [0_usize, 101] {
        let raw = format!("{VALID_CONFIG}\n[compaction]\nkeep_recent_turns = {keep}\n");
        let error = Config::from_toml(&raw).expect_err("invalid keep_recent_turns must fail");
        assert!(
            format!("{error:#}")
                .contains("`compaction.keep_recent_turns` must be between 1 and 100"),
            "unexpected error: {error:#}"
        );
    }
}

#[test]
fn parses_configured_workspace_root_and_rejects_empty_value() {
    let raw = VALID_CONFIG.replace(
        "max_steps = 8",
        "workspace_root = \"  /tmp/workspace  \"\nmax_steps = 8",
    );
    let config = Config::from_toml(&raw).expect("valid config");
    assert_eq!(
        config.agent.workspace_root.to_string_lossy(),
        "/tmp/workspace"
    );

    let raw = VALID_CONFIG.replace("max_steps = 8", "workspace_root = \"   \"\nmax_steps = 8");
    let error = Config::from_toml(&raw).expect_err("empty workspace root must fail");
    assert!(
        format!("{error:#}").contains("`agent.workspace_root` must not be empty"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn rejects_zero_port() {
    let raw = VALID_CONFIG.replace("port = 18080", "port = 0");
    let error = Config::from_toml(&raw).expect_err("zero port must fail");
    assert!(
        format!("{error:#}").contains("`port` must be greater than 0"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn rejects_zero_max_steps() {
    let raw = VALID_CONFIG.replace("max_steps = 8", "max_steps = 0");
    let error = Config::from_toml(&raw).expect_err("zero max_steps must fail");
    assert!(
        format!("{error:#}").contains("`agent.max_steps` must be greater than 0"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn parses_turn_timeout_and_rejects_zero() {
    let raw = VALID_CONFIG.replace("max_steps = 8", "max_steps = 8\nturn_timeout_secs = 42");
    let config = Config::from_toml(&raw).expect("valid turn timeout config");
    assert_eq!(config.agent.turn_timeout, Some(Duration::from_secs(42)));

    let raw = VALID_CONFIG.replace("max_steps = 8", "max_steps = 8\nturn_timeout_secs = 0");
    let error = Config::from_toml(&raw).expect_err("zero turn timeout must fail");
    assert!(
        format!("{error:#}").contains("`agent.turn_timeout_secs` must be greater than 0"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn rejects_empty_required_strings() {
    let raw = VALID_CONFIG.replace("dir = \"providers.d\"", "dir = \"   \"");
    let error = Config::from_toml(&raw).expect_err("empty providers dir must fail");
    assert!(
        format!("{error:#}").contains("`providers.dir` must not be empty"),
        "unexpected error: {error:#}"
    );

    let raw = VALID_CONFIG.replace(
        "database_path = \"data/sessions.sqlite3\"",
        "database_path = \"   \"",
    );
    let error = Config::from_toml(&raw).expect_err("empty database path must fail");
    assert!(
        format!("{error:#}").contains("`session.database_path` must not be empty"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn rejects_unknown_fields() {
    let raw = format!("{VALID_CONFIG}\nunknown = true\n");
    let error = Config::from_toml(&raw).expect_err("unknown field must fail");
    assert!(
        format!("{error:#}").contains("unknown field"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn load_creates_default_config_when_missing() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("nested/harness.toml");
    assert!(!path.exists());

    let config = Config::load_or_create_from_path(&path).expect("create default config");
    assert!(path.is_file());
    assert_eq!(config.ip.to_string(), "127.0.0.1");
    assert_eq!(config.port, 8080);
    assert_eq!(config.agent.workspace_root.to_string_lossy(), ".");
    assert_eq!(config.agent.max_steps.get(), 32);
    assert_eq!(config.agent.turn_timeout, Some(Duration::from_secs(600)));
    assert_eq!(config.compaction, CompactionConfig::default());

    let raw = fs::read_to_string(&path).expect("read generated config");
    let parsed = Config::from_toml(&raw).expect("generated config must parse");
    assert_eq!(parsed.port, config.port);
    assert_eq!(parsed.agent.max_steps, config.agent.max_steps);
    assert_eq!(parsed.compaction, config.compaction);
    let reloaded = Config::load_or_create_from_path(&path).expect("reload config");
    assert_eq!(reloaded.port, config.port);
}

#[test]
fn default_paths_are_outside_the_workspace_and_relative_paths_resolve_from_config() {
    let default = Config::default();
    assert_ne!(
        default.session.database_path,
        std::path::PathBuf::from("data/sessions.sqlite3")
    );
    assert_ne!(
        default.credentials.path,
        std::path::PathBuf::from(".credentials.toml")
    );

    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("harness.toml");
    fs::write(&path, VALID_CONFIG).expect("write config");
    let loaded = Config::load_from_path(&path).expect("load config");
    assert_eq!(
        loaded.credentials.path,
        directory.path().join(".credentials.toml")
    );
    assert_eq!(loaded.providers_dir, directory.path().join("providers.d"));
    assert_eq!(
        loaded.session.database_path,
        directory.path().join("data/sessions.sqlite3")
    );
    assert_eq!(loaded.agent.workspace_root, std::path::PathBuf::from("."));
}
