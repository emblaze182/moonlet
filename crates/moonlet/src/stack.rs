//! A guard on how much of the Rust stack the engine uses.
//!
//! The parser, the compiler and nested host calls recurse. Each is limited
//! in levels, as C Lua is, but how many bytes a level takes depends on the
//! build (a debug build takes about ten times more), so the engine also
//! measures: the distance between the address of a local variable where
//! the host first called in and one where it is now. This is plain safe
//! Rust; the address is only compared, never used.

/// The most stack the engine may use below the host's call into it.
pub(crate) const STACK_BUDGET: usize = 1 << 20;

/// Where the host called in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StackGuard {
    base: usize,
}

#[inline(always)]
fn here() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

impl StackGuard {
    /// A guard whose base is the caller's frame.
    #[inline(always)]
    pub(crate) fn new() -> Self {
        StackGuard { base: here() }
    }

    /// Bytes of stack used since the base.
    #[inline(always)]
    pub(crate) fn used(&self) -> usize {
        self.base.abs_diff(here())
    }

    /// Whether the budget is spent.
    #[inline(always)]
    pub(crate) fn exhausted(&self) -> bool {
        self.used() > STACK_BUDGET
    }
}
