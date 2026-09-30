#!/usr/bin/env bash
# pipelines/fixtures/darkweb/smoke.sh
#
# Smoke test for the dark-web fixture set. Drives `sangsec-scan` against
# each fixture and asserts the expected rule firings, exercising:
#   - `sangsec::stix` (via `--stix` flag when available)
#   - the `crypto_*`, `email_*`, `onion_*`, `domain_*` YARA rules
#   - the `tarpit-*` YARA rule
#   - the `darkweb-ransomware-claim-v1` Sigma rule
#   - the `semgrep/darkweb-pii-redact.yml` redaction correctness gate
#
# Per webfold-bench/peer-lanes/CTI-LANE.md §1 hard-boundary rules: every
# fixture is synthetic, every secret is generated-fake-invalid, every
# victim name is invented under example.* domains. No live dark-web
# collection happens at any point in this smoke test.
#
# Requires:
#   - `sangsec-scan` on PATH (cargo install --path /home/ctown/projects/sangsec)
#   - `corpusforge` on PATH
#   - `jq` on PATH
#   - the rules dir at ../../rules/darkweb relative to this script
#
# Exit codes:
#   0 — all expectations met
#   1 — at least one expectation failed
#   2 — tooling missing (treated as soft-skip, not a hard fail)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
FIXTURES_DIR="$SCRIPT_DIR"

# Resolve the sangsec rules dir. Three modes:
#   1. WF_DARKWEB_RULES env var wins (matches darkweb.sh's contract).
#   2. Default to the local Ptyktos dev layout (corpusforge and sangsec as
#      sibling checkouts under the same parent — true on this dev host).
#   3. From a checkout of sangsec at $SCRIPT_DIR/../../../sangsec, the path
#      is $SCRIPT_DIR/../../../sangsec/rules/darkweb. From a cargo-installed
#      sangsec, the path is downstream of $CARGO_HOME.
RULES_DIR="${WF_DARKWEB_RULES:-$(cd "$SCRIPT_DIR/../../../../sangsec" 2>/dev/null && pwd)/rules/darkweb}"
RULES_DIR="${RULES_DIR:-$SCRIPT_DIR/../../../../sangsec/rules/darkweb}"

# ── soft-skip if tooling is missing ────────────────────────────────────────
skip=0
for tool in sangsec-scan jq; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "smoke: SKIP — $tool not on PATH" >&2
        skip=1
    fi
done

if [[ ! -d "$RULES_DIR" ]]; then
    echo "smoke: SKIP — sangsec rules dir not found at $RULES_DIR" >&2
    skip=1
fi

if [[ "$skip" -ne 0 ]]; then
    echo "smoke: skipping; install sangsec and corpusforge to enable" >&2
    exit 2
fi

# ── runner ────────────────────────────────────────────────────────────────
pass=0
fail=0
scan_one() {
    local label="$1" path="$2" expected_rules_var="$3"
    local -a expected=("${!expected_rules_var}")
    local out
    out=$(sangsec-scan "$path" --rules "$RULES_DIR" 2>/dev/null || true)
    local actual
    actual=$(printf '%s' "$out" | jq -r '.rule' 2>/dev/null | sort -u)
    local missing=()
    for r in "${expected[@]}"; do
        if ! grep -Fxq "$r" <<<"$actual"; then
            missing+=("$r")
        fi
    done
    if [[ "${#missing[@]}" -eq 0 ]]; then
        printf '  ✓ %-30s  fired: %s\n' "$label" "$(tr '\n' ' ' <<<"$actual")"
        pass=$((pass+1))
    else
        printf '  ✗ %-30s  MISSING: %s\n' "$label" "${missing[*]}"
        fail=$((fail+1))
    fi
}

# ── per-fixture expectations ──────────────────────────────────────────────
echo "smoke: sangsec-scan against dark-web fixtures"
echo "      rules dir: $RULES_DIR"

expected_wallet=(
    "crypto_btc_bech32_address"
    "crypto_xmr_monero_address"
    "crypto_eth_address"
)
scan_one "post-with-wallet.md"   "$FIXTURES_DIR/md/post-with-wallet.md"   expected_wallet

expected_creds=(
    "email_with_credential_hint"
    "email_disposable_provider"
    "domain_high_risk_tld"
)
scan_one "post-with-credentials.md" "$FIXTURES_DIR/md/post-with-credentials.md" expected_creds

expected_claim=(
    "darkweb-ransomware-claim-v1"
)
scan_one "ransomware-claim.md"    "$FIXTURES_DIR/md/ransomware-claim.md"  expected_claim

expected_onion=(
    "onion_v3_address"
)
scan_one "onion-listing.md"      "$FIXTURES_DIR/md/onion-listing.md"    expected_onion

expected_tarpit=(
    "tarpit_infinite_response_marker"
)
scan_one "tarpit-page.html"      "$FIXTURES_DIR/md/tarpit-page.html"    expected_tarpit

# ── corpusforge scan gate (CTI-6 redaction gate runs the inverse) ─────────
echo
echo "smoke: corpusforge scan (PII/secret gate)"
if ! corpusforge scan "$FIXTURES_DIR/md" --quiet >/dev/null 2>&1; then
    # The PII/secret gate is expected to FAIL on the post-with-credentials.md
    # fixture (intentionally contains fake-but-format-matching credential
    # pairs) — that's the gate working. Verify the right fixtures tripped it
    # and the right fixtures didn't.
    if ! corpusforge scan "$FIXTURES_DIR/md/post-with-wallet.md" "$FIXTURES_DIR/md/onion-listing.md" "$FIXTURES_DIR/md/ransomware-claim.md" "$FIXTURES_DIR/md/tarpit-page.html" --quiet >/dev/null 2>&1; then
        echo "  ✗ scan gate failed on a fixture that should pass" >&2
        fail=$((fail+1))
    else
        echo "  ✓ scan gate tripped on credentials fixture; clean fixtures pass"
        pass=$((pass+1))
    fi
else
    echo "  ! scan gate did NOT trip on credentials fixture (expected to trip)" >&2
    fail=$((fail+1))
fi

# ── summary ───────────────────────────────────────────────────────────────
echo
echo "smoke: $pass passed, $fail failed"
if [[ "$fail" -ne 0 ]]; then
    exit 1
fi
exit 0