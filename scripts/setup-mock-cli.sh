#!/usr/bin/env bash
# Install deterministic upstream and native CLI mocks for helper/UI tests.
#
# Usage:
#   ./scripts/setup-mock-cli.sh
#   PATH="$(./scripts/setup-mock-cli.sh --print-bin):$PATH" ...
#
# The mocks live under $CODEXBAR_MOCK_DIR (default /tmp/codexbar-plasma-mock).

set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=lib/repo-env.sh
source "$repo_root/scripts/lib/repo-env.sh"

print_bin=0
if [[ "${1:-}" == "--print-bin" ]]; then
  print_bin=1
fi

mkdir -p "$CODEXBAR_MOCK_DIR"
mock_bin="$CODEXBAR_MOCK_DIR/codexbar"
native_mock_bin="$CODEXBAR_MOCK_DIR/codexbar-plasmoid"

cat >"$mock_bin" <<'MOCK'
#!/usr/bin/env bash
# Deterministic CodexBar CLI mock for plasmoid tests.
set -euo pipefail

cmd="${1:-}"
shift || true

# Tolerate common flags; ignore values we do not need for the mock payload.
provider="all"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --provider) provider="${2:-all}"; shift 2 ;;
    --format|--source|--account|--account-index|--timeout) shift 2 || true ;;
    --json-only|--status|--no-credits|--all-accounts) shift ;;
    *) shift ;;
  esac
done

iso_now="$(date -u +"%Y-%m-%dT%H:%M:%SZ" 2>/dev/null || echo "2026-07-26T12:00:00Z")"
reset_expires="$(date -u -d '+16 days 6 hours' +"%Y-%m-%dT%H:%M:%SZ" 2>/dev/null || echo "2026-09-21T18:00:00Z")"
day0="$(date -u +"%Y-%m-%d" 2>/dev/null || echo "2026-07-26")"
day1="$(date -u -d 'yesterday' +"%Y-%m-%d" 2>/dev/null || echo "2026-07-25")"
codex_second_weekly_percent="${CODEXBAR_MOCK_CODEX_SECOND_WEEKLY_PERCENT:-70}"

# Shape matches real CLI: top-level provider + nested usage / cost fields.
usage_json='[
  {
    "provider": "codex",
    "account": "mock-codex@example.com",
    "source": "oauth",
    "version": "0.0.0-mock",
    "credits": { "remaining": 112.4, "updatedAt": "'"$iso_now"'" },
    "usage": {
      "accountEmail": "mock-codex@example.com",
      "loginMethod": "plus",
      "updatedAt": "'"$iso_now"'",
      "primary": { "usedPercent": 37, "remainingPercent": 63, "resetsAt": "'"$iso_now"'" },
      "secondary": { "usedPercent": 20, "remainingPercent": 80, "resetsAt": "'"$iso_now"'" },
      "codeReview": { "remainingPercent": 91 },
      "codexResetCredits": {
        "availableCount": 1,
        "nextExpiresAt": "'"$reset_expires"'",
        "credits": [
          {
            "id": "mock-reset-credit",
            "title": "Full reset",
            "status": "available",
            "expiresAt": "'"$reset_expires"'"
          }
        ],
        "updatedAt": "'"$iso_now"'"
      },
      "openaiDashboard": {
        "dailyBreakdown": [
          { "date": "'"$day1"'", "totalTokens": 50000, "costUSD": 1.1 },
          { "date": "'"$day0"'", "totalTokens": 128000, "costUSD": 2.45 }
        ]
      }
    },
    "status": { "indicator": "none", "description": "Operational" }
  },
  {
    "provider": "codex",
    "account": "mock-codex-second@example.com",
    "source": "oauth",
    "version": "0.0.0-mock",
    "usage": {
      "accountEmail": "mock-codex-second@example.com",
      "loginMethod": "plus",
      "updatedAt": "'"$iso_now"'",
      "primary": { "usedPercent": 12, "remainingPercent": 88, "resetsAt": "'"$iso_now"'" },
      "secondary": { "usedPercent": 30, "remainingPercent": '"$codex_second_weekly_percent"', "resetsAt": "'"$iso_now"'" }
    },
    "status": { "indicator": "none", "description": "Operational" }
  },
  {
    "provider": "claude",
    "account": "mock-claude@example.com",
    "source": "cli",
    "version": "0.0.0-mock",
    "usage": {
      "accountEmail": "mock-claude@example.com",
      "loginMethod": "pro",
      "updatedAt": "'"$iso_now"'",
      "primary": { "usedPercent": 40, "remainingPercent": 60, "resetsAt": "'"$iso_now"'" },
      "secondary": { "usedPercent": 55, "remainingPercent": 45, "resetsAt": "'"$iso_now"'" },
      "tertiary": { "usedPercent": 10, "remainingPercent": 90, "resetsAt": "'"$iso_now"'" }
    },
    "status": { "indicator": "none", "description": "Operational" }
  }
]'

cost_json='[
  {
    "provider": "claude",
    "sessionCostUSD": 0.8,
    "sessionTokens": 40000,
    "last30DaysCostUSD": 12.0,
    "last30DaysTokens": 500000,
    "currencyCode": "USD",
    "updatedAt": "'"$iso_now"'",
    "daily": [
      { "date": "'"$day0"'", "totalCost": 0.8, "totalTokens": 40000, "modelBreakdowns": [ { "name": "claude-upstream-mock", "costUSD": 0.8, "totalTokens": 40000 } ] }
    ]
  }
]'

