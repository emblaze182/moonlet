//! Coverage for the fuzzer (`crates/moonlet-fuzz`), with the `coverage`
//! feature: the engine records the sites it passes (instructions, library
//! functions, error messages, collector events) as edges in a map, and
//! the fuzzer keeps the inputs that reach new ones. Without the
//! feature every function here is empty and costs nothing.

/// Records that `site` was reached.
#[inline(always)]
pub(crate) fn hit(site: u64) {
    #[cfg(feature = "coverage")]
    map::hit(site);
    #[cfg(not(feature = "coverage"))]
    let _ = site;
}

/// Records a site named by a string.
#[inline(always)]
pub(crate) fn hit_str(site: &str) {
    #[cfg(feature = "coverage")]
    map::hit(fnv(site.as_bytes()));
    #[cfg(not(feature = "coverage"))]
    let _ = site;
}

/// Records an error message, by its shape: digits and quoted names do not
/// make a new site.
#[inline(always)]
pub(crate) fn hit_message(msg: &str) {
    #[cfg(feature = "coverage")]
    {
        let mut shape = Vec::with_capacity(msg.len());
        let mut quoted = false;
        for &b in msg.as_bytes() {
            match b {
                b'\'' => {
                    quoted = !quoted;
                    shape.push(b);
                }
                _ if quoted => {}
                b'0'..=b'9' => {}
                _ => shape.push(b),
            }
        }
        map::hit(fnv(&shape));
    }
    #[cfg(not(feature = "coverage"))]
    let _ = msg;
}

/// Records which instruction runs, or is compiled.
#[inline(always)]
pub(crate) fn hit_op(op: &crate::proto::Op) {
    hit_kind(op);
}

/// Records which variant of an enum (an instruction, a token) is met.
#[inline(always)]
pub(crate) fn hit_kind<T>(v: &T) {
    #[cfg(feature = "coverage")]
    {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(v).hash(&mut h);
        map::hit(h.finish());
    }
    #[cfg(not(feature = "coverage"))]
    let _ = v;
}

#[cfg(feature = "coverage")]
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(feature = "coverage")]
mod map {
    use std::cell::{Cell, RefCell};

    pub(crate) const SIZE: usize = 1 << 16;

    thread_local! {
        static HITS: RefCell<Vec<u8>> = RefCell::new(vec![0; SIZE]);
        static PREV: Cell<u64> = const { Cell::new(0) };
    }

    #[inline(never)]
    pub(crate) fn hit(site: u64) {
        let prev = PREV.with(|p| p.replace(site >> 1));
        let i = ((site ^ prev) as usize) & (SIZE - 1);
        HITS.with(|h| {
            if let Some(c) = h.borrow_mut().get_mut(i) {
                *c = c.saturating_add(1);
            }
        });
    }

    /// The map since the last call, which starts again empty.
    pub(crate) fn take() -> Vec<u8> {
        PREV.with(|p| p.set(0));
        HITS.with(|h| std::mem::replace(&mut *h.borrow_mut(), vec![0; SIZE]))
    }
}

/// For the fuzzer: the coverage map since the last call (hit counts per
/// edge), which starts again empty. Only with the `coverage` feature.
#[cfg(feature = "coverage")]
#[doc(hidden)]
pub fn take_coverage() -> Vec<u8> {
    map::take()
}
