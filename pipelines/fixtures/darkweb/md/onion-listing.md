# Sample post: an onion-target listing

> **Disclaimer:** All onion addresses below are 56-character base32
> sequences that **cannot** correspond to any real `.onion` v3 service.
> They have the correct shape for the rule pack but use random base32
> characters; no operator anywhere is running a service at any of these
> addresses.

Posted by user `index_bot` on 2026-09-30 in the "directory" sub-forum.

---

## Quote

> Current "directory" of running onion services. All addresses are 56-char
> v3 (deprecated v2 left out).
>
> * Forum: `abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstuvwxyz4.onion`
> * Marketplace: `zyxwvutsrqponmlkjihgfedcba765432zyxwvutsrqponmlkjihgfedcba0.onion`
> * Paste: `m4nbvcxzlkjhgfdsapoiuytrewq123456m4nbvcxzlkjhgfdsapoiuytrewq.onion`
> * Phishing: `qqwweerrttyyuuiioopp11223344556677889900qqwweerrttyyuuiioopp.onion`
> * Search: `kkjjhhggffddssseerr334455667766533211kkjjhhggffddssseerr3344.onion`
>
> None of these are reachable from outside Tor.

(All onion addresses have valid v3 shape but no service is at any of
them. The full strings are 56-character base32 sequences; for fixture
purposes they're chosen so the regex hits.)

## Disclaimer

Synthetic fixture for `corpusforge/pipelines/darkweb.sh`.

---

## What this fixture exercises

| Sangsec rule | Hits? |
|---|---|
| `crypto_*` | no |
| `email_*` | no |
| `domain_*` | no (the `.onion` TLD is treated specially — see `onion_v3_address`) |
| `onion_v3_address` | **yes** — five 56-char-base32 + `.onion` addresses |
| `onion_v2_address_legacy` | no |
| `hash_*` | no |
| `tarpit_*` | no |

The redaction step will replace each onion address with `[ONION]`. The
STIX emitter produces five `Indicator` objects with
`domain-name:value = '<addr>.onion'`. The domain-ontologies projection
maps each to a `darkweb.onion_target` row (each one) plus an
`OnionPost` row for the listing page.

The pipeline driver will surface a `seed_list` row whose `seed-member`
links reference the five targets.