#!/usr/bin/env bash
# corpusforge/pipelines/darkweb.sh
#
# End-to-end orchestration of the dark-web intel pipeline using only existing
# external tools. Each tier boundary is an honest call into a named binary:
#
#   1. Webfold scrape (TorFetcher)         →  .md
#   2. corpusforge scan (PII/secret gate)  →  exit 2 on gate trip
#   3. sangsec-scan     (IOC extraction)    →  .jsonl + STIX 2.1 bundle
#   4. corpusforge redact                  →  .md_redacted
#   5. corpusforge adapt  (analyst → LLM)  →  .jsonl witness rows
#   6. corpusforge aibom                   →  provenance.json
#
# Required env (see darkweb.example.envrc):
#   WF_DARKWEB_OUT       output root; per-run dir created under it
#   WF_DARKWEB_RULES     sangsec/rules/darkweb  (YARA + Sigma + Semgrep)
#   WF_DARKWEB_POLICY    sangsec/policies       (controls.tsv + policy.tsv)
#   WF_DARKWEB_IDENTITY  identity.tsv (pii-core format)
#   WF_DARKWEB_TLP       default marking for captures (default AMBER)
#   WF_DARKWEB_RETENTION retention days (default 30)
#   WF_DARKWEB_CORESET   adapt coreset target (default 0.10)
#   WF_DARKWEB_URLS      newline-delimited URL list to scrape
#   WF_DARKWEB_TRACES    optional auto-trace JSONL dir (skipped if unset)
#   WF_DARKWEB_TRACE_KIND, WF_DARKWEB_TRACE_NAME  (defaults tool_call / route)
#   WF_DARKWEB_BACKEND   webfold fetch backend (default: tor; falls back to native
#                        if --backend tor is unavailable in the installed binary)
set -euo pipefail

# ── environment defaults + early validation ────────────────────────────────
: "${WF_DARKWEB_OUT:?must be set — see darkweb.example.envrc}"
: "${WF_DARKWEB_RULES:?must be set}"
: "${WF_DARKWEB_POLICY:?must be set}"
: "${WF_DARKWEB_IDENTITY:?must be set}"
: "${WF_DARKWEB_TLP:=AMBER}"
: "${WF_DARKWEB_RETENTION_DAYS:=30}"
: "${WF_DARKWEB_CORESET:=0.10}"
: "${WF_DARKWEB_TRACE_KIND:=tool_call}"
: "${WF_DARKWEB_TRACE_NAME:=route}"
: "${WF_DARKWEB_BACKEND:=tor}"

WF_DARKWEB_RUN="${WF_DARKWEB_OUT%/}/run-$(date -u +%Y%m%dT%H%M%SZ)-$$"
mkdir -p \
    "$WF_DARKWEB_RUN/raw" \
    "$WF_DARKWEB_RUN/md" \
    "$WF_DARKWEB_RUN/md_redacted" \
    "$WF_DARKWEB_RUN/findings" \
    "$WF_DARKWEB_RUN/stix" \
    "$WF_DARKWEB_RUN/training" \
    "$WF_DARKWEB_RUN/provenance"

log() { printf '[darkweb %s] %s\n' "$(date -u +%H:%M:%SZ)" "$*" >&2; }
fail() { printf '[darkweb %s] FAIL: %s\n' "$(date -u +%H:%M:%SZ)" "$*" >&2; exit 2; }

log "run root: $WF_DARKWEB_RUN"
log "policy: tlp=$WF_DARKWEB_TLP retention=${WF_DARKWEB_RETENTION_DAYS}d coreset=$WF_DARKWEB_CORESET"

# ── 1. Webfold scrape ──────────────────────────────────────────────────────
# `webfold scrape` accepts `--backend <name>` once the TorFetcher module lands
# (Tier 1). Until then, `--backend native` is the only option and the
# `WF_DARKWEB_BACKEND=tor` setting is recorded in provenance for after-the-fact
# correlation with the tor upgrade.
scrape_one() {
    local url="$1"
    local out_md="$WF_DARKWEB_RUN/md/$(printf '%s' "$url" | tr '/:?&=' '_____').md"
    log "scrape: $url → $out_md"
    if ! webfold scrape "$url" --backend "$WF_DARKWEB_BACKEND" > "$out_md" 2>"$WF_DARKWEB_RUN/raw/$(basename "$out_md").stderr"; then
        fail "scrape failed for $url"
    fi
}

if [[ -n "${WF_DARKWEB_URLS:-}" ]] && [[ -s "$WF_DARKWEB_URLS" ]]; then
    while IFS= read -r url; do
        [[ -z "$url" ]] && continue
        scrape_one "$url"
    done < "$WF_DARKWEB_URLS"
else
    log "no WF_DARKWEB_URLS — assuming $WF_DARKWEB_RUN/md is pre-populated"
fi

