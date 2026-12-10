import { readFileSync } from "node:fs";
import { defineConfig } from "blume";

const tokens = readFileSync(new URL("./brand/tokens.css", import.meta.url), "utf8");
const gray = (step: number) => {
  const value = tokens.match(new RegExp(`--gray-${step}:\\s*(#[a-f0-9]{6})`, "i"))?.[1];
  if (!value) throw new Error(`Missing brand gray-${step}`);
  return value;
};

// PROPOSED hostname. The Cloudflare Pages custom hostname is attached after the
// owner rules; until then the *.pages.dev URL is the live one.
const SITE = (process.env.SITE_URL || "https://corpusforge.docs.webfold.ai").replace(/\/+$/, "");

export default defineConfig({
  title: "corpusforge",
  description:
    "Developer docs for corpusforge: the corpus-governance pipeline (extract, scan/redact, ontology, corpus, compile, audit) and its CLI.",
  deployment: { site: SITE, base: "/" },
  theme: { accent: { light: gray(900), dark: gray(50) }, radius: "none" },
  markdown: {
    code: {
      icons: false,
      theme: {
        light: { name: "webfold-light", colors: { "editor.foreground": gray(950), "editor.background": gray(0) }, tokenColors: [] },
        dark: { name: "webfold-dark", colors: { "editor.foreground": gray(50), "editor.background": gray(900) }, tokenColors: [] },
      },
    },
  },
  feedback: false,
  navigation: {
    tabs: [{ label: "Docs", path: "/" }],
    actions: [{ href: "https://webfold.ai", label: "webfold.ai" }],
  },
});
