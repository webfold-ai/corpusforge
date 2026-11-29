# corpusforge/pipelines

End-to-end orchestration scripts that wire named binaries into a complete
data-lifecycle flow. Each pipeline:

- is a single shell script — `pipeline.sh` (no Python glue, no DAG engine)
- calls only named binaries (`webfold`, `sangsec-scan`, `corpusforge`)
- requires `sangsec-scan` and its rule pack, which are not part of this repository and not currently public, so this pipeline cannot be run by an outsider yet
- fails loud at the first gate; no silent tier skipping
- writes a capture-manifest.json with TLP marking, retention, and tier paths

| Script             | Tiers                                                                                          |
|--------------------|------------------------------------------------------------------------------------------------|
| `darkweb.sh`       | Webfold(Tor) → corpusforge scan (gate) → sangsec-scan (IOC) → corpusforge redact → adapt → aibom |

## Quick start

```sh
cd corpusforge/pipelines
set -a; source darkweb.example.envrc; set +a
./darkweb.sh
```

The script creates a timestamped run directory under `$WF_DARKWEB_OUT`
containing `raw/`, `md/`, `md_redacted/`, `findings/`, `stix/`, `training/`,
`provenance/`, and exits 0 on full success, 2 on any tier-trip.

## Layered policy enforcement

Each tier boundary is its own gate:

| Boundary                          | Gate                                    | Failure exit |
|-----------------------------------|-----------------------------------------|--------------|
| raw → analyst (md)                 | `corpusforge scan` (PII/secret)         | 2            |
| analyst → training (md_redacted)  | `corpusforge redact` (span replacement) | implicit (non-zero write count) |
| IoC extraction                    | `sangsec-scan --rules $WF_DARKWEB_RULES` | JSONL emit only |
| STIX 2.1 export                   | `sangsec-scan --stix`                   | JSON emit only |
| Auto-trace → witness rows         | `corpusforge adapt`                     | JSONL emit only |

`corpusforge redact` never fails with exit 2 — its span-replacement is a
positive operation. But the `semgrep` rule pack
`sangsec/rules/darkweb/semgrep/darkweb-pii-redact.yml` will fire if a
sangsec span survives the redact step, which the runbook treats as a
hard fail.

## Adding a new pipeline

Copy `darkweb.sh` to `yourname.sh`, edit the tier calls, keep the env
contract (RUN_DIR, TLP, RETENTION), add an `yourname.example.envrc`.