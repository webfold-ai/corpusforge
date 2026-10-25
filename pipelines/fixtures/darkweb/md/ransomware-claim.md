# Sample post: a ransomware victim claim

> **Disclaimer:** All victim names, domains, and timestamps below are
> **invented** under `example.*` per
> `webfold-bench/peer-lanes/CTI-LANE.md` §1 hard-boundary rules. The
> structure mimics a leak-portal "victim listing" post, but every name
> is invented.

Posted on 2026-09-30 by actor `locker_v_v1` on the example leak portal.

---

## Quote

> We have exfiltrated and encrypted the data of **ExampleCorp, Inc.**
> (`example.com`, sector: healthcare-adjacent).
>
> All files: 12.4 TB claimed encrypted.
> Stolen data: customer PII, financial records, internal documentation.
> Public release deadline: 14 days from today.
>
> Contact for negotiation: `negotiate@example.onion`
> (Tor-only, PGP key fingerprint in the on-site claim card).
>
> If you are ExampleCorp: you have 14 days to engage. After that, your
> data is published in full.

(All names invented. The structure mirrors a leak-portal post. No real
victim is named.)

## Disclaimer

Synthetic fixture for `corpusforge/pipelines/darkweb.sh`.

---

## What this fixture exercises

| Sangsec rule | Hits? |
|---|---|
| `crypto_*` | no |
| `email_*` | no (no email-shaped address; the contact is `*.onion`) |
| `domain_*` | yes — `example.com` (clearnet, valid shape) |
| `onion_v3_address` | **no** — the post says `example.onion` without a real 56-char stem, so it will not match the regex (this is intentional — the post is `unverified` until corroborated) |
| `hash_*` | no |
| `tarpit_*` | no |
| `darkweb-ransomware-claim-v1` (Sigma) | yes — keywords `ransomware`, `encrypted`, `exfiltrated`, `stolen data` |
| `darkweb-credential-dump-v1` (Sigma) | no |
| `darkweb-leaked-pii-v1` (Sigma) | **maybe** — the phrase "customer PII" is one of the bulk-PII keywords; the Sigma rule requires 3 occurrences so a single occurrence will not fire |

The pipeline will surface the claim as a `darkweb.claim` row in the
`domain-ontologies::darkweb` catalogue (with
`corroboration_state: "unverified"`), and a STIX `Indicator` for the
clearnet domain `example.com`. The `claim_type` is set to
`ransomware.victim`.

CTI-1 (leak-site extraction) treats the IOC set as a delta against the
previous cycle's IOC set, not as a verdict on whether ExampleCorp was
actually breached.