import localesData from '../../../protocol/locales.json';

export interface LanguageMeta {
  code: string;
  nativeName: string;
  rtl: boolean;
}

export const SUPPORTED_LANGUAGES: readonly LanguageMeta[] = localesData.languages;
export type LanguageCode = (typeof localesData.languages)[number]['code'];
export type TranslationKey = keyof typeof localesData.strings.en;

const STRINGS_MAP: Record<string, Record<string, string>> = localesData.strings;
const LANG_SET = new Set(SUPPORTED_LANGUAGES.map((l) => l.code));

export function resolveLanguage(saved?: string | null): string {
  if (saved && LANG_SET.has(saved)) return saved;
  const nav =
    typeof navigator !== 'undefined' && navigator.language
      ? navigator.language.toLowerCase().split('-')[0]
      : 'en';
  if (LANG_SET.has(nav)) return nav;
  return 'en';
}

export function isRtlLanguage(code: string): boolean {
  return SUPPORTED_LANGUAGES.find((l) => l.code === code)?.rtl ?? false;
}

export function t(
  lang: string,
  key: TranslationKey,
  vars?: Record<string, string | number>,
): string {
  const dict = STRINGS_MAP[lang] ?? STRINGS_MAP.en;
  let text = dict[key] ?? STRINGS_MAP.en[key] ?? String(key);
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      text = text.replaceAll(`{${k}}`, String(v));
    }
  }
  return text;
}
