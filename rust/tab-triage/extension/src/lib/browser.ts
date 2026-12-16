// Which browser the extension runs in, as a label for listings. Sent in `hello`.

export interface BrowserHints {
  /** Whether `navigator.brave` exists. */
  brave: boolean;
  /** `navigator.userAgentData.brands`, when the browser has it. */
  brands: readonly { brand: string }[] | null | undefined;
}

/** Brand names that say more than "Chromium", most specific first. */
const KNOWN = ["Brave", "Microsoft Edge", "Opera", "Vivaldi", "Google Chrome"];

/** User-agent client hints add a made-up brand, e.g. "Not)A;Brand" or "Not_A Brand". */
const isGrease = (brand: string): boolean => /^not\s*a\s*brand$/i.test(brand.replace(/[^a-z]/gi, " ").trim());

export function detectBrowser(hints: BrowserHints): string | null {
  if (hints.brave) return "Brave";
  const brands = (hints.brands ?? []).map((b) => b.brand).filter((b) => typeof b === "string" && !isGrease(b));
  for (const known of KNOWN) if (brands.includes(known)) return known;
  const other = brands.find((b) => b !== "Chromium");
  if (other) return other;
  return brands.includes("Chromium") ? "Chromium" : null;
}
