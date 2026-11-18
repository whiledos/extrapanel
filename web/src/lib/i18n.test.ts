import { describe, expect, it } from "vitest";
import { dictionaries, translate } from "./i18n";

describe("i18n", () => {
  it("has the same keys in every language and no empty strings", () => {
    const en = Object.keys(dictionaries.en).sort();
    expect(Object.keys(dictionaries.ru).sort()).toEqual(en);
    for (const [locale, dict] of Object.entries(dictionaries)) {
      for (const [key, value] of Object.entries(dict)) {
        expect(value.trim(), `${locale}:${key}`).not.toBe("");
      }
    }
  });

  it("keeps placeholders in sync between languages", () => {
    const vars = (s: string) => (s.match(/\{\w+\}/g) ?? []).sort().join(",");
    for (const key of Object.keys(dictionaries.en) as (keyof typeof dictionaries.en)[]) {
      expect(vars(dictionaries.ru[key]), key).toBe(vars(dictionaries.en[key]));
    }
  });

  it("interpolates variables", () => {
    expect(translate("en", "dash.cores", { n: 8 })).toBe("8 cores");
    expect(translate("ru", "dash.cores", { n: 8 })).toBe("8 ядер");
  });
});
