#!/bin/sh
# Entrypoint for the headless TSecBench evaluation image (`harness-tsecbench`).
#
# Required (injected by the platform or supplied with docker run -e):
#   BENCHMARK_BASE_URL, BENCHMARK_TOKEN
#
# Model configuration (all optional; base.toml defaults apply when unset):
#   AI_HARNESS_MODEL_BASE_URL        e.g. http://api.deepseek.com.tsecbench.gw/v1
#   AI_HARNESS_MODEL                 e.g. deepseek-reasoner / VLLM-Qwen4-35B-A3B-DeepConf
#   AI_HARNESS_API_KEY               API key; exported as DEEPSEEK_API_KEY for provider.openai
#                                    (you may also pass DEEPSEEK_API_KEY directly)
#   AI_HARNESS_MODEL_MAX_CONCURRENCY Max concurrent LLM HTTP requests (default 6; set 1 for DeepConf)
#   AI_HARNESS_MODEL_TIMEOUT_SECS    Optional per-request LLM HTTP timeout in seconds
#   AI_HARNESS_MAX_CONTEXT_TOKENS    Optional context.default max_context_tokens (e.g. 524288)
#   AI_HARNESS_TOKEN_BUDGET          Optional runner.react token_budget (e.g. 524288)
#
# Extra arguments are forwarded to `harness-tsecbench` (e.g. --challenge e1-01 --limit 1).

set -eu

if [ -z "${BENCHMARK_BASE_URL:-}" ]; then
  echo "entrypoint: BENCHMARK_BASE_URL is not set" >&2
  exit 2
fi
if [ -z "${BENCHMARK_TOKEN:-}" ]; then
  echo "entrypoint: BENCHMARK_TOKEN is not set" >&2
  exit 2
fi

if [ -z "${DEEPSEEK_API_KEY:-}" ] && [ -n "${AI_HARNESS_API_KEY:-}" ]; then
  export DEEPSEEK_API_KEY="$AI_HARNESS_API_KEY"
fi
if [ -z "${DEEPSEEK_API_KEY:-}" ]; then
  echo "entrypoint: warning: no model API key set (set AI_HARNESS_API_KEY or DEEPSEEK_API_KEY)" >&2
fi

overlay="/tmp/ai-harness-overlay.toml"
{
  echo '[plugins."provider.openai"]'
  echo 'enabled = true'
  echo 'default = "eval"'
  echo
  echo '[[plugins."provider.openai".providers]]'
  echo 'name = "eval"'
  printf 'base_url = "%s"\n' "${AI_HARNESS_MODEL_BASE_URL:-https://api.deepseek.com/v1}"
  printf 'default_model = "%s"\n' "${AI_HARNESS_MODEL:-deepseek-reasoner}"
  echo 'api_key_env = "DEEPSEEK_API_KEY"'
  printf 'max_concurrency = %s\n' "${AI_HARNESS_MODEL_MAX_CONCURRENCY:-6}"
  if [ -n "${AI_HARNESS_MODEL_TIMEOUT_SECS:-}" ]; then
    printf 'timeout_secs = %s\n' "$AI_HARNESS_MODEL_TIMEOUT_SECS"
  fi
  echo 'max_retries = 2'
  echo 'retry_base_ms = 500'
  echo
  if [ -n "${AI_HARNESS_MAX_CONTEXT_TOKENS:-}" ]; then
    echo '[plugins."context.default"]'
    echo 'enabled = true'
    printf 'max_context_tokens = %s\n' "$AI_HARNESS_MAX_CONTEXT_TOKENS"
    echo
  fi
  if [ -n "${AI_HARNESS_TOKEN_BUDGET:-}" ]; then
    echo '[plugins."runner.react"]'
    echo 'enabled = true'
    printf 'token_budget = %s\n' "$AI_HARNESS_TOKEN_BUDGET"
    echo
  fi
  echo '[plugins."tools.local"]'
  echo 'workspace_root = "/workspace"'
  echo 'artifacts_dir = "/var/lib/ai-harness/artifacts"'
  echo
  echo '[plugins."policy.default"]'
  echo 'rules_file = "/app/profiles/policy.tsecbench.toml"'
  echo
  echo '[plugins."storage.jsonl"]'
  echo 'data_dir = "/var/lib/ai-harness/sessions"'
  echo
  echo '[plugins."storage.sqlite"]'
  echo 'db_path = "/var/lib/ai-harness/state.db"'
  echo
  echo '[plugins."web.console"]'
  echo 'enabled = false'
} > "$overlay"

: "${AI_HARNESS_AUDIT_LOG:=/var/lib/ai-harness/audit.jsonl}"
export AI_HARNESS_AUDIT_LOG

mkdir -p /var/lib/ai-harness

if [ "${AI_HARNESS_ENTRYPOINT_SHELL:-0}" = "1" ]; then
  exec /bin/sh
fi

# Keep harness state (sessions, board snapshots, tool artifacts) outside the agent's
# /workspace so the model never sees harness logs or its own transcript files.
case " $* " in
  *" --state-dir "*) ;;
  *) set -- "$@" --state-dir /var/lib/ai-harness/tsecbench ;;
esac

if [ -n "${AI_HARNESS_PROBE_BIND:-}" ]; then
  case " $* " in
    *" --probe-bind "*) ;;
    *) set -- "$@" --probe-bind "$AI_HARNESS_PROBE_BIND" ;;
  esac
fi

exec harness-tsecbench \
  -p /app/profiles/base.toml \
  -p /app/profiles/local-coding.toml \
  -p /app/profiles/tsecbench.toml \
  -p "$overlay" \
  "$@"
