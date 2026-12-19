use std::fs::File;
use std::io::Read;
use std::path::Path;

use vstd::prelude::*;

use crate::error::DocError;

/// Default maximum byte size allowed when loading untrusted JSON documents (4 MiB).
pub const DEFAULT_MAX_JSON_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum JSON container (`{` / `[`) nesting depth allowed before decoding.
pub const DEFAULT_MAX_JSON_DEPTH: usize = 64;

/// Pre-decode resource bounds enforced before parsing untrusted JSON files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseLimits {
    pub max_bytes: usize,
    pub max_depth: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_JSON_BYTES,
            max_depth: DEFAULT_MAX_JSON_DEPTH,
        }
    }
}

verus! {

/// One byte of the JSON depth scanner state: whether the scanner is inside a string literal,
/// whether the previous byte was an unescaped backslash, the current container depth, and
/// whether any prefix so far exceeded `max_depth`.
pub open spec fn scan_step(
    in_string: bool,
    escaped: bool,
    depth: nat,
    exceeded: bool,
    byte: u8,
    max_depth: nat,
) -> (bool, bool, nat, bool) {
    if in_string {
        if escaped {
            (true, false, depth, exceeded)
        } else if byte == b'\\' {
            (true, true, depth, exceeded)
        } else if byte == b'"' {
            (false, false, depth, exceeded)
        } else {
            (true, false, depth, exceeded)
        }
    } else if byte == b'"' {
        (true, false, depth, exceeded)
    } else if byte == b'{' || byte == b'[' {
        let next_depth: nat = if depth + 1 > (usize::MAX as nat) {
            usize::MAX as nat
        } else {
            depth + 1
        };
        (false, false, next_depth, exceeded || next_depth > max_depth)
    } else if byte == b'}' || byte == b']' {
        let next_depth: nat = if depth > 0 { (depth - 1) as nat } else { 0 };
        (false, false, next_depth, exceeded)
    } else {
        (false, false, depth, exceeded)
    }
}

/// Scanner state after processing the first `upto` bytes of `bytes`.
pub open spec fn scan_state(
    bytes: Seq<u8>,
    upto: nat,
    max_depth: nat,
) -> (bool, bool, nat, bool)
    decreases upto,
{
    if upto == 0 || upto > bytes.len() {
        (false, false, 0, false)
    } else {
        let (in_string, escaped, depth, exceeded) =
            scan_state(bytes, (upto - 1) as nat, max_depth);
        let byte = if upto - 1 < bytes.len() {
            bytes[(upto - 1) as int]
        } else {
            0u8
        };
        scan_step(in_string, escaped, depth, exceeded, byte, max_depth)
    }
}

/// The scanner state in string after processing `upto` bytes.
pub open spec fn scan_in_string(bytes: Seq<u8>, upto: nat, max_depth: nat) -> bool {
    scan_state(bytes, upto, max_depth).0
}

/// The scanner state in escape mode after processing `upto` bytes.
pub open spec fn scan_escaped(bytes: Seq<u8>, upto: nat, max_depth: nat) -> bool {
    scan_state(bytes, upto, max_depth).1
}

/// The scanner container depth after processing `upto` bytes.
pub open spec fn scan_depth(bytes: Seq<u8>, upto: nat, max_depth: nat) -> nat {
    scan_state(bytes, upto, max_depth).2
}

/// Whether any prefix of `bytes` reached container depth greater than `max_depth`
/// outside a JSON string literal.
pub open spec fn json_depth_exceeded(bytes: Seq<u8>, max_depth: nat) -> bool {
    scan_state(bytes, bytes.len(), max_depth).3
}

/// The scanner never leaves escape mode true outside a string, and an already exceeded
/// scan stays exceeded on every later byte.
pub proof fn lemma_scan_step_exceeded_sticky(
    in_string: bool,
    escaped: bool,
    depth: nat,
    exceeded: bool,
    byte: u8,
    max_depth: nat,
)
    ensures
        exceeded ==> scan_step(in_string, escaped, depth, exceeded, byte, max_depth).3,
{
}

/// Once the scan of a prefix has exceeded `max_depth`, every longer prefix has too.
pub proof fn lemma_scan_state_exceeded_monotone(
    bytes: Seq<u8>,
    max_depth: nat,
    from: nat,
    to: nat,
)
    requires
        from <= to <= bytes.len(),
        scan_state(bytes, from, max_depth).3,
    ensures
        scan_state(bytes, to, max_depth).3,
    decreases to - from,
{
    if from == to {
    } else {
        lemma_scan_state_exceeded_monotone(bytes, max_depth, from, (to - 1) as nat);
        let prev = scan_state(bytes, (to - 1) as nat, max_depth);
        let byte = if to - 1 < bytes.len() { bytes[(to - 1) as int] } else { 0u8 };
        lemma_scan_step_exceeded_sticky(
            prev.0,
            prev.1,
            prev.2,
            prev.3,
            byte,
            max_depth,
        );
        assert(scan_state(bytes, to, max_depth).3);
    }
}

/// Pure non-recursive byte scanner enforcing JSON container nesting depth without panics.
pub fn check_json_depth(bytes: &[u8], max_depth: usize) -> (ok: bool)
    ensures
        // A true result means no prefix outside a JSON string exceeded the depth limit.
        ok == !json_depth_exceeded(bytes@, max_depth as nat),
{
    let mut in_string = false;
    let mut escaped = false;
    let mut depth: usize = 0;
    let mut i: usize = 0;

    while i < bytes.len()
        invariant
            0 <= i <= bytes@.len(),
            in_string == scan_in_string(bytes@, i as nat, max_depth as nat),
            escaped == scan_escaped(bytes@, i as nat, max_depth as nat),
            depth as nat == scan_depth(bytes@, i as nat, max_depth as nat),
            in_string || !escaped,
            !scan_state(bytes@, i as nat, max_depth as nat).3,
        decreases bytes.len() - i,
    {
        if let Some(&byte) = bytes.get(i) {
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
            } else if byte == b'"' {
                in_string = true;
            } else if byte == b'{' || byte == b'[' {
                depth = depth.saturating_add(1);
                if depth > max_depth {
                    proof {
                        let prev = scan_state(bytes@, i as nat, max_depth as nat);
                        assert(scan_state(bytes@, (i + 1) as nat, max_depth as nat)
                            == scan_step(prev.0, prev.1, prev.2, prev.3, byte, max_depth as nat));
                        lemma_scan_state_exceeded_monotone(
                            bytes@,
                            max_depth as nat,
                            (i + 1) as nat,
                            bytes@.len(),
                        );
                    }
                    return false;
                }
            } else if byte == b'}' || byte == b']' {
                depth = depth.saturating_sub(1);
            }

            proof {
                let prev = scan_state(bytes@, i as nat, max_depth as nat);
                assert(scan_state(bytes@, (i + 1) as nat, max_depth as nat)
                    == scan_step(prev.0, prev.1, prev.2, prev.3, byte, max_depth as nat));
            }
        }
        i += 1;
    }

    proof {
        assert(i as nat == bytes@.len());
    }
    true
}

} // verus!

