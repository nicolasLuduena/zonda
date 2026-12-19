use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use vstd::prelude::*;

use crate::error::DocError;

verus! {

/// True for the byte `'/'` or `'\\'`; both are treated as lexical path segment boundaries.
pub open spec fn is_path_separator(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

/// True when `b` is one of Rust's ASCII whitespace bytes.
pub open spec fn is_ascii_whitespace_byte(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\n' || b == 0x0cu8 || b == b'\r'
}

/// Byte at `i` when in bounds, otherwise `0` (used to keep spec indexing total).
pub open spec fn seq_byte(bytes: Seq<u8>, i: int) -> u8 {
    if 0 <= i && i < bytes.len() { bytes[i] } else { 0u8 }
}

/// A project name is safe when it is non-empty, has a non-whitespace byte, contains no NUL or
/// path separators (`/` or `\\`), and is neither `"."` nor `".."`.
pub open spec fn project_name_bytes_safe(bytes: Seq<u8>) -> bool {
    &&& bytes.len() > 0
    &&& exists |j: int|
        0 <= j && j < bytes.len() && !is_ascii_whitespace_byte(seq_byte(bytes, j))
    &&& forall |j: int|
        0 <= j && j < bytes.len() ==> (#[trigger] seq_byte(bytes, j)) != 0u8
            && seq_byte(bytes, j) != b'/'
            && seq_byte(bytes, j) != b'\\'
    &&& bytes != seq![b'.']
    &&& bytes != seq![b'.', b'.']
}

/// True when some byte among the first `upto` bytes is not ASCII whitespace.
pub open spec fn has_non_whitespace_prefix(bytes: Seq<u8>, upto: nat) -> bool
    decreases upto,
{
    if upto == 0 || upto > bytes.len() {
        false
    } else {
        has_non_whitespace_prefix(bytes, (upto - 1) as nat)
            || !is_ascii_whitespace_byte(seq_byte(bytes, (upto - 1) as int))
    }
}

/// True when every byte among the first `upto` bytes is neither NUL nor a path separator.
pub open spec fn no_forbidden_byte_prefix(bytes: Seq<u8>, upto: nat) -> bool
    decreases upto,
{
    if upto == 0 || upto > bytes.len() {
        true
    } else {
        let b = seq_byte(bytes, (upto - 1) as int);
        no_forbidden_byte_prefix(bytes, (upto - 1) as nat)
            && b != 0u8
            && b != b'/'
            && b != b'\\'
    }
}

/// The recursive non-whitespace check agrees with the existential byte characterization.
pub proof fn lemma_has_non_whitespace_prefix(bytes: Seq<u8>, upto: nat)
    requires
        upto <= bytes.len(),
    ensures
        has_non_whitespace_prefix(bytes, upto) <==> (
            exists |j: int|
                0 <= j && j < upto && j < bytes.len()
                    && !is_ascii_whitespace_byte(seq_byte(bytes, j))
        ),
    decreases upto,
{
    if upto == 0 {
    } else {
        lemma_has_non_whitespace_prefix(bytes, (upto - 1) as nat);
        if has_non_whitespace_prefix(bytes, upto) {
            if has_non_whitespace_prefix(bytes, (upto - 1) as nat) {
                assert(exists |j: int|
                    0 <= j && j < upto && j < bytes.len()
                        && !is_ascii_whitespace_byte(seq_byte(bytes, j)));
            } else {
                assert(!is_ascii_whitespace_byte(seq_byte(bytes, (upto - 1) as int)));
                assert(exists |j: int|
                    0 <= j && j < upto && j < bytes.len()
                        && !is_ascii_whitespace_byte(seq_byte(bytes, j)));
            }
        }
        if exists |j: int|
            0 <= j && j < upto && j < bytes.len()
                && !is_ascii_whitespace_byte(seq_byte(bytes, j))
        {
            let j = choose |j: int|
                0 <= j && j < upto && j < bytes.len()
                    && !is_ascii_whitespace_byte(seq_byte(bytes, j));
            if j < (upto - 1) as int {
                assert(has_non_whitespace_prefix(bytes, (upto - 1) as nat));
                assert(has_non_whitespace_prefix(bytes, upto));
            } else {
                assert(j == (upto - 1) as int);
                assert(has_non_whitespace_prefix(bytes, upto));
            }
        }
    }
}

/// The recursive byte-forbidden check agrees with the universal byte characterization.
pub proof fn lemma_no_forbidden_byte_prefix(bytes: Seq<u8>, upto: nat)
    requires
        upto <= bytes.len(),
    ensures
        no_forbidden_byte_prefix(bytes, upto) <==> (
            forall |j: int|
                0 <= j && j < upto && j < bytes.len() ==> (
                    (#[trigger] seq_byte(bytes, j)) != 0u8
                        && seq_byte(bytes, j) != b'/'
                        && seq_byte(bytes, j) != b'\\'
                )
        ),
    decreases upto,
{
    if upto == 0 {
    } else {
        lemma_no_forbidden_byte_prefix(bytes, (upto - 1) as nat);
        let b = seq_byte(bytes, (upto - 1) as int);
        if no_forbidden_byte_prefix(bytes, upto) {
            assert(no_forbidden_byte_prefix(bytes, (upto - 1) as nat));
            assert(b != 0u8 && b != b'/' && b != b'\\');
            assert forall |j: int|
                0 <= j && j < upto && j < bytes.len() implies (
                    (#[trigger] seq_byte(bytes, j)) != 0u8
                        && seq_byte(bytes, j) != b'/'
                        && seq_byte(bytes, j) != b'\\'
                ) by {
                if j == (upto - 1) as int {
                }
            };
        }
        if forall |j: int|
            0 <= j && j < upto && j < bytes.len() ==> (
                (#[trigger] seq_byte(bytes, j)) != 0u8
                    && seq_byte(bytes, j) != b'/'
                    && seq_byte(bytes, j) != b'\\'
            )
        {
            assert(no_forbidden_byte_prefix(bytes, (upto - 1) as nat));
            assert(b != 0u8 && b != b'/' && b != b'\\');
            assert(no_forbidden_byte_prefix(bytes, upto));
        }
    }
}

/// Byte-level lexical validation of a project name that stays within one path segment.
pub fn is_safe_project_name_bytes(bytes: &[u8]) -> (ok: bool)
    ensures
        ok == project_name_bytes_safe(bytes@),
{
    let mut i: usize = 0;
    let mut any_non_ws = false;
    let mut has_forbidden = false;
    let mut all_dots = true;

    while i < bytes.len()
        invariant
            0 <= i <= bytes@.len(),
            any_non_ws == (exists |j: int|
                0 <= j && j < i && !is_ascii_whitespace_byte(seq_byte(bytes@, j))),
            has_forbidden == (exists |j: int|
                0 <= j && j < i && {
                    let b = seq_byte(bytes@, j);
                    (#[trigger] seq_byte(bytes@, j)) == b && (b == 0u8 || b == b'/' || b == b'\\')
                }),
            all_dots == (forall |j: int|
                0 <= j && j < i ==> (#[trigger] seq_byte(bytes@, j)) == b'.'),
        decreases bytes.len() - i,
    {
        if let Some(&byte) = bytes.get(i) {
            proof {
                assert(seq_byte(bytes@, i as int) == byte);
            }
            if !(byte == b' '
                || byte == b'\t'
                || byte == b'\n'
                || byte == 0x0cu8
                || byte == b'\r')
            {
                any_non_ws = true;
            }
            if byte == 0u8 || byte == b'/' || byte == b'\\' {
                has_forbidden = true;
            }
            if byte != b'.' {
                all_dots = false;
            }
        }
        i += 1;
    }

    let ok = i > 0 && any_non_ws && !has_forbidden && !(all_dots && (i == 1 || i == 2));
    proof {
        assert(i as nat == bytes@.len());
        if bytes@.len() == 1 && all_dots {
            assert(seq_byte(bytes@, 0) == b'.');
            assert(bytes@[0] == b'.');
            assert(bytes@ == seq![b'.']);
        }
        if bytes@.len() == 2 && all_dots {
            assert(seq_byte(bytes@, 0) == b'.');
            assert(seq_byte(bytes@, 1) == b'.');
            assert(bytes@[0] == b'.');
            assert(bytes@[1] == b'.');
            assert(bytes@ == seq![b'.', b'.']);
        }
        if bytes@ == seq![b'.'] {
            assert(bytes@.len() == 1);
            assert(seq_byte(bytes@, 0) == b'.');
            assert(all_dots);
        }
        if bytes@ == seq![b'.', b'.'] {
            assert(bytes@.len() == 2);
            assert(seq_byte(bytes@, 0) == b'.');
            assert(seq_byte(bytes@, 1) == b'.');
            assert(all_dots);
        }
    }
    ok
}

/// True when `bytes` contains a NUL byte.
pub open spec fn contains_nul_byte(bytes: Seq<u8>) -> bool {
    exists |j: int| 0 <= j && j < bytes.len() && (#[trigger] seq_byte(bytes, j)) == 0u8
}

/// True when some lexical segment delimited by start/end or `/` or `\\` is exactly `".."`.
pub open spec fn has_parent_segment(bytes: Seq<u8>) -> bool {
    exists |s: int|
        0 <= s && s + 2 <= bytes.len()
            && (s == 0 || is_path_separator(seq_byte(bytes, s - 1)))
            && (#[trigger] seq_byte(bytes, s)) == b'.'
            && seq_byte(bytes, s + 1) == b'.'
            && (s + 2 == bytes.len() || is_path_separator(seq_byte(bytes, s + 2)))
}

/// Any forbidden lexical path feature: empty path, NUL byte, or a `..` segment.
pub open spec fn forbidden_path_bytes(bytes: Seq<u8>) -> bool {
    bytes.len() == 0 || contains_nul_byte(bytes) || has_parent_segment(bytes)
}

/// One byte of the lexical path scanner state: whether a forbidden feature was found, the
/// trailing segment length capped at 3, and whether every byte in that segment is `'.'`.
pub open spec fn path_step(
    bad: bool,
    seg_len: nat,
    seg_all_dots: bool,
    byte: u8,
) -> (bool, nat, bool) {
    if is_path_separator(byte) {
        (bad || (seg_len == 2 && seg_all_dots), 0, true)
    } else {
        let next_len: nat = if seg_len < 3 { seg_len + 1 } else { 3 };
        (bad || byte == 0u8, next_len, seg_all_dots && byte == b'.')
    }
}

/// Scanner state after processing the first `upto` bytes of `bytes`.
pub open spec fn path_scan_prefix(
    bytes: Seq<u8>,
    upto: nat,
) -> (bool, nat, bool)
    decreases upto,
{
    if upto == 0 || upto > bytes.len() {
        (false, 0, true)
    } else {
        let prev = path_scan_prefix(bytes, (upto - 1) as nat);
        let byte = if upto - 1 < bytes.len() {
            bytes[(upto - 1) as int]
        } else {
            0u8
        };
        path_step(prev.0, prev.1, prev.2, byte)
    }
}

/// Whether the prefix scan found a forbidden feature.
pub open spec fn path_prefix_bad(bytes: Seq<u8>, upto: nat) -> bool {
    path_scan_prefix(bytes, upto).0
}

/// Capped trailing segment length after scanning `upto` bytes.
pub open spec fn path_prefix_seg_len(bytes: Seq<u8>, upto: nat) -> nat {
    path_scan_prefix(bytes, upto).1
}

/// Whether every byte in the trailing segment is `'.'` after scanning `upto` bytes.
pub open spec fn path_prefix_all_dots(bytes: Seq<u8>, upto: nat) -> bool {
    path_scan_prefix(bytes, upto).2
}

/// Whether the full scan, including the trailing segment, found a forbidden feature.
pub open spec fn path_scan_bad(bytes: Seq<u8>) -> bool {
    let st = path_scan_prefix(bytes, bytes.len());
    st.0 || (st.1 == 2 && st.2)
}

/// NUL found within the first `upto` bytes.
pub open spec fn prefix_contains_nul(bytes: Seq<u8>, upto: nat) -> bool {
    exists |j: int|
        0 <= j && j < upto && j < bytes.len() && (#[trigger] seq_byte(bytes, j)) == 0u8
}

/// A `..` segment terminated by a separator within the first `upto` bytes.
pub open spec fn prefix_has_parent_segment(bytes: Seq<u8>, upto: nat) -> bool {
    exists |s: int|
        0 <= s && s + 2 < upto && s + 2 < bytes.len()
            && (s == 0 || is_path_separator(seq_byte(bytes, s - 1)))
            && (#[trigger] seq_byte(bytes, s)) == b'.'
            && seq_byte(bytes, s + 1) == b'.'
            && is_path_separator(seq_byte(bytes, s + 2))
}

/// A zero trailing segment length means the prefix is empty or ends after a separator.
pub proof fn lemma_path_prefix_seg_len_zero(bytes: Seq<u8>, upto: nat)
    requires
        upto <= bytes.len(),
    ensures
        path_scan_prefix(bytes, upto).1 == 0 ==> (
            upto == 0 || is_path_separator(seq_byte(bytes, (upto - 1) as int))
        ),
{
    if upto == 0 {
    } else {
        let prev = path_scan_prefix(bytes, (upto - 1) as nat);
        let byte = seq_byte(bytes, (upto - 1) as int);
        assert(path_scan_prefix(bytes, upto) == path_step(prev.0, prev.1, prev.2, byte));
        if !is_path_separator(byte) {
            let next_len: nat = if prev.1 < 3 { prev.1 + 1 } else { 3 };
            assert(next_len >= 1);
            assert(path_scan_prefix(bytes, upto).1 == next_len);
        }
    }
}

/// A trailing segment of length 1 consisting only of `'.'` is one dot preceded by start/separator.
pub proof fn lemma_trailing_one_dot(bytes: Seq<u8>, upto: nat)
    requires
        upto <= bytes.len(),
        path_scan_prefix(bytes, upto).1 == 1,
        path_scan_prefix(bytes, upto).2,
    ensures
        upto >= 1,
        seq_byte(bytes, (upto - 1) as int) == b'.',
        upto == 1 || is_path_separator(seq_byte(bytes, (upto - 2) as int)),
{
    assert(upto != 0);
    let prev = path_scan_prefix(bytes, (upto - 1) as nat);
    let byte = seq_byte(bytes, (upto - 1) as int);
    assert(path_scan_prefix(bytes, upto) == path_step(prev.0, prev.1, prev.2, byte));
    if is_path_separator(byte) {
        assert(false);
    }
    assert(byte == b'.');
    assert(prev.1 == 0);
    lemma_path_prefix_seg_len_zero(bytes, (upto - 1) as nat);
}

/// A trailing segment of length 2 consisting only of `'.'` is `..` preceded by start/separator.
pub proof fn lemma_trailing_two_dots(bytes: Seq<u8>, upto: nat)
    requires
        upto <= bytes.len(),
        path_scan_prefix(bytes, upto).1 == 2,
        path_scan_prefix(bytes, upto).2,
    ensures
        upto >= 2,
        seq_byte(bytes, (upto - 1) as int) == b'.',
        seq_byte(bytes, (upto - 2) as int) == b'.',
        upto == 2 || is_path_separator(seq_byte(bytes, (upto - 3) as int)),
{
    assert(upto != 0);
    let prev = path_scan_prefix(bytes, (upto - 1) as nat);
    let byte = seq_byte(bytes, (upto - 1) as int);
    assert(path_scan_prefix(bytes, upto) == path_step(prev.0, prev.1, prev.2, byte));
    if is_path_separator(byte) {
        assert(false);
    }
    assert(byte == b'.');
    assert(prev.1 == 1);
    assert(prev.2);
    lemma_trailing_one_dot(bytes, (upto - 1) as nat);
}

/// Starting a segment with `".."` leaves the scanner state at length 2 with all dots.
pub proof fn lemma_path_prefix_state_after_dotdot(bytes: Seq<u8>, s: int)
    requires
        0 <= s && s + 2 <= bytes.len(),
        s == 0 || is_path_separator(seq_byte(bytes, s - 1)),
        seq_byte(bytes, s) == b'.',
        seq_byte(bytes, s + 1) == b'.',
    ensures
        path_scan_prefix(bytes, (s + 2) as nat).1 == 2,
        path_scan_prefix(bytes, (s + 2) as nat).2,
{
    assert(path_scan_prefix(bytes, s as nat).1 == 0);
    assert(path_scan_prefix(bytes, s as nat).2);
    let st0 = path_scan_prefix(bytes, s as nat);
    assert(path_scan_prefix(bytes, (s + 1) as nat)
        == path_step(st0.0, st0.1, st0.2, seq_byte(bytes, s)));
    assert(path_scan_prefix(bytes, (s + 1) as nat).1 == 1);
    assert(path_scan_prefix(bytes, (s + 1) as nat).2);
    let st1 = path_scan_prefix(bytes, (s + 1) as nat);
    assert(path_scan_prefix(bytes, (s + 2) as nat)
        == path_step(st1.0, st1.1, st1.2, seq_byte(bytes, s + 1)));
    assert(path_scan_prefix(bytes, (s + 2) as nat).1 == 2);
    assert(path_scan_prefix(bytes, (s + 2) as nat).2);
}

/// Prefix scanner bad flag agrees exactly with NUL bytes and separator-terminated `..` segments.
pub proof fn lemma_path_scan_prefix_bad_semantic(bytes: Seq<u8>, upto: nat)
    requires
        upto <= bytes.len(),
    ensures
        path_scan_prefix(bytes, upto).0 <==> (
            prefix_contains_nul(bytes, upto) || prefix_has_parent_segment(bytes, upto)
        ),
    decreases upto,
{
    if upto == 0 {
    } else {
        let prev = path_scan_prefix(bytes, (upto - 1) as nat);
        let byte = seq_byte(bytes, (upto - 1) as int);
        assert(path_scan_prefix(bytes, upto) == path_step(prev.0, prev.1, prev.2, byte));
        lemma_path_scan_prefix_bad_semantic(bytes, (upto - 1) as nat);

        if is_path_separator(byte) {
            assert(prefix_contains_nul(bytes, upto) == prefix_contains_nul(bytes, (upto - 1) as nat));
            assert(prefix_has_parent_segment(bytes, upto) <==> (
                prefix_has_parent_segment(bytes, (upto - 1) as nat)
                    || (prev.1 == 2 && prev.2)
            )) by {
                if prefix_has_parent_segment(bytes, upto) {
                    let s = choose |s: int|
                        0 <= s && s + 2 < upto && s + 2 < bytes.len()
                            && (s == 0 || is_path_separator(seq_byte(bytes, s - 1)))
                            && (#[trigger] seq_byte(bytes, s)) == b'.'
                            && seq_byte(bytes, s + 1) == b'.'
                            && is_path_separator(seq_byte(bytes, s + 2));
                    if s + 2 < (upto - 1) as int {
                        assert(prefix_has_parent_segment(bytes, (upto - 1) as nat));
                    } else {
                        assert(s + 2 == (upto - 1) as int);
                        lemma_path_prefix_state_after_dotdot(bytes, s);
                        assert(prev.1 == 2 && prev.2);
                    }
                }
                if prev.1 == 2 && prev.2 {
                    lemma_trailing_two_dots(bytes, (upto - 1) as nat);
                    let s = (upto - 1) as int - 2;
                    assert(0 <= s && s + 2 == (upto - 1) as int);
                    assert(prefix_has_parent_segment(bytes, upto));
                }
                if prefix_has_parent_segment(bytes, (upto - 1) as nat) {
                    let s = choose |s: int|
                        0 <= s && s + 2 < (upto - 1) as nat && s + 2 < bytes.len()
                            && (s == 0 || is_path_separator(seq_byte(bytes, s - 1)))
                            && (#[trigger] seq_byte(bytes, s)) == b'.'
                            && seq_byte(bytes, s + 1) == b'.'
                            && is_path_separator(seq_byte(bytes, s + 2));
                    assert(s + 2 < upto);
                    assert(prefix_has_parent_segment(bytes, upto));
                }
            };
        } else {
            assert(prefix_contains_nul(bytes, upto) <==> (
                prefix_contains_nul(bytes, (upto - 1) as nat) || byte == 0u8
            )) by {
                if prefix_contains_nul(bytes, upto) {
                    let j = choose |j: int|
                        0 <= j && j < upto && j < bytes.len() && (#[trigger] seq_byte(bytes, j)) == 0u8;
                    if j < (upto - 1) as int {
                        assert(prefix_contains_nul(bytes, (upto - 1) as nat));
                    } else {
                        assert(j == (upto - 1) as int);
                        assert(byte == 0u8);
                    }
                }
                if prefix_contains_nul(bytes, (upto - 1) as nat) || byte == 0u8 {
                    assert(prefix_contains_nul(bytes, upto));
                }
            };
            assert(prefix_has_parent_segment(bytes, upto) <==> (
                prefix_has_parent_segment(bytes, (upto - 1) as nat)
            )) by {
                if prefix_has_parent_segment(bytes, upto) {
                    let s = choose |s: int|
                        0 <= s && s + 2 < upto && s + 2 < bytes.len()
                            && (s == 0 || is_path_separator(seq_byte(bytes, s - 1)))
                            && (#[trigger] seq_byte(bytes, s)) == b'.'
                            && seq_byte(bytes, s + 1) == b'.'
                            && is_path_separator(seq_byte(bytes, s + 2));
                    assert(s + 2 != (upto - 1) as int);
                    assert(s + 2 < (upto - 1) as int);
                    assert(prefix_has_parent_segment(bytes, (upto - 1) as nat));
                }
                if prefix_has_parent_segment(bytes, (upto - 1) as nat) {
                    assert(prefix_has_parent_segment(bytes, upto));
                }
            };
        }
    }
}

/// The full path scan detects exactly the forbidden lexical path features.
pub proof fn lemma_path_scan_bad_matches_forbidden(bytes: Seq<u8>)
    ensures
        path_scan_bad(bytes) <==> (
            contains_nul_byte(bytes) || has_parent_segment(bytes)
        ),
{
    lemma_path_scan_prefix_bad_semantic(bytes, bytes.len());
    let st = path_scan_prefix(bytes, bytes.len());
    if path_scan_bad(bytes) {
        if st.0 {
            if contains_nul_byte(bytes) {
            } else {
                assert(prefix_has_parent_segment(bytes, bytes.len()));
                let s = choose |s: int|
                    0 <= s && s + 2 < bytes.len() && s + 2 < bytes.len()
                        && (s == 0 || is_path_separator(seq_byte(bytes, s - 1)))
                        && (#[trigger] seq_byte(bytes, s)) == b'.'
                        && seq_byte(bytes, s + 1) == b'.'
                        && is_path_separator(seq_byte(bytes, s + 2));
                assert(has_parent_segment(bytes));
            }
        } else {
            assert(st.1 == 2 && st.2);
            lemma_trailing_two_dots(bytes, bytes.len());
            let s = bytes.len() as int - 2;
            assert(0 <= s && s + 2 == bytes.len());
            assert(has_parent_segment(bytes));
        }
    }
    if contains_nul_byte(bytes) || has_parent_segment(bytes) {
        if contains_nul_byte(bytes) {
            assert(prefix_contains_nul(bytes, bytes.len()));
            assert(st.0);
        } else {
            let s = choose |s: int|
                0 <= s && s + 2 <= bytes.len()
                    && (s == 0 || is_path_separator(seq_byte(bytes, s - 1)))
                    && (#[trigger] seq_byte(bytes, s)) == b'.'
                    && seq_byte(bytes, s + 1) == b'.'
                    && (s + 2 == bytes.len() || is_path_separator(seq_byte(bytes, s + 2)));
            if s + 2 < bytes.len() {
                assert(prefix_has_parent_segment(bytes, bytes.len()));
                assert(st.0);
            } else {
                assert(s + 2 == bytes.len());
                lemma_path_prefix_state_after_dotdot(bytes, s);
                assert(st.1 == 2 && st.2);
            }
        }
        assert(path_scan_bad(bytes));
    }
}

/// Lexically scans `bytes` for empty paths, NUL bytes, and `..` path segments delimited by
/// `/` or `\\` or the string boundaries.
pub fn has_forbidden_path_bytes_or_parent_segment(bytes: &[u8]) -> (bad: bool)
    ensures
        bad == forbidden_path_bytes(bytes@),
{
    if bytes.is_empty() {
        return true;
    }

    let mut seg_len: usize = 0;
    let mut seg_all_dots = true;
    let mut bad = false;
    let mut i: usize = 0;

    while i < bytes.len()
        invariant
            0 <= i <= bytes@.len(),
            seg_len <= 3,
            bad == path_prefix_bad(bytes@, i as nat),
            seg_len as nat == path_prefix_seg_len(bytes@, i as nat),
            seg_all_dots == path_prefix_all_dots(bytes@, i as nat),
        decreases bytes.len() - i,
    {
        if let Some(&byte) = bytes.get(i) {
            proof {
                assert(seq_byte(bytes@, i as int) == byte);
            }
            if byte == b'/' || byte == b'\\' {
                if seg_len == 2 && seg_all_dots {
                    bad = true;
                }
                seg_len = 0;
                seg_all_dots = true;
            } else {
                if byte == 0u8 {
                    bad = true;
                }
                if seg_len < 3 {
                    seg_len += 1;
                }
                if byte != b'.' {
                    seg_all_dots = false;
                }
            }
            proof {
                let prev = path_scan_prefix(bytes@, i as nat);
                assert(path_scan_prefix(bytes@, (i + 1) as nat)
                    == path_step(prev.0, prev.1, prev.2, byte));
            }
        }
        i += 1;
    }

    if seg_len == 2 && seg_all_dots {
        bad = true;
    }
    proof {
        assert(i as nat == bytes@.len());
        assert(bad == path_scan_bad(bytes@));
        lemma_path_scan_bad_matches_forbidden(bytes@);
    }
    bad
}

} // verus!

/// Validates a single-component project name suitable for creating a folder under a projects root.
pub fn validate_project_name(name: &str) -> Result<&str, DocError> {
    if name.trim().is_empty() {
        return Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason: "project name cannot be empty or whitespace",
        });
    }

    if !is_safe_project_name_bytes(name.as_bytes()) {
        let reason = if name.contains('\0') {
            "project name cannot contain NUL bytes"
        } else if name.contains('/') || name.contains('\\') {
            "project name cannot contain path separators"
        } else {
            "project name cannot be a relative directory segment"
        };
        return Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason,
        });
    }

    let mut components = Path::new(name).components();
    let first = components.next();
    let second = components.next();
    match (first, second) {
        (Some(Component::Normal(_)), None) => Ok(name),
        (
            Some(
                Component::ParentDir
                | Component::CurDir
                | Component::RootDir
                | Component::Prefix(_),
            ),
            _,
        )
        | (Some(Component::Normal(_)), Some(_))
        | (None, _) => Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason: "project name must be a single normal path segment",
        }),
    }
}

/// Rejects empty paths, NUL bytes, and any `..` parent-directory traversal component.
pub fn validate_no_traversal(path: &Path) -> Result<(), DocError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if has_forbidden_path_bytes_or_parent_segment(bytes) {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    // Defense in depth: also reject platform-native parent-directory components.
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(DocError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
            Component::Normal(_)
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {}
        }
    }

    Ok(())
}

/// Verifies that an existing child entry inside `root_canonical` does not escape `root_canonical`
/// via symlinks. If the child does not yet exist, returns `Ok(None)`.
pub fn verify_existing_child_within_root(
    root_canonical: &Path,
    child_name: &str,
) -> Result<Option<PathBuf>, DocError> {
    let candidate = root_canonical.join(child_name);
    match fs::symlink_metadata(&candidate) {
        Ok(_) => {
            let canonical = fs::canonicalize(&candidate).map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    DocError::PathTraversal {
                        path: candidate.clone(),
                    }
                } else {
                    DocError::Io {
                        path: candidate.clone(),
                        source: err,
                    }
                }
            })?;
            if !canonical.starts_with(root_canonical) {
                return Err(DocError::PathTraversal { path: candidate });
            }
            Ok(Some(canonical))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(source) => Err(DocError::Io {
            path: candidate,
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names_and_paths_pass() {
        assert_eq!(
            validate_project_name("My Film 2026").ok(),
            Some("My Film 2026")
        );
        assert!(validate_no_traversal(Path::new("/tmp/zonda/project")).is_ok());
        assert!(validate_no_traversal(Path::new("./relative/project")).is_ok());
    }

    #[test]
    fn traversal_components_are_rejected() {
        assert!(matches!(
            validate_no_traversal(Path::new("a/../b")),
            Err(DocError::PathTraversal { path: _ })
        ));
        assert!(matches!(
            validate_no_traversal(Path::new("")),
            Err(DocError::PathTraversal { path: _ })
        ));
    }
}

#[cfg(test)]
#[allow(clippy::byte_char_slices)]
mod spots {
    use super::*;
    use vstd::pervasive::runtime_assert;

    verus! {

    /// pdd_spot: an ordinary multi-word project name is safe.
    #[test]
    fn spot_valid_project_name() {
        let input: &[u8] = &[b'M', b'y', b' ', b'F', b'i', b'l', b'm'];
        let ok = is_safe_project_name_bytes(input);
        proof {
            assert(input@ == seq![b'M', b'y', b' ', b'F', b'i', b'l', b'm']);
            assert(has_non_whitespace_prefix(
                seq![b'M', b'y', b' ', b'F', b'i', b'l', b'm'],
                7,
            )) by (compute);
            assert(no_forbidden_byte_prefix(
                seq![b'M', b'y', b' ', b'F', b'i', b'l', b'm'],
                7,
            )) by (compute);
            lemma_has_non_whitespace_prefix(
                seq![b'M', b'y', b' ', b'F', b'i', b'l', b'm'],
                7,
            );
            lemma_no_forbidden_byte_prefix(
                seq![b'M', b'y', b' ', b'F', b'i', b'l', b'm'],
                7,
            );
            assert(project_name_bytes_safe(
                seq![b'M', b'y', b' ', b'F', b'i', b'l', b'm'],
            ));
        }
        runtime_assert(ok);
    }

    /// pdd_spot: a lone dot is rejected as a project name.
    #[test]
    fn spot_dot_project_name_rejected() {
        let input: &[u8] = &[b'.'];
        let ok = is_safe_project_name_bytes(input);
        proof {
            assert(input@ == seq![b'.']);
            assert(!project_name_bytes_safe(seq![b'.']));
        }
        runtime_assert(!ok);
    }

    /// pdd_spot: a parent-segment project name is rejected.
    #[test]
    fn spot_dotdot_project_name_rejected() {
        let input: &[u8] = &[b'.', b'.'];
        let ok = is_safe_project_name_bytes(input);
        proof {
            assert(input@ == seq![b'.', b'.']);
            assert(!project_name_bytes_safe(seq![b'.', b'.']));
        }
        runtime_assert(!ok);
    }

    /// pdd_spot: a project name containing NUL is rejected.
    #[test]
    fn spot_nul_project_name_rejected() {
        let input: &[u8] = &[b'a', 0u8, b'b'];
        let ok = is_safe_project_name_bytes(input);
        proof {
            assert(input@ == seq![b'a', 0u8, b'b']);
            assert(!no_forbidden_byte_prefix(seq![b'a', 0u8, b'b'], 3)) by (compute);
            lemma_no_forbidden_byte_prefix(seq![b'a', 0u8, b'b'], 3);
            assert(!project_name_bytes_safe(seq![b'a', 0u8, b'b']));
        }
        runtime_assert(!ok);
    }

    /// pdd_spot: a project name containing either path separator is rejected.
    #[test]
    fn spot_separator_project_name_rejected() {
        let slash: &[u8] = &[b'a', b'/', b'b'];
        let slash_ok = is_safe_project_name_bytes(slash);
        let backslash: &[u8] = &[b'a', b'\\', b'b'];
        let backslash_ok = is_safe_project_name_bytes(backslash);
        proof {
            assert(slash@ == seq![b'a', b'/', b'b']);
            assert(backslash@ == seq![b'a', b'\\', b'b']);
            assert(!no_forbidden_byte_prefix(seq![b'a', b'/', b'b'], 3)) by (compute);
            lemma_no_forbidden_byte_prefix(seq![b'a', b'/', b'b'], 3);
            assert(!no_forbidden_byte_prefix(seq![b'a', b'\\', b'b'], 3)) by (compute);
            lemma_no_forbidden_byte_prefix(seq![b'a', b'\\', b'b'], 3);
            assert(!project_name_bytes_safe(seq![b'a', b'/', b'b']));
            assert(!project_name_bytes_safe(seq![b'a', b'\\', b'b']));
        }
        runtime_assert(!slash_ok);
        runtime_assert(!backslash_ok);
    }

    /// pdd_spot: a normal relative path is lexically safe.
    #[test]
    fn spot_relative_path_accepted() {
        let input: &[u8] = &[b'a', b'/', b'b', b'/', b'c'];
        let bad = has_forbidden_path_bytes_or_parent_segment(input);
        proof {
            assert(!path_scan_bad(seq![b'a', b'/', b'b', b'/', b'c'])) by (compute);
            lemma_path_scan_bad_matches_forbidden(seq![b'a', b'/', b'b', b'/', b'c']);
        }
        runtime_assert(!bad);
    }

    /// pdd_spot: an empty path is rejected.
    #[test]
    fn spot_empty_path_rejected() {
        let input: &[u8] = &[];
        let bad = has_forbidden_path_bytes_or_parent_segment(input);
        proof {
            assert(forbidden_path_bytes(seq![]));
        }
        runtime_assert(bad);
    }

    /// pdd_spot: a path with a NUL byte is rejected.
    #[test]
    fn spot_nul_path_rejected() {
        let input: &[u8] = &[b'a', 0u8, b'b'];
        let bad = has_forbidden_path_bytes_or_parent_segment(input);
        proof {
            assert(path_scan_bad(seq![b'a', 0u8, b'b'])) by (compute);
            lemma_path_scan_bad_matches_forbidden(seq![b'a', 0u8, b'b']);
        }
        runtime_assert(bad);
    }

    /// pdd_spot: parent segments at the start, middle, and end are rejected.
    #[test]
    fn spot_parent_segment_positions_rejected() {
        let start: &[u8] = &[b'.', b'.', b'/', b'a'];
        let start_bad = has_forbidden_path_bytes_or_parent_segment(start);
        let middle: &[u8] = &[b'a', b'/', b'.', b'.', b'/', b'b'];
        let middle_bad = has_forbidden_path_bytes_or_parent_segment(middle);
        let end: &[u8] = &[b'a', b'/', b'.', b'.'];
        let end_bad = has_forbidden_path_bytes_or_parent_segment(end);
        proof {
            assert(path_scan_bad(seq![b'.', b'.', b'/', b'a'])) by (compute);
            lemma_path_scan_bad_matches_forbidden(seq![b'.', b'.', b'/', b'a']);
            assert(path_scan_bad(seq![b'a', b'/', b'.', b'.', b'/', b'b'])) by (compute);
            lemma_path_scan_bad_matches_forbidden(seq![b'a', b'/', b'.', b'.', b'/', b'b']);
            assert(path_scan_bad(seq![b'a', b'/', b'.', b'.'])) by (compute);
            lemma_path_scan_bad_matches_forbidden(seq![b'a', b'/', b'.', b'.']);
        }
        runtime_assert(start_bad);
        runtime_assert(middle_bad);
        runtime_assert(end_bad);
    }

    /// pdd_spot: a backslash-delimited parent segment is also rejected.
    #[test]
    fn spot_backslash_parent_segment_rejected() {
        let input: &[u8] = &[b'a', b'\\', b'.', b'.', b'\\', b'b'];
        let bad = has_forbidden_path_bytes_or_parent_segment(input);
        proof {
            assert(path_scan_bad(seq![b'a', b'\\', b'.', b'.', b'\\', b'b'])) by (compute);
            lemma_path_scan_bad_matches_forbidden(seq![b'a', b'\\', b'.', b'.', b'\\', b'b']);
        }
        runtime_assert(bad);
    }

    /// pdd_refute: `".."` cannot be accepted as a safe project name.
    #[cfg(pdd_refute = "dotdot_project_name_accepted")]
    #[test]
    fn refute_dotdot_project_name_accepted() {
        let input: &[u8] = &[b'.', b'.'];
        let ok = is_safe_project_name_bytes(input);
        runtime_assert(ok);
    }

    /// pdd_refute: a parent path segment cannot be accepted.
    #[cfg(pdd_refute = "parent_segment_path_accepted")]
    #[test]
    fn refute_parent_segment_path_accepted() {
        let input: &[u8] = &[b'a', b'/', b'.', b'.', b'/', b'b'];
        let bad = has_forbidden_path_bytes_or_parent_segment(input);
        runtime_assert(!bad);
    }

    } // verus!
}
