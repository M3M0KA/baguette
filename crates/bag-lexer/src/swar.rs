//! Fast SWAR (`u64`-chunk) byte scanners, ASCII lookup tables, and keyword matcher.

use bag_token::TokenKind;

const REPEAT_01: u64 = 0x0101_0101_0101_0101;
const REPEAT_80: u64 = 0x8080_8080_8080_8080;

#[inline(always)]
const fn splat(b: u8) -> u64 {
    REPEAT_01 * (b as u64)
}

#[inline(always)]
fn has_zero_byte(v: u64) -> u64 {
    v.wrapping_sub(REPEAT_01) & !v & REPEAT_80
}

/// Counts consecutive ASCII space (`0x20`) bytes starting at `pos` using 8-byte SWAR chunks.
#[inline(always)]
pub fn scan_spaces(bytes: &[u8], mut pos: usize) -> usize {
    let start = pos;
    let space_mask = splat(b' ');
    while pos + 8 <= bytes.len() {
        let word = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let diff = word ^ space_mask;
        if diff != 0 {
            pos += (diff.trailing_zeros() >> 3) as usize;
            return pos - start;
        }
        pos += 8;
    }
    while pos < bytes.len() && bytes[pos] == b' ' {
        pos += 1;
    }
    pos - start
}

/// Scans ASCII identifier continuation bytes (`[a-zA-Z0-9_]`) starting at `pos` using LUT + SWAR.
///
/// Returns the new position (first byte not in `[a-zA-Z0-9_]`).
#[inline(always)]
pub fn scan_ascii_ident_tail(bytes: &[u8], mut pos: usize) -> usize {
    let len = bytes.len();
    // Fast LUT peel for 1-3 byte tails (keywords/short vars like `if`, `in`, `idx`, `f64`).
    if pos >= len || !is_ascii_ident_continue(bytes[pos]) {
        return pos;
    }
    pos += 1;
    if pos >= len || !is_ascii_ident_continue(bytes[pos]) {
        return pos;
    }
    pos += 1;
    if pos >= len || !is_ascii_ident_continue(bytes[pos]) {
        return pos;
    }
    pos += 1;

    while pos + 8 <= len {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let non_ascii = w & REPEAT_80;
        let w_ascii = w & 0x7F7F_7F7F_7F7F_7F7F;
        let lower = w_ascii | splat(0x20);
        let is_alpha =
            lower.wrapping_add(splat(0x80 - b'a')) & !lower.wrapping_add(splat(0x7F - b'z'));
        let is_digit =
            w_ascii.wrapping_add(splat(0x80 - b'0')) & !w_ascii.wrapping_add(splat(0x7F - b'9'));
        let is_under = lower.wrapping_add(REPEAT_01) & !(w_ascii << 2);
        let valid = (is_alpha | is_digit | is_under) & !non_ascii & REPEAT_80;
        let invalid = valid ^ REPEAT_80;
        if invalid != 0 {
            return pos + (invalid.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < len && is_ascii_ident_continue(bytes[pos]) {
        pos += 1;
    }
    pos
}

/// Scans decimal digits and underscores (`[0-9_]`) starting at `pos` using LUT + SWAR.
#[inline(always)]
pub fn scan_dec_digits_or_underscore(bytes: &[u8], mut pos: usize) -> usize {
    let len = bytes.len();
    if pos >= len || !(bytes[pos].is_ascii_digit() || bytes[pos] == b'_') {
        return pos;
    }
    pos += 1;
    if pos >= len || !(bytes[pos].is_ascii_digit() || bytes[pos] == b'_') {
        return pos;
    }
    pos += 1;

    while pos + 8 <= len {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let non_ascii = w & REPEAT_80;
        let w_ascii = w & 0x7F7F_7F7F_7F7F_7F7F;
        let is_digit =
            w_ascii.wrapping_add(splat(0x80 - b'0')) & !w_ascii.wrapping_add(splat(0x7F - b'9'));
        let u = w_ascii ^ splat(b'_');
        let is_under = !(u | u.wrapping_add(splat(0x7F)));
        let valid = (is_digit | is_under) & !non_ascii & REPEAT_80;
        let invalid = valid ^ REPEAT_80;
        if invalid != 0 {
            return pos + (invalid.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < len && (bytes[pos].is_ascii_digit() || bytes[pos] == b'_') {
        pos += 1;
    }
    pos
}

/// Finds the byte offset of the next `\n` or `\r` starting at `pos`, or `bytes.len()` at EOF.
#[inline(always)]
pub fn find_eol(bytes: &[u8], mut pos: usize) -> usize {
    let lf_mask = splat(b'\n');
    let cr_mask = splat(b'\r');
    while pos + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let hit = has_zero_byte(w ^ lf_mask) | has_zero_byte(w ^ cr_mask);
        if hit != 0 {
            return pos + (hit.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < bytes.len() && bytes[pos] != b'\n' && bytes[pos] != b'\r' {
        pos += 1;
    }
    pos
}

/// Finds the next byte matching `quote` (`b'"'` or `b'\''`), `b'\\'`, `b'\n'`, or `b'\r'`.
#[inline(always)]
pub fn find_string_stop(bytes: &[u8], mut pos: usize, quote: u8) -> usize {
    let q_mask = splat(quote);
    let bs_mask = splat(b'\\');
    let lf_mask = splat(b'\n');
    let cr_mask = splat(b'\r');
    while pos + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let hit = has_zero_byte(w ^ q_mask)
            | has_zero_byte(w ^ bs_mask)
            | has_zero_byte(w ^ lf_mask)
            | has_zero_byte(w ^ cr_mask);
        if hit != 0 {
            return pos + (hit.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == quote || b == b'\\' || b == b'\n' || b == b'\r' {
            return pos;
        }
        pos += 1;
    }
    pos
}

/// Finds the next byte matching `quote` or `b'\\'` (for multi-line triple-quoted strings).
#[inline(always)]
pub fn find_quote_or_backslash(bytes: &[u8], mut pos: usize, quote: u8) -> usize {
    let q_mask = splat(quote);
    let bs_mask = splat(b'\\');
    while pos + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let hit = has_zero_byte(w ^ q_mask) | has_zero_byte(w ^ bs_mask);
        if hit != 0 {
            return pos + (hit.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == quote || b == b'\\' {
            return pos;
        }
        pos += 1;
    }
    pos
}

/// Finds the next byte matching `quote` or `b'\n'` or `b'\r'` (for single-line raw strings).
#[inline(always)]
pub fn find_raw_string_stop(bytes: &[u8], mut pos: usize, quote: u8) -> usize {
    let q_mask = splat(quote);
    let lf_mask = splat(b'\n');
    let cr_mask = splat(b'\r');
    while pos + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let hit =
            has_zero_byte(w ^ q_mask) | has_zero_byte(w ^ lf_mask) | has_zero_byte(w ^ cr_mask);
        if hit != 0 {
            return pos + (hit.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == quote || b == b'\n' || b == b'\r' {
            return pos;
        }
        pos += 1;
    }
    pos
}

/// Finds the next byte matching `quote`, `b'\\'`, `b'{'`, `b'}'`, `b'\n'`, or `b'\r'` in f-strings.
#[inline(always)]
pub fn find_fstring_text_stop(bytes: &[u8], mut pos: usize, quote: u8, multiline: bool) -> usize {
    let q_mask = splat(quote);
    let bs_mask = splat(b'\\');
    let lb_mask = splat(b'{');
    let rb_mask = splat(b'}');
    let lf_mask = splat(b'\n');
    let cr_mask = splat(b'\r');
    while pos + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let mut hit = has_zero_byte(w ^ q_mask)
            | has_zero_byte(w ^ bs_mask)
            | has_zero_byte(w ^ lb_mask)
            | has_zero_byte(w ^ rb_mask);
        if !multiline {
            hit |= has_zero_byte(w ^ lf_mask) | has_zero_byte(w ^ cr_mask);
        }
        if hit != 0 {
            return pos + (hit.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == quote || b == b'\\' || b == b'{' || b == b'}' {
            return pos;
        }
        if !multiline && (b == b'\n' || b == b'\r') {
            return pos;
        }
        pos += 1;
    }
    pos
}

/// Finds the next byte matching `quote` alone (for multi-line raw triple-quoted strings).
#[inline(always)]
pub fn find_byte(bytes: &[u8], mut pos: usize, needle: u8) -> usize {
    let mask = splat(needle);
    while pos + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[pos..pos + 8].try_into().unwrap());
        let hit = has_zero_byte(w ^ mask);
        if hit != 0 {
            return pos + (hit.trailing_zeros() >> 3) as usize;
        }
        pos += 8;
    }
    while pos < bytes.len() && bytes[pos] != needle {
        pos += 1;
    }
    pos
}

const ASCII_IDENT_CONT_LUT: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0usize;
    while i < 256 {
        let b = i as u8;
        table[i] = matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_');
        i += 1;
    }
    table
};

/// Returns `true` if `b` is an ASCII identifier continuation byte (`[a-zA-Z0-9_]`).
#[inline(always)]
pub const fn is_ascii_ident_continue(b: u8) -> bool {
    ASCII_IDENT_CONT_LUT[b as usize]
}

#[derive(Copy, Clone)]
struct KwEntry {
    word_u64: u64,
    word: [u8; 8],
    len: u8,
    kind: TokenKind,
}

const EMPTY_KW: KwEntry = KwEntry {
    word_u64: 0,
    word: [0; 8],
    len: 0,
    kind: TokenKind::Unknown,
};

#[inline(always)]
const fn kw_hash(b0: u8, b1: u8, blast: u8, len: usize) -> usize {
    ((b0 as usize).wrapping_mul(3)
        ^ (blast as usize).wrapping_mul(21)
        ^ (b1 as usize).wrapping_mul(87)
        ^ len)
        & 127
}

const KW_TABLE: [KwEntry; 128] = {
    let mut table = [EMPTY_KW; 128];
    let entries: [(&[u8], TokenKind); 43] = [
        (b"def", TokenKind::KwDef),
        (b"struct", TokenKind::KwStruct),
        (b"enum", TokenKind::KwEnum),
        (b"protocol", TokenKind::KwProtocol),
        (b"impl", TokenKind::KwImpl),
        (b"type", TokenKind::KwType),
        (b"const", TokenKind::KwConst),
        (b"pub", TokenKind::KwPub),
        (b"import", TokenKind::KwImport),
        (b"from", TokenKind::KwFrom),
        (b"as", TokenKind::KwAs),
        (b"if", TokenKind::KwIf),
        (b"elif", TokenKind::KwElif),
        (b"else", TokenKind::KwElse),
        (b"while", TokenKind::KwWhile),
        (b"for", TokenKind::KwFor),
        (b"in", TokenKind::KwIn),
        (b"match", TokenKind::KwMatch),
        (b"break", TokenKind::KwBreak),
        (b"continue", TokenKind::KwContinue),
        (b"return", TokenKind::KwReturn),
        (b"pass", TokenKind::KwPass),
        (b"raises", TokenKind::KwRaises),
        (b"raise", TokenKind::KwRaise),
        (b"try", TokenKind::KwTry),
        (b"except", TokenKind::KwExcept),
        (b"finally", TokenKind::KwFinally),
        (b"with", TokenKind::KwWith),
        (b"spawn", TokenKind::KwSpawn),
        (b"unsafe", TokenKind::KwUnsafe),
        (b"rust", TokenKind::KwRust),
        (b"and", TokenKind::KwAnd),
        (b"or", TokenKind::KwOr),
        (b"not", TokenKind::KwNot),
        (b"is", TokenKind::KwIs),
        (b"true", TokenKind::KwTrue),
        (b"false", TokenKind::KwFalse),
        (b"None", TokenKind::KwNone),
        (b"self", TokenKind::KwSelf),
        (b"Self", TokenKind::KwSelfType),
        (b"let", TokenKind::KwLet),
        (b"async", TokenKind::KwAsync),
        (b"await", TokenKind::KwAwait),
    ];
    let mut i = 0;
    while i < entries.len() {
        let (s, kind) = entries[i];
        let len = s.len();
        let idx = kw_hash(s[0], s[1], s[len - 1], len);
        assert!(table[idx].len == 0, "keyword hash collision");
        let mut word = [0u8; 8];
        let mut j = 0;
        while j < len {
            word[j] = s[j];
            j += 1;
        }
        table[idx] = KwEntry {
            word_u64: u64::from_le_bytes(word),
            word,
            len: len as u8,
            kind,
        };
        i += 1;
    }
    table
};

/// Fast byte-slice keyword lookup matching [`TokenKind::lookup_keyword`] 1-to-1.
#[inline(always)]
pub fn lookup_keyword_bytes(ident: &[u8]) -> Option<TokenKind> {
    let len = ident.len();
    if !(2..=8).contains(&len) {
        return None;
    }
    let idx = kw_hash(ident[0], ident[1], ident[len - 1], len);
    let entry = &KW_TABLE[idx];
    if entry.len as usize == len && &entry.word[..len] == ident {
        Some(entry.kind)
    } else {
        None
    }
}

/// Branchless-compare `u64` keyword lookup when `bytes` has at least 8 bytes from `start`.
#[inline(always)]
pub fn lookup_keyword_fast(bytes: &[u8], start: usize, end: usize) -> Option<TokenKind> {
    let len = end - start;
    if !(2..=8).contains(&len) {
        return None;
    }
    if start + 8 <= bytes.len() {
        let raw = u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap());
        let mask = u64::MAX >> ((8 - len) << 3);
        let masked = raw & mask;
        let idx = kw_hash(bytes[start], bytes[start + 1], bytes[end - 1], len);
        let entry = &KW_TABLE[idx];
        if entry.word_u64 == masked && entry.len as usize == len {
            Some(entry.kind)
        } else {
            None
        }
    } else {
        lookup_keyword_bytes(&bytes[start..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swar_ident_matches_scalar_on_all_bytes_and_offsets() {
        let mut buf = Vec::with_capacity(300);
        for offset in 0..16 {
            buf.clear();
            buf.extend(std::iter::repeat_n(b'a', offset));
            for b in 0u8..=255 {
                let mut sample = buf.clone();
                sample.push(b);
                sample.extend_from_slice(b"tail_1234567890");
                let got = scan_ascii_ident_tail(&sample, 0);
                let expected = sample
                    .iter()
                    .position(|&c| !matches!(c, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_'))
                    .unwrap_or(sample.len());
                assert_eq!(got, expected, "mismatch at offset={offset} byte={b:#x}");
            }
        }
    }

    #[test]
    fn swar_digits_matches_scalar_on_all_bytes() {
        for offset in 0..12 {
            for b in 0u8..=255 {
                let mut sample = vec![b'7'; offset];
                sample.push(b);
                sample.extend_from_slice(b"999999999");
                let got = scan_dec_digits_or_underscore(&sample, 0);
                let expected = sample
                    .iter()
                    .position(|&c| !(c.is_ascii_digit() || c == b'_'))
                    .unwrap_or(sample.len());
                assert_eq!(got, expected, "mismatch at offset={offset} byte={b:#x}");
            }
        }
    }

    #[test]
    fn swar_spaces_and_find_eol_exact() {
        for n in 0..32 {
            let mut s = vec![b' '; n];
            s.extend_from_slice(b"hello\r\nworld");
            assert_eq!(scan_spaces(&s, 0), n);
            assert_eq!(find_eol(&s, 0), n + 5);
        }
        let no_eol = b"0123456789abcdef";
        assert_eq!(find_eol(no_eol, 0), no_eol.len());
    }

    #[test]
    fn keyword_lookup_matches_bag_token_1_to_1() {
        let all_keywords = [
            "def", "struct", "enum", "protocol", "impl", "type", "const", "pub", "import", "from",
            "as", "if", "elif", "else", "while", "for", "in", "match", "break", "continue",
            "return", "pass", "raises", "raise", "try", "except", "finally", "with", "spawn",
            "unsafe", "rust", "and", "or", "not", "is", "true", "false", "None", "self", "Self",
            "let", "async", "await",
        ];
        for kw in all_keywords {
            assert_eq!(
                lookup_keyword_bytes(kw.as_bytes()),
                TokenKind::lookup_keyword(kw),
                "mismatch for {kw}"
            );
        }
        for non_kw in [
            "",
            "a",
            "box",
            "shared",
            "int",
            "str",
            "self_",
            "NONE",
            "True",
            "False",
            "match_",
            "protocol2",
            "deff",
        ] {
            assert_eq!(
                lookup_keyword_bytes(non_kw.as_bytes()),
                TokenKind::lookup_keyword(non_kw),
                "mismatch for {non_kw}"
            );
        }
    }
}
