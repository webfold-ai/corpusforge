# Sample post: a forum thread with a credential dump hint

> **Disclaimer:** All emails, handles, and credential-shaped strings below
> are **invented** per
> `webfold-bench/peer-lanes/CTI-LANE.md` §1 hard-boundary rules. Any
> password-shaped token is `FAKE_<UNLIKELY>_<INVALID>` by construction —
> never a real password.

Posted by user `throwaway_jane` on 2026-09-30 in the "leaks" sub-forum.

---

## Quote

> Sharing a small bundle of credentials for the leak's "demo". Throwaway
> addresses only.
>
> * `victim_one@example.com : FAKE_dGVzdF81MF8wMV82NA==`
> * `victim_two@example.org : FAKE_dGVzdF81MF8wMl83NQ==`
> * `thief@guerrillamail.com : FAKE_dGVzdF81MF8wMzhfMTAw`
>
> Disposable inbox only — never reuse. For demo: see pastebin
> https://example.invalid/leak/2026-09-30-demo

(All `FAKE_*` tokens are generated string-invalid base64 with
short uppercase prefixes that no real password system would emit.)

## Disclaimer

Synthetic fixture for `corpusforge/pipelines/darkweb.sh`.
No real emails, no real password material.

---

## What this fixture exercises

| Sangsec rule | Hits? |
|---|---|
| `crypto_*` | no |
| `email_*` (specifically `email_with_credential_hint`) | yes — three `addr : token` lines |
| `email_disposable_provider` | yes — `thief@guerrillamail.com` |
| `domain_high_risk_tld` | yes — `example.invalid` |
| `domain_punycode_idn` | no |
| `url_with_ip` | no |
| `hash_*` | no (passwords aren't hash-shaped) |
| `tarpit_*` | no |

The redaction step will replace every email with `[EMAIL]` and every
password-shaped token with `[SECRET]`. The semgrep redaction-correctness
gate (`sangsec/rules/darkweb/semgrep/darkweb-pii-redact.yml`) will scan
the redacted output and fire if any address-shaped span survived the
redact step — that's a hard fail.

The pipeline driver will produce a STIX bundle with three
`Indicator` objects (one per email) with
`pattern_type: "stix"` and `email-addr:value = '<addr>'` patterns,
plus a `URL` indicator for `https://example.invalid/leak/...`.