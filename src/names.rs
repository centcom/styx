use std::cmp::Ordering;

pub fn is_valid_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    ok(first) && bytes.all(|b| ok(b) || b == b'.')
}

// .net StringComparer.Ordinal compares utf-16 code units
pub fn ordinal_cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.cmp(b);
    }
    a.encode_utf16().cmp(b.encode_utf16())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_valid_name("1.0.0"));
        assert!(is_valid_name("abc-DEF_1.zip"));
        assert!(is_valid_name("SS14.Server_linux-x64.zip"));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name(".hidden"));
        assert!(!is_valid_name(".."));
        assert!(!is_valid_name("../x"));
        assert!(!is_valid_name("a/b"));
        assert!(!is_valid_name("a b"));
    }

    #[test]
    fn ordinal() {
        assert_eq!(ordinal_cmp("B", "a"), Ordering::Less);
        assert_eq!(ordinal_cmp("\u{FFFD}", "\u{1F600}"), Ordering::Greater);
    }
}
