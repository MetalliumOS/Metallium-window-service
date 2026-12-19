//! The recovery key as a person handles it (as Metallium-greeter's `greeter-core/src/recovery.rs` writes it: the greeter's recovery screen reads it back): 128 bits written as 26 base-32 characters (Crockford's alphabet: no I, L, O or U, and the look-alikes read as their
//! digits), shown in groups of four. Reading it back ignores case, dashes and spaces.
use alloc::string::String;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The key as written down: `ABCD-EFGH-...` (26 characters in groups of four, the last of two).
pub fn encode(key: &[u8; 16]) -> String {
    let mut out = String::new();
    let (mut acc, mut bits, mut n) = (0u32, 0u32, 0usize);
    let push = |c: u8, n: &mut usize, out: &mut String| {
        if *n > 0 && n.is_multiple_of(4) {
            out.push('-');
        }
        out.push(c as char);
        *n += 1;
    };
    for &b in key {
        acc = acc << 8 | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            push(ALPHABET[(acc >> bits & 31) as usize], &mut n, &mut out);
        }
    }
    if bits > 0 {
        push(ALPHABET[(acc << (5 - bits) & 31) as usize], &mut n, &mut out);
    }
    out
}
