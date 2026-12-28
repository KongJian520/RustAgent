use harness_app::config::Config;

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