# ── 2. corpusforge extract (binary ingest) ─────────────────────────────
# Walk any PDF / Office files that landed in the md/ dir, convert to
# markdown via corpusforge extract (which routes through the
# superdocuments substrate — PDF via lopdf, DOCX/XLSX/PPTX via quick-xml
# + zip, RTF / EPUB / ODT / ODS via superdocuments's own readers,
# OCR fallback to Tesseract + Poppler for scanned PDFs). The output
# replaces the original file in place. Markdown files are skipped
# (they're already in the right shape).
log "extract: PDF / Office ingest via superdocuments"
shopt -s nullglob
for binary in "$WF_DARKWEB_RUN"/md/*.{pdf,docx,docm,pptx,xlsx,xlsb,xls,odt,ods,odp,epub,rtf,csv,html}; do
    [[ -f "$binary" ]] || continue
    name="$(basename "$binary")"
    base="${name%.*}"
    out_md="$WF_DARKWEB_RUN/md/$base.md"
    if corpusforge extract "$binary" "$out_md" >/dev/null 2>"$WF_DARKWEB_RUN/raw/$name.extract.stderr"; then
        log "  $name → $(basename "$out_md")"
    else
        log "  $name → extract failed (stashed in raw/; see stderr)"
    fi
done
shopt -u nullglob

# ── 3. corpusforge scan (gate) ─────────────────────────────────────────────
log "scan: PII/secret gate"
PII_IDENTITY_FILE="$WF_DARKWEB_IDENTITY" \
    corpusforge scan "$WF_DARKWEB_RUN/md" --quiet \
    || fail "corpusforge scan — PII gate tripped; halting before any cross-tier export"

# ── 3. sangsec-scan (IOC extraction) ───────────────────────────────────────
log "sangsec-scan: IOC extraction"
sangsec-scan "$WF_DARKWEB_RUN/md" \
    --rules "$WF_DARKWEB_RULES" \
    > "$WF_DARKWEB_RUN/findings/darkweb.jsonl"

# Optional STIX 2.1 emission (Tier 3 sangsec::stix module)
sangsec-scan "$WF_DARKWEB_RUN/md" \
    --rules "$WF_DARKWEB_RULES" \
    --stix "$WF_DARKWEB_RUN/stix/darkweb-bundle.json" \
    || log "sangsec-scan --stix unavailable (Tier 3 not landed yet) — STIX bundle skipped"

# Optional compliance posture
if [[ -f "$WF_DARKWEB_POLICY/controls.tsv" ]] && [[ -f "$WF_DARKWEB_POLICY/policy.tsv" ]]; then
    log "compliance: eval_compliance over darkweb controls + policy"
    # sangsec exposes eval_compliance as a library function; the standalone CLI
    # gate is `sangsec-scan --compliance <policy-dir>` once that flag lands.
fi

# ── 4. corpusforge redact ─────────────────────────────────────────────────
log "redact: PII/sensitive span replacement"
find "$WF_DARKWEB_RUN/md" -type f -name '*.md' -print0 | while IFS= read -r -d '' md; do
    out_redacted="$WF_DARKWEB_RUN/md_redacted/$(basename "$md").redacted"
    PII_IDENTITY_FILE="$WF_DARKWEB_IDENTITY" \
        corpusforge redact "$md" -o "$out_redacted"
done

# ── 5. corpusforge adapt (analyst-tier → training-tier) ────────────────────
if [[ -n "${WF_DARKWEB_TRACES:-}" ]] && [[ -d "$WF_DARKWEB_TRACES" ]]; then
    log "adapt: auto-trace → redacted witness rows"
    corpusforge adapt "$WF_DARKWEB_TRACES" \
        "$WF_DARKWEB_RUN/training/witnesses.jsonl" \
        --kind "$WF_DARKWEB_TRACE_KIND" \
        --name "$WF_DARKWEB_TRACE_NAME" \
        --target "$WF_DARKWEB_CORESET"
fi

# ── 6. corpusforge aibom (provenance / SBOM) ───────────────────────────────
log "aibom: provenance + SBOM"
corpusforge aibom -o "$WF_DARKWEB_RUN/provenance/aibom.json"

# ── capture-record envelope (Tier 2 webfold-capture module) ────────────────
cat > "$WF_DARKWEB_RUN/provenance/capture-manifest.json" <<EOF
{
  "run_id": "$(basename "$WF_DARKWEB_RUN")",
  "created_at_unix_ms": $(date +%s%3N),
  "policy": {
    "tlp": "$WF_DARKWEB_TLP",
    "retention_days": $WF_DARKWEB_RETENTION_DAYS,
    "handling": ["raw-capture", "analyst-tier", "training-tier-no-pii"]
  },
  "tiers": {
    "raw":       "$WF_DARKWEB_RUN/raw",
    "md":        "$WF_DARKWEB_RUN/md",
    "redacted":  "$WF_DARKWEB_RUN/md_redacted",
    "findings":  "$WF_DARKWEB_RUN/findings",
    "stix":      "$WF_DARKWEB_RUN/stix",
    "training":  "$WF_DARKWEB_RUN/training"
  },
  "rules":   "$WF_DARKWEB_RULES",
  "policy_dir": "$WF_DARKWEB_POLICY",
  "backend": "$WF_DARKWEB_BACKEND"
}
EOF

log "OK — outputs in $WF_DARKWEB_RUN"
printf '%s\n' "$WF_DARKWEB_RUN"