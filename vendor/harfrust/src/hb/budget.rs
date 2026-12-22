//! A caller-set limit on the work and glyphs that shaping may spend. Added by Zonda.
//!
//! A small font can describe an almost endless amount of work, because its lookups, subtables and
//! rules may all share the same bytes. `hb_buffer_t::max_ops` does not count that work, and
//! `hb_buffer_t::max_len` starts again for every run. The limit here covers everything shaped on
//! this thread inside [`with_budget`]. Outside it there is no limit, so other callers see no
//! change.

use core::cell::Cell;

#[derive(Clone, Copy)]
struct Budget {
    limited: bool,
    exhausted: bool,
    work: u64,
    glyphs: usize,
}

const UNLIMITED: Budget = Budget {
    limited: false,
    exhausted: false,
    work: 0,
    glyphs: usize::MAX,
};

std::thread_local! {
    static BUDGET: Cell<Budget> = const { Cell::new(UNLIMITED) };
}

/// What shaping used inside [`with_budget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spent {
    /// Units of work: about one per subtable, rule or glyph visited.
    pub work: u64,
    /// Glyphs produced.
    pub glyphs: usize,
    /// Whether shaping stopped early because the budget ran out. Its output is then incomplete and
    /// must be thrown away.
    pub exhausted: bool,
}

/// Runs `shape` with at most `work` units of work and `glyphs` glyphs for all the text it shapes.
pub fn with_budget<R>(work: u64, glyphs: usize, shape: impl FnOnce() -> R) -> (R, Spent) {
    struct Restore(Budget);
    impl Drop for Restore {
        fn drop(&mut self) {
            BUDGET.set(self.0);
        }
    }

    let _restore = Restore(BUDGET.replace(Budget {
        limited: true,
        exhausted: false,
        work,
        glyphs,
    }));
    let result = shape();
    let left = BUDGET.get();
    let spent = Spent {
        work: work - left.work,
        glyphs: glyphs - left.glyphs,
        exhausted: left.exhausted,
    };
    (result, spent)
}

/// Takes `units` of work, or returns false when the budget has run out.
#[inline]
pub(crate) fn spend(units: usize) -> bool {
    let mut budget = BUDGET.get();
    if !budget.limited {
        return true;
    }
    if budget.exhausted {
        return false;
    }
    match budget.work.checked_sub(units as u64) {
        Some(work) => budget.work = work,
        None => budget.exhausted = true,
    }
    BUDGET.set(budget);
    !budget.exhausted
}

/// Stops all further shaping in this budget.
#[cold]
pub(crate) fn exhaust() {
    let mut budget = BUDGET.get();
    budget.exhausted = budget.limited;
    BUDGET.set(budget);
}

pub(crate) fn is_limited() -> bool {
    BUDGET.get().limited
}

pub(crate) fn is_exhausted() -> bool {
    BUDGET.get().exhausted
}

/// How many more glyphs may be produced.
pub(crate) fn glyphs_left() -> usize {
    BUDGET.get().glyphs
}

pub(crate) fn spend_glyphs(count: usize) {
    let mut budget = BUDGET.get();
    if budget.limited {
        budget.glyphs = budget.glyphs.saturating_sub(count);
        BUDGET.set(budget);
    }
}
