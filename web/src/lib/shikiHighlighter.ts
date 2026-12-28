import {
  bundledLanguages,
  createHighlighter,
  createJavaScriptRegexEngine,
  type BundledLanguage,
  type Highlighter,
} from "shiki";

const LIGHT_THEME = "vitesse-light" as const;
const DARK_THEME = "vitesse-dark" as const;

const LANG_ALIASES: Record<string, string> = {
  js: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  ts: "typescript",
  mts: "typescript",
  cts: "typescript",
  py: "python",
  rb: "ruby",
  rs: "rust",
  sh: "bash",
  shell: "bash",
  zsh: "bash",
  yml: "yaml",
  "c++": "cpp",
  cc: "cpp",
  cxx: "cpp",
  h: "c",
  hpp: "cpp",
  cs: "csharp",
  "c#": "csharp",
  md: "markdown",
  dockerfile: "docker",
  kt: "kotlin",
  objc: "objective-c",
  "objective-c": "objective-c",
  ps1: "powershell",
  pwsh: "powershell",
  x86asm: "asm",
  nasm: "asm",
  s: "asm",
};

const PLAIN_LANGS = new Set(["", "text", "txt", "plain", "plaintext", "code"]);

let highlighterInstance: Highlighter | null = null;
let highlighterPromise: Promise<Highlighter> | null = null;
const loadingLangs = new Map<string, Promise<void>>();
const htmlCache = new Map<string, string>();
const MAX_CACHE_ENTRIES = 200;

export function resolveShikiLanguage(rawLang: string): BundledLanguage | null {
  const normalized = rawLang.trim().toLowerCase();
  if (PLAIN_LANGS.has(normalized)) return null;
  const mapped = LANG_ALIASES[normalized] ?? normalized;
  if (mapped in bundledLanguages) {
    return mapped as BundledLanguage;
  }
  return null;
}

function getCacheKey(lang: string, code: string): string {
  return `${lang}\0${code}`;
}

function setCachedHtml(key: string, html: string): void {
  if (htmlCache.size >= MAX_CACHE_ENTRIES) {
    const oldest = htmlCache.keys().next().value;
    if (oldest !== undefined) htmlCache.delete(oldest);
  }
  htmlCache.set(key, html);
}

function renderWithHighlighter(
  hl: Highlighter,
  code: string,
  lang: BundledLanguage,
): string {
  const key = getCacheKey(lang, code);
  const cached = htmlCache.get(key);
  if (cached !== undefined) return cached;

  const html = hl.codeToHtml(code, {
    lang,
    themes: {
      light: LIGHT_THEME,
      dark: DARK_THEME,
    },
    defaultColor: "light",
  });
  setCachedHtml(key, html);
  return html;
}

async function getHighlighter(): Promise<Highlighter> {
  if (highlighterInstance) return highlighterInstance;
  if (!highlighterPromise) {
    highlighterPromise = createHighlighter({
      themes: [LIGHT_THEME, DARK_THEME],
      langs: [],
      engine: createJavaScriptRegexEngine({ forgiving: true }),
    }).then((hl) => {
      highlighterInstance = hl;
      return hl;
    });
  }
  return highlighterPromise;
}

/**
 * Synchronous fast path: returns highlighted HTML immediately if the highlighter
 * and target language are already loaded in memory (zero flicker during streaming).
 */
export function highlightCodeSync(code: string, rawLang: string): string | null {
  const lang = resolveShikiLanguage(rawLang);
  if (!lang || !code) return null;

  const key = getCacheKey(lang, code);
  const cached = htmlCache.get(key);
  if (cached !== undefined) return cached;

  if (!highlighterInstance) return null;
  if (!highlighterInstance.getLoadedLanguages().includes(lang)) return null;

  try {
    return renderWithHighlighter(highlighterInstance, code, lang);
  } catch {
    return null;
  }
}

/**
 * Asynchronous path: lazily initializes Shiki and loads the requested language grammar
 * on demand, deduplicating concurrent loads for the same language.
 */
export async function highlightCodeAsync(
  code: string,
  rawLang: string,
): Promise<string | null> {
  const lang = resolveShikiLanguage(rawLang);
  if (!lang || !code) return null;

  const syncHtml = highlightCodeSync(code, rawLang);
  if (syncHtml !== null) return syncHtml;

  try {
    const hl = await getHighlighter();
    if (!hl.getLoadedLanguages().includes(lang)) {
      let pending = loadingLangs.get(lang);
      if (!pending) {
        pending = hl.loadLanguage(lang).finally(() => {
          loadingLangs.delete(lang);
        });
        loadingLangs.set(lang, pending);
      }
      await pending;
    }
    return renderWithHighlighter(hl, code, lang);
  } catch {
    return null;
  }
}
