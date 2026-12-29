# Regional corporate inventory queue
Rebuild the private corporate ABR extract snapshot to include the indexed main business state/postcode. Individual ABR types stay excluded. The Tasmania priority cohort is based on current ABR main business location, not domain TLD, IP address or city guesses. For Greater Melbourne and Greater Sydney supply an approved, unambiguous postcode-to-metro CSV (state,postcode,region) from an authorized ASGS correspondence. Overlapping or unknown metro codes remain state-level. Optional licensed per-organisation industry assignments use a CSV of abn,division (ANZSIC A–S),evidence_ref. Conflicting assignments and missing evidence remain unknown; do not attribute regional aggregate ABS industry statistics to an individual organisation.

Run against a local private snapshot with umask 077:
```sh
umask 077
python3 priority.py --db /private/au.db --cohort Tasmania --limit 50000 > /private/tas-queue.ndjson
python3 priority.py --db /private/au.db --metro /private/approved-postcodes.csv --industry /private/approved-industry.csv --cohort 'Greater Melbourne' > /private/melb-queue.ndjson
```
Only queue internal audit or corpus-resolution jobs, never contact people. Each row includes registry snapshot and explicit partial flag, location provenance, optional sector evidence and an observed ABN mention indicator. This does not verify ownership, create prospects, or write a CRM. Registered business locations and classifications remain private. Existing SQLite pilots must be rebuilt to capture location. ABR source fields: https://data.gov.au/data/dataset/5bd7fcab-e315-42cb-8daf-50b7efc2027e/resource/3b975e4f-af2f-4de7-a20e-6dcb3f67805c/download/ABNLookupBulkExtractReadme.pdf
