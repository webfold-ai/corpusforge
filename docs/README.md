# corpusforge developer docs

The Blume site for corpusforge's developer documentation, deployed as its own
Cloudflare Pages project from this directory.

## Layout

- `blume.config.ts` - the site. Content lives in `docs/` because Blume's content
  directory is `docs` relative to the project root and this directory is the
  Pages root.
- `docs/` - the pages, as `.mdx`, with a `meta.ts` per group.
- `brand/tokens.css` - a copy of `brand/tokens.css` from
  `webfold-ai/webfold-website` (the Webfold design tokens). The source of truth
  is that repository; this copy is read at build time for the accent colour.
- `checks/` - the llms.txt index, Markdown table and rendered-contract checks,
  adapted from the website's `docs-site/checks/`. `site.mjs` holds this site's
  origin; corpusforge has no OpenAPI contract, so that check is off.
- `wrangler.toml` - `pages_build_output_dir = "./dist"`.

## Build

Requires Node 22 or newer.

```sh
bun install --frozen-lockfile
bun run build          # blume build && node checks/run.mjs
bun run test           # node --test checks/*.test.mjs
```

## Deployment

Cloudflare Pages, root directory `docs`, production branch `main`:

| Setting | Value |
|---|---|
| Build command | `bun install --frozen-lockfile && bun run build` |
| Build output directory | `dist` |
| Root directory | `docs` |

The custom hostname is **PROPOSED**: `corpusforge.docs.webfold.ai`. The
Cloudflare Pages custom hostname is attached after the owner rules; until then
the `*.pages.dev` URL is the live one. Every page links back to
[webfold.ai](https://webfold.ai).

## Rendering check

`checks/render.mjs` serves the built export in Chromium and asserts the index
and one deep page render with a heading, body text and computed styles. It needs
Playwright and a browser, so it is not part of the Pages build:

```sh
bun add -d playwright
python3 -m http.server 4173 --directory dist &
node checks/render.mjs
```
