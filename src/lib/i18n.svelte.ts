// UI Localization (English)
export type Language = "en";

const EN: Record<string, string> = {};

class LanguageStore {
  readonly current: Language = "en";

  set(_language: Language) {
    // English is the only supported language
  }

  get locale(): string {
    return "en-US";
  }
}

export const lang = new LanguageStore();
if (typeof document !== "undefined") document.documentElement.lang = "en";

export function t(key: string, params?: Record<string, string | number>): string {
  const text = EN[key] ?? key;
  if (!params) return text;
  return text.replace(/\{(\w+)\}/g, (match, name) =>
    name in params ? String(params[name]) : match,
  );
}
