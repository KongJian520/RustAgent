use harness_app::config::{CompactionConfig, Config};
use harness_core::{CacheControl, ReasoningEffort, ServiceTier, ToolChoice, Verbosity};
use std::fs;
use std::path::PathBuf;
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
    assert_eq!(config.presets_path, PathBuf::from("presets.toml"));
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
    // Omitted request controls stay unset so provider defaults are preserved.
    assert_eq!(config.agent.model_options.reasoning_effort, None);
    assert_eq!(config.agent.model_options.verbosity, None);
    assert_eq!(config.agent.model_options.include_reasoning, None);
    assert_eq!(config.agent.model_options.include_usage, None);
    assert_eq!(config.agent.model_options.normalize_reasoning_content, None);
    assert_eq!(config.agent.model_options.seed, None);
    assert_eq!(config.agent.model_options.service_tier, None);
    assert_eq!(config.agent.model_options.tool_choice, None);
    assert_eq!(config.agent.model_options.prompt_cache_key, None);
    assert_eq!(config.agent.model_options.cache_control, None);
    assert_eq!(config.agent.model_options.stream_header_timeout_secs, None);
    assert_eq!(config.agent.model_options.stream_read_timeout_secs, None);
    assert!(config.agent.model_options.extra_headers.is_empty());
    assert_eq!(config.agent.model_options.extra_body, None);
    assert_eq!(config.agent.model_options.capture_raw_body, None);
    assert_eq!(config.agent.model_options.log_raw_frames, None);
    assert_eq!(config.agent.model_options.response_format, None);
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
    assert!(config.agent.generate_titles);
    assert_eq!(config.compaction, CompactionConfig::default());
    assert!(config.presets_path.ends_with("presets.toml"));
    assert_ne!(config.presets_path, PathBuf::from("presets.toml"));

    let raw = fs::read_to_string(&path).expect("read generated config");
    let parsed = Config::from_toml(&raw).expect("generated config must parse");
    assert_eq!(parsed.port, config.port);
    assert_eq!(parsed.agent.max_steps, config.agent.max_steps);
    assert_eq!(parsed.agent.generate_titles, config.agent.generate_titles);
    assert_eq!(parsed.compaction, config.compaction);
    assert_eq!(parsed.presets_path, config.presets_path);
    let reloaded = Config::load_or_create_from_path(&path).expect("reload config");
    assert_eq!(reloaded.port, config.port);
    assert_eq!(reloaded.presets_path, config.presets_path);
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
    assert_ne!(default.presets_path, PathBuf::from("presets.toml"));

    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("harness.toml");
    fs::write(&path, VALID_CONFIG).expect("write config");
    let loaded = Config::load_from_path(&path).expect("load config");
    assert_eq!(
        loaded.credentials.path,
        directory.path().join(".credentials.toml")
    );
    assert_eq!(loaded.providers_dir, directory.path().join("providers.d"));
    assert_eq!(loaded.presets_path, directory.path().join("presets.toml"));
    assert_eq!(
        loaded.session.database_path,
        directory.path().join("data/sessions.sqlite3")
    );
    assert_eq!(loaded.agent.workspace_root, std::path::PathBuf::from("."));
}

