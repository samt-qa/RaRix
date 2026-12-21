//! Guards against what a hostile archive can claim: sizes that wrap around, data that "ends"
//! before it starts, and memory that isn't there.

use std::io::{self, ErrorKind};

use crate::error::{Error, Result};

/// No member is bigger than this (1 PB): sums of a few sizes then stay far from wrapping.
pub(crate) const MAX_MEMBER: u64 = 1 << 50;

/// Sum that stays at the top instead of wrapping around.
pub(crate) fn total(sizes: impl Iterator<Item = u64>) -> u64 {
    sizes.fold(0, u64::saturating_add)
}

/// Skips the `size` data bytes after a header at `pos`; returns the position behind them. A size
/// that leads backwards would have the same header read again for ever.
pub(crate) fn skip_data<R: io::Read + io::Seek>(f: &mut io::BufReader<R>, pos: u64, size: u64) -> Result<u64> {
    let bad = || Error::Corrupt("packed size");
    let end = pos.checked_add(size).filter(|e| i64::try_from(*e).is_ok()).ok_or_else(bad)?;
    f.seek_relative(i64::try_from(size).map_err(|_| bad())?)?;
    Ok(end)
}

/// `n` zero bytes, or an error when the system can't provide them (a `vec!` would end the whole
/// program). Like `vec!`, untouched pages cost nothing.
pub(crate) fn zeroed(n: usize) -> io::Result<Vec<u8>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    let full = || io::Error::new(ErrorKind::OutOfMemory, "not enough memory for this archive's dictionary");
    let layout = std::alloc::Layout::array::<u8>(n).map_err(|_| full())?;
    // SAFETY: the layout is not empty; the pointer comes from the global allocator with the
    // layout of a byte vector of capacity `n`, and all `n` bytes are initialized
    unsafe {
        let p = std::alloc::alloc_zeroed(layout);
        if p.is_null() { Err(full()) } else { Ok(Vec::from_raw_parts(p, n, n)) }
    }
}

/// Runs `f`, turning a panic into an error: other threads wait for this one's result.
pub(crate) fn no_panic<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Err(Error::Corrupt("the decoder failed on this data")))
}