antigravity_cost_json='[
  {
    "provider": "antigravity",
    "sessionCostUSD": 0.25,
    "sessionTokens": 180000,
    "last30DaysCostUSD": 1,
    "last30DaysTokens": 400000,
    "historyCoverageIsEstablished": true,
    "coverage": { "estimated": 5, "unpriced": 2 },
    "daily": [
      { "date": "'"$day0"'", "totalCost": 0.25, "totalTokens": 180000, "modelBreakdowns": [ { "modelName": "gemini-unpriced", "totalTokens": 80000 }, { "modelName": "gemini-3.8-flash-tiered", "cost": 0.25, "totalTokens": 100000 } ] },
      { "date": "'"$day1"'", "totalCost": 0.75, "totalTokens": 220000, "modelBreakdowns": [ { "modelName": "gemini-3.8-flash-tiered", "cost": 0.75, "totalTokens": 220000 } ] }
    ]
  }
]'

case "$cmd" in
  usage)
    printf '%s\n' "$usage_json"
    ;;
  cost)
    if [[ "$provider" == "antigravity" ]]; then
      printf '%s\n' "$antigravity_cost_json"
    else
      printf '%s\n' "$cost_json"
    fi
    ;;
  --version|version)
    echo "codexbar 0.0.0-mock"
    ;;
  *)
    # Unknown subcommands: still emit JSON-ish empty for resilience tests
    echo "[]"
    ;;
esac
MOCK

chmod +x "$mock_bin"

cat >"$native_mock_bin" <<'MOCK'
#!/usr/bin/env bash
# Deterministic bundled native CLI mock for plasmoid tests.
set -euo pipefail

cmd="${1:-}"
shift || true
provider="all"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --provider) provider="${2:-all}"; shift 2 ;;
    --format) shift 2 || true ;;
    --json-only) shift ;;
    *) shift ;;
  esac
done

iso_now="$(date -u +"%Y-%m-%dT%H:%M:%SZ" 2>/dev/null || echo "2026-07-26T12:00:00Z")"
day0="$(date -u +"%Y-%m-%d" 2>/dev/null || echo "2026-07-26")"
day1="$(date -u -d 'yesterday' +"%Y-%m-%d" 2>/dev/null || echo "2026-07-25")"

if [[ "$cmd" == "cost" && ( "$provider" == "codex" || "$provider" == "all" ) ]]; then
  printf '%s\n' '[
    {
      "provider": "codex",
      "sessionCostUSD": 3.21,
      "sessionTokens": 333000,
      "last30DaysCostUSD": 54.32,
      "last30DaysTokens": 4321000,
      "currencyCode": "USD",
      "updatedAt": "'"$iso_now"'",
      "daily": [
        { "date": "'"$day1"'", "totalCost": 1.23, "totalTokens": 123000, "modelBreakdowns": [ { "name": "gpt-native-mock", "costUSD": 1.23, "totalTokens": 123000 } ] },
        { "date": "'"$day0"'", "totalCost": 3.21, "totalTokens": 333000, "modelBreakdowns": [ { "name": "gpt-native-mock", "costUSD": 3.21, "totalTokens": 333000 } ] }
      ]
    }
  ]'
elif [[ "$cmd" == "cost" && "$provider" == "antigravity" ]]; then
  printf '%s\n' '[
    {
      "provider": "antigravity",
      "sessionCostUSD": 0.25,
      "sessionTokens": 180000,
      "last30DaysCostUSD": 1,
      "last30DaysTokens": 400000,
      "historyCoverageIsEstablished": true,
      "coverage": { "estimated": 5, "unpriced": 2 },
      "daily": [
        { "date": "'"$day0"'", "totalCost": 0.25, "totalTokens": 180000, "modelBreakdowns": [ { "modelName": "gemini-unpriced", "totalTokens": 80000 }, { "modelName": "gemini-3.8-flash-tiered", "cost": 0.25, "totalTokens": 100000 } ] },
        { "date": "'"$day1"'", "totalCost": 0.75, "totalTokens": 220000, "modelBreakdowns": [ { "modelName": "gemini-3.8-flash-tiered", "cost": 0.75, "totalTokens": 220000 } ] }
      ]
    }
  ]'
elif [[ "$cmd" == "usage" && "$provider" == "antigravity" ]]; then
  printf '%s\n' '[{
    "provider": "antigravity",
    "source": "native",
    "usage": {
      "updatedAt": "'"$iso_now"'",
      "usageRows": [
        { "id": "gemini-weekly", "title": "Gemini weekly limit", "percentLeft": '"${CODEXBAR_MOCK_ANTIGRAVITY_WEEKLY_PERCENT:-82}"' },
        { "id": "claude-gpt-weekly", "title": "Claude/GPT weekly limit", "percentLeft": 74 },
        { "id": "gemini-five-hour", "title": "Gemini five-hour limit", "percentLeft": 63 }
      ]
    }
  }]'
elif [[ "$cmd" == "--version" || "$cmd" == "version" ]]; then
  echo "codexbar-plasmoid 0.0.0-mock"
else
  echo "[]"
fi
MOCK

chmod +x "$native_mock_bin"

if [[ "$print_bin" -eq 1 ]]; then
  printf '%s\n' "$CODEXBAR_MOCK_DIR"
else
  echo "Mock CLIs installed: $mock_bin, $native_mock_bin"
  echo "Use: PATH=$CODEXBAR_MOCK_DIR:\$PATH CODEXBAR_NATIVE_CLI=$native_mock_bin <command>"
fi