#[test]
fn parses_presets_path_section_and_resolves_it_against_config_directory() {
    let raw = format!("{VALID_CONFIG}\n[presets]\npath = \"custom/presets.toml\"\n");
    let config = Config::from_toml(&raw).expect("presets section must parse");
    assert_eq!(config.presets_path, PathBuf::from("custom/presets.toml"));

    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("harness.toml");
    fs::write(&path, raw).expect("write config");
    let loaded = Config::load_from_path(&path).expect("load config");
    assert_eq!(
        loaded.presets_path,
        directory.path().join("custom/presets.toml")
    );

    let raw = format!("{VALID_CONFIG}\n[presets]\npath = \"   \"\n");
    let error = Config::from_toml(&raw).expect_err("empty presets path must fail");
    assert!(
        format!("{error:#}").contains("`presets.path` must not be empty"),
        "unexpected error: {error:#}"
    );

    let raw = format!("{VALID_CONFIG}\n[presets]\nunknown = 1\n");
    let error = Config::from_toml(&raw).expect_err("unknown presets field must fail");
    assert!(
        format!("{error:#}").contains("unknown field"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn parses_extended_model_options_into_domain_types() {
    let raw = format!(
        r#"{VALID_CONFIG}
reasoning_effort = "budget:2048"
verbosity = "high"
include_reasoning = true
include_usage = true
normalize_reasoning_content = false
seed = 42
service_tier = "flex"
tool_choice = "tool:lookup"
prompt_cache_key = "cache-key"
cache_control = "ephemeral1h"
stream_header_timeout_secs = 10
stream_read_timeout_secs = 20
extra_headers = {{ "X-Test" = "value", "X-Other" = "two" }}
extra_body = {{ custom = true, nested = {{ items = [1, 2] }} }}
capture_raw_body = true
log_raw_frames = false
"#
    );
    let options = Config::from_toml(&raw)
        .expect("extended options config")
        .agent
        .model_options;

    assert_eq!(
        options.reasoning_effort,
        Some(ReasoningEffort::Budget(2_048))
    );
    assert_eq!(options.verbosity, Some(Verbosity::High));
    assert_eq!(options.include_reasoning, Some(true));
    assert_eq!(options.include_usage, Some(true));
    assert_eq!(options.normalize_reasoning_content, Some(false));
    assert_eq!(options.seed, Some(42));
    assert_eq!(options.service_tier, Some(ServiceTier::Flex));
    assert_eq!(
        options.tool_choice,
        Some(ToolChoice::Tool("lookup".to_owned()))
    );
    assert_eq!(options.prompt_cache_key.as_deref(), Some("cache-key"));
    assert_eq!(options.cache_control, Some(CacheControl::Ephemeral1h));
    assert_eq!(options.stream_header_timeout_secs, Some(10));
    assert_eq!(options.stream_read_timeout_secs, Some(20));
    assert_eq!(
        options.extra_headers.get("X-Test").map(String::as_str),
        Some("value")
    );
    assert_eq!(
        options.extra_headers.get("X-Other").map(String::as_str),
        Some("two")
    );
    assert_eq!(
        options.extra_body,
        Some(serde_json::json!({
            "custom": true,
            "nested": {"items": [1, 2]}
        }))
    );
    assert_eq!(options.capture_raw_body, Some(true));
    assert_eq!(options.log_raw_frames, Some(false));
    assert_eq!(options.response_format, None);
}

#[test]
fn maps_enum_model_option_spellings() {
    fn parse_extra(line: &str) -> harness_core::ModelOptions {
        let raw = format!("{VALID_CONFIG}\n{line}\n");
        Config::from_toml(&raw)
            .unwrap_or_else(|error| panic!("config with `{line}` should parse: {error:#}"))
            .agent
            .model_options
    }

    let reasoning_cases = [
        ("zero", ReasoningEffort::Zero),
        ("none", ReasoningEffort::Zero),
        ("minimal", ReasoningEffort::Minimal),
        ("low", ReasoningEffort::Low),
        ("medium", ReasoningEffort::Medium),
        ("high", ReasoningEffort::High),
        ("xhigh", ReasoningEffort::XHigh),
        ("max", ReasoningEffort::Max),
        ("budget:512", ReasoningEffort::Budget(512)),
        ("  HIGH ", ReasoningEffort::High),
    ];
    for (raw, expected) in reasoning_cases {
        assert_eq!(
            parse_extra(&format!("reasoning_effort = \"{raw}\"")).reasoning_effort,
            Some(expected),
            "reasoning_effort = {raw:?}"
        );
    }

    for (raw, expected) in [
        ("low", Verbosity::Low),
        ("medium", Verbosity::Medium),
        ("high", Verbosity::High),
    ] {
        assert_eq!(
            parse_extra(&format!("verbosity = \"{raw}\"")).verbosity,
            Some(expected)
        );
    }

    for (raw, expected) in [
        ("flex", ServiceTier::Flex),
        ("auto", ServiceTier::Auto),
        ("default", ServiceTier::Default),
    ] {
        assert_eq!(
            parse_extra(&format!("service_tier = \"{raw}\"")).service_tier,
            Some(expected)
        );
    }

    for (raw, expected) in [
        ("auto", ToolChoice::Auto),
        ("none", ToolChoice::None),
        ("required", ToolChoice::Required),
        ("tool:read_file", ToolChoice::Tool("read_file".to_owned())),
    ] {
        assert_eq!(
            parse_extra(&format!("tool_choice = \"{raw}\"")).tool_choice,
            Some(expected)
        );
    }

    for (raw, expected) in [
        ("ephemeral", CacheControl::Ephemeral),
        ("memory", CacheControl::Memory),
        ("ephemeral5m", CacheControl::Ephemeral5m),
        ("ephemeral1h", CacheControl::Ephemeral1h),
        ("ephemeral24h", CacheControl::Ephemeral24h),
    ] {
        assert_eq!(
            parse_extra(&format!("cache_control = \"{raw}\"")).cache_control,
            Some(expected)
        );
    }
}

#[test]
fn rejects_invalid_extended_model_option_values() {
    fn error_for(line: &str) -> String {
        let raw = format!("{VALID_CONFIG}\n{line}\n");
        let error = Config::from_toml(&raw).expect_err("invalid option must fail");
        format!("{error:#}")
    }

    for (line, expected) in [
        (
            "reasoning_effort = \"extreme\"",
            "`agent.model_options.reasoning_effort` must be one of zero, none, minimal",
        ),
        (
            "reasoning_effort = \"budget:abc\"",
            "`agent.model_options.reasoning_effort` budget must be a non-negative integer",
        ),
        (
            "reasoning_effort = \"budget:-1\"",
            "`agent.model_options.reasoning_effort` budget must be a non-negative integer",
        ),
        (
            "verbosity = \"verbose\"",
            "`agent.model_options.verbosity` must be one of low, medium, high",
        ),
        (
            "service_tier = \"turbo\"",
            "`agent.model_options.service_tier` must be one of flex, auto, default",
        ),
        (
            "tool_choice = \"always\"",
            "`agent.model_options.tool_choice` must be auto, none, required, or `tool:<name>`",
        ),
        (
            "tool_choice = \"tool:\"",
            "`agent.model_options.tool_choice` requires a non-empty tool name",
        ),
        (
            "cache_control = \"forever\"",
            "`agent.model_options.cache_control` must be one of ephemeral, memory",
        ),
        (
            "stream_header_timeout_secs = 0",
            "`agent.model_options.stream_header_timeout_secs` must be greater than 0",
        ),
        (
            "stream_read_timeout_secs = 0",
            "`agent.model_options.stream_read_timeout_secs` must be greater than 0",
        ),
        (
            "prompt_cache_key = \"   \"",
            "`agent.model_options.prompt_cache_key` must not be empty",
        ),
    ] {
        let error = error_for(line);
        assert!(
            error.contains(expected),
            "`{line}` error should contain {expected:?}, got: {error}"
        );
    }
}

#[test]
fn validates_extra_headers_without_leaking_values() {
    fn error_for_extra_headers(line: &str) -> String {
        let raw = format!("{VALID_CONFIG}\n{line}\n");
        let error = Config::from_toml(&raw).expect_err("invalid extra_headers must fail");
        format!("{error:#}")
    }

    let error = error_for_extra_headers(r#"extra_headers = { "Bad Header" = "value" }"#);
    assert!(
        error.contains("invalid HTTP header name `Bad Header`"),
        "unexpected error: {error}"
    );

    // Header values commonly hold credentials, so the error names the header
    // but must never echo the value.
    let error =
        error_for_extra_headers(r#"extra_headers = { "X-Auth" = "secret-token\nsecond-line" }"#);
    assert!(
        error.contains("invalid HTTP header value for `X-Auth`"),
        "unexpected error: {error}"
    );
    assert!(
        !error.contains("secret-token"),
        "error must not leak header values: {error}"
    );
}

#[test]
fn response_format_is_not_a_global_config_option() {
    let raw = format!("{VALID_CONFIG}\nresponse_format = \"json\"\n");
    let error = Config::from_toml(&raw).expect_err("response_format must be rejected");
    assert!(
        format!("{error:#}").contains("unknown field"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn documented_example_config_parses_with_defaults() {
    let raw = include_str!("../../../harness.toml.example");
    let config = Config::from_toml(raw).expect("harness.toml.example must parse");
    assert_eq!(config.ip.to_string(), "127.0.0.1");
    assert_eq!(config.port, 8080);
    assert_eq!(config.agent.max_steps.get(), 32);
    assert_eq!(config.agent.turn_timeout, None);
    assert!(config.agent.generate_titles);
    assert_eq!(config.agent.workspace_root, PathBuf::from("."));
    assert_eq!(config.presets_path, PathBuf::from("presets.toml"));
    assert_eq!(config.compaction, CompactionConfig::default());
    assert_eq!(config.agent.model_options.reasoning_effort, None);
    assert!(config.agent.model_options.extra_headers.is_empty());
    assert_eq!(config.agent.model_options.extra_body, None);
}

#[test]
fn generate_titles_can_be_disabled() {
    let raw = VALID_CONFIG.replace("max_steps = 8", "max_steps = 8\ngenerate_titles = false");
    let config = Config::from_toml(&raw).expect("valid config");
    assert!(!config.agent.generate_titles);
}
