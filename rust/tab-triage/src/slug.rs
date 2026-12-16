//! Instance-name slugs, made the same way as the extension makes them.

use unicode_normalization::UnicodeNormalization;

/// Instance-name slug, as the extension makes it (`extension/src/lib/slug.ts`):
/// lowercase, then compatibility-decomposed (NFKD) with the combining accents
/// dropped, so `é` becomes `e` and a full-width `Ｗ` becomes `w`; what is then
/// not `[a-z0-9]` becomes `-`, runs of `-` collapse and the ends are trimmed.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().nfkd() {
        if ('\u{0300}'..='\u{036f}').contains(&c) {
            continue;
        }
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_match_the_extension() {
        // Same cases as the extension's slug tests.
        assert_eq!(slugify("Work"), "work");
        assert_eq!(slugify("Person 1"), "person-1");
        assert_eq!(slugify("  Work / Personal!! "), "work-personal");
        assert_eq!(slugify("Café Été"), "cafe-ete");
        assert_eq!(slugify("a--b"), "a-b");
        assert_eq!(slugify("***"), "");
        // Beyond Latin-1: the two sides must still agree, or the daemon's
        // unique-name check compares a different slug than the extension stores.
        assert_eq!(slugify("Łódź"), "odz");
        assert_eq!(slugify("Čeština"), "cestina");
        assert_eq!(slugify("Ｗork"), "work");
        // Lowercasing comes before the decomposition, as in the extension:
        // `№` decomposes to `No`, whose capital is then not a slug letter.
        assert_eq!(slugify("ﬁle №5"), "file-o5");
        assert_eq!(slugify("İstanbul"), "istanbul");
        assert_eq!(slugify("日本語"), "");
    }
}
