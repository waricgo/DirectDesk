import { describe, expect, it } from 'vitest';
import localesData from '../../../protocol/locales.json';
import { isRtlLanguage, resolveLanguage, SUPPORTED_LANGUAGES, t } from '../shared/i18n';

describe('20-Language i18n Dictionary', () => {
  it('contains exactly 20 supported languages with unique codes', () => {
    expect(SUPPORTED_LANGUAGES.length).toBe(20);
    const codes = new Set(SUPPORTED_LANGUAGES.map((l) => l.code));
    expect(codes.size).toBe(20);
  });

  it('has 100% key parity and non-empty translations across all 20 languages', () => {
    const enKeys = Object.keys(localesData.strings.en).sort();
    expect(enKeys.length).toBeGreaterThan(60);

    for (const meta of SUPPORTED_LANGUAGES) {
      const dict = (localesData.strings as Record<string, Record<string, string>>)[meta.code];
      expect(dict, `Missing dictionary for ${meta.code}`).toBeDefined();
      const keys = Object.keys(dict).sort();
      expect(keys, `Key mismatch in ${meta.code}`).toEqual(enKeys);
      for (const k of enKeys) {
        expect(dict[k].trim().length, `Empty value for ${meta.code}.${k}`).toBeGreaterThan(0);
      }
    }
  });

  it('interpolates variables and detects RTL correctly', () => {
    expect(t('ru', 'trustedDevicesCount', { count: 3 })).toBe('Доверенные устройства (3)');
    expect(t('en', 'trustedDevicesCount', { count: 3 })).toBe('Trusted devices (3)');
    expect(t('ja', 'keyFingerprint', { fp: 'ABCD1234' })).toContain('ABCD1234');
    expect(isRtlLanguage('ar')).toBe(true);
    expect(isRtlLanguage('ru')).toBe(false);
    expect(resolveLanguage('de')).toBe('de');
    expect(resolveLanguage('xx')).toBeTypeOf('string');
  });
});