/// Validates JSON container (`{` / `[`) nesting depth in a single non-recursive linear pass
/// before deserializing with `serde_json`, ignoring braces inside string literals.
pub fn validate_json_depth(bytes: &[u8], max_depth: usize) -> Result<(), DocError> {
    if check_json_depth(bytes, max_depth) {
        Ok(())
    } else {
        Err(DocError::NestingTooDeep { max_depth })
    }
}

/// Validates JSON container nesting depth of an already-parsed [`serde_json::Value`] using an
/// iterative stack walk (no recursion) against `max_depth`.
pub fn validate_json_value_depth(
    value: &serde_json::Value,
    max_depth: usize,
) -> Result<(), DocError> {
    let mut stack: Vec<(&serde_json::Value, usize)> = vec![(value, 0)];
    while let Some((current, depth)) = stack.pop() {
        match current {
            serde_json::Value::Array(items) => {
                let next_depth = depth.saturating_add(1);
                if next_depth > max_depth {
                    return Err(DocError::NestingTooDeep { max_depth });
                }
                for item in items {
                    stack.push((item, next_depth));
                }
            }
            serde_json::Value::Object(map) => {
                let next_depth = depth.saturating_add(1);
                if next_depth > max_depth {
                    return Err(DocError::NestingTooDeep { max_depth });
                }
                for item in map.values() {
                    stack.push((item, next_depth));
                }
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }
    Ok(())
}

/// Reads a file from disk while enforcing `limits.max_bytes` prior to full allocation
/// via both metadata inspection and bounded `Read::take`.
pub fn read_bounded_file(path: &Path, limits: ParseLimits) -> Result<Vec<u8>, DocError> {
    let file = File::open(path).map_err(|source| DocError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let metadata = file.metadata().map_err(|source| DocError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let max_u64 = limits.max_bytes as u64;
    if metadata.len() > max_u64 {
        return Err(DocError::FileTooLarge {
            actual: metadata.len(),
            max: limits.max_bytes,
        });
    }

    let initial_cap = usize::try_from(metadata.len())
        .unwrap_or(limits.max_bytes)
        .min(limits.max_bytes);
    let mut buf = Vec::with_capacity(initial_cap);
    let read_cap = max_u64.saturating_add(1);
    file.take(read_cap)
        .read_to_end(&mut buf)
        .map_err(|source| DocError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    if buf.len() > limits.max_bytes {
        return Err(DocError::FileTooLarge {
            actual: buf.len() as u64,
            max: limits.max_bytes,
        });
    }

    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_max_depth_is_accepted_and_one_over_rejected() {
        let ok = b"{\"a\":{\"b\":1}}";
        assert!(validate_json_depth(ok, 2).is_ok());
        assert!(matches!(
            validate_json_depth(ok, 1),
            Err(DocError::NestingTooDeep { max_depth: 1 })
        ));
    }

    #[test]
    fn escaped_backslash_before_closing_quote_exits_string_properly() {
        // String value is a single literal backslash: "\\", followed by nested object.
        let payload = br#"{"k":"\\","v":{"a":{"b":1}}}"#;
        assert!(matches!(
            validate_json_depth(payload, 2),
            Err(DocError::NestingTooDeep { max_depth: 2 })
        ));
    }
}

#[cfg(test)]
#[allow(clippy::byte_char_slices)]
mod spots {
    use super::*;
    use vstd::pervasive::runtime_assert;

    verus! {

    /// pdd_spot: two nested containers are accepted at max_depth 2.
    #[test]
    fn spot_exact_depth_two_accepted() {
        let input: &[u8] = &[
            b'{', b'"', b'a', b'"', b':', b'{', b'"', b'b', b'"', b':', b'1', b'}', b'}',
        ];
        let ok = check_json_depth(input, 2);
        proof {
            assert(!json_depth_exceeded(
                seq![
                    b'{', b'"', b'a', b'"', b':', b'{', b'"', b'b', b'"', b':', b'1', b'}',
                    b'}'
                ],
                2,
            )) by (compute);
        }
        runtime_assert(ok);
    }

    /// pdd_spot: one deeper than max_depth is rejected with the documented bound.
    #[test]
    fn spot_depth_boundary_rejected() {
        let input: &[u8] = &[b'{', b'['];
        let ok = check_json_depth(input, 1);
        proof {
            assert(json_depth_exceeded(seq![b'{', b'['], 1)) by (compute);
        }
        runtime_assert(!ok);
    }

    /// pdd_spot: braces inside a string, including escaped quotes and backslashes, do not count.
    #[test]
    fn spot_strings_and_escapes_ignored() {
        let input: &[u8] = &[
            b'"', b'{', b'[', b'\\', b'"', b'{', b'}', b'"',
        ];
        let ok = check_json_depth(input, 0);
        proof {
            assert(!json_depth_exceeded(
                seq![b'"', b'{', b'[', b'\\', b'"', b'{', b'}', b'"'],
                0,
            )) by (compute);
        }
        runtime_assert(ok);
    }

    /// pdd_spot: an escaped backslash ends before the closing quote, so later nesting counts.
    #[test]
    fn spot_escaped_backslash_then_nesting_rejected() {
        let input: &[u8] = &[
            b'{', b'"', b'k', b'"', b':', b'"', b'\\', b'\\', b'"', b',', b'"', b'v', b'"',
            b':', b'{', b'{', b'}', b'}', b'}',
        ];
        let ok = check_json_depth(input, 2);
        proof {
            assert(json_depth_exceeded(
                seq![
                    b'{', b'"', b'k', b'"', b':', b'"', b'\\', b'\\', b'"', b',', b'"', b'v',
                    b'"', b':', b'{', b'{', b'}', b'}', b'}'
                ],
                2,
            )) by (compute);
        }
        runtime_assert(!ok);
    }

    /// pdd_spot: a plain scalar string is accepted at max_depth 0, unlike any opening container.
    #[test]
    fn spot_scalar_accepted_at_depth_zero() {
        let input: &[u8] = &[b'"', b'x', b'"'];
        let ok = check_json_depth(input, 0);
        proof {
            assert(!json_depth_exceeded(seq![b'"', b'x', b'"'], 0)) by (compute);
        }
        runtime_assert(ok);
    }

    /// pdd_spot: max_depth usize::MAX accepts nested containers without saturating overflow.
    #[test]
    fn spot_max_depth_bound_accepts_nesting() {
        let input: &[u8] = &[b'{', b'[', b']', b'}'];
        let ok = check_json_depth(input, usize::MAX);
        proof {
            assert(input@ == seq![b'{', b'[', b']', b'}']);
            assert(!json_depth_exceeded(
                seq![b'{', b'[', b']', b'}'],
                usize::MAX as nat,
            )) by (compute);
        }
        runtime_assert(ok);
    }

    /// pdd_refute: an array with two open brackets exceeds max_depth 1.
    #[cfg(pdd_refute = "depth_boundary_not_rejected")]
    #[test]
    fn refute_depth_boundary_not_rejected() {
        let input: &[u8] = &[b'{', b'['];
        let ok = check_json_depth(input, 1);
        runtime_assert(ok);
    }

    /// pdd_refute: braces inside a string literal are not container depth.
    #[cfg(pdd_refute = "string_braces_counted_as_depth")]
    #[test]
    fn refute_string_braces_counted_as_depth() {
        let input: &[u8] = &[b'"', b'{', b'[', b'}', b'"'];
        let ok = check_json_depth(input, 0);
        runtime_assert(!ok);
    }

    } // verus!
}
