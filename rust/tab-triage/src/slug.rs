//! Instance-name slugs, made the same way as the extension makes them.

/// Instance-name slug, as the extension makes it (`extension/src/lib/slug.ts`):
/// lowercase, `[a-z0-9-]`, other runs become `-`, trimmed of `-`. Accented
/// Latin-1 letters lose their accent, as the extension's NFKD step does.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        let c = match c {
            'à'..='å' => 'a',
            'ç' => 'c',
            'è'..='ë' => 'e',
            'ì'..='ï' => 'i',
            'ñ' => 'n',
            'ò'..='ö' => 'o',
            'ù'..='ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        };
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
    }
}
