//! OI9: the rowid vector. Rowids are stored as u32 when every rowid fits,
//! in fixed chunks so growth never copies what is already read, and every
//! chunk is charged to one router-wide byte budget.
//! Caveat (F4): a rowid names a row only until the row is deleted, its rowid is
//! reused, or VACUUM renumbers the table. The vector cannot see that; the
//! entry's data_version and file-identity checks (OI2) are what catch it.
//! Caveat (F5): the build's ORDER BY may spill to a temp file as large as the
//! sorted rowids; that spill is not charged to this budget.
use super::registry;
use std::sync::atomic::{AtomicUsize, Ordering};

const CHUNK: usize = 65_536;
pub(super) const BUDGET: usize = 256 << 20;
static USED: AtomicUsize = AtomicUsize::new(0);

enum Store {
    Narrow(Vec<Vec<u32>>),
    Wide(Vec<Vec<i64>>),
}

/// The vector would exceed its cap or the router budget.
#[derive(Debug)]
pub(super) struct Full;

pub(super) struct Rowids {
    store: Store,
    len: usize,
    bytes: usize,
    cap: usize,
}

impl Rowids {
    /// `span` is `(min(rowid), max(rowid))`; both are NULL on an empty table.
    pub(super) fn new(span: (Option<i64>, Option<i64>), cap: usize) -> Self {
        let narrow = match span {
            (Some(low), Some(high)) => low >= 0 && u32::try_from(high).is_ok(),
            _ => true,
        };
        let store = if narrow {
            Store::Narrow(Vec::new())
        } else {
            Store::Wide(Vec::new())
        };
        Self {
            store,
            len: 0,
            bytes: 0,
            cap,
        }
    }

    pub(super) fn push(&mut self, rowid: i64) -> Result<(), Full> {
        if self.len.is_multiple_of(CHUNK) {
            self.grow()?;
        }
        match &mut self.store {
            Store::Narrow(chunks) => last(chunks).push(u32::try_from(rowid).map_err(|_| Full)?),
            Store::Wide(chunks) => last(chunks).push(rowid),
        }
        self.len += 1;
        Ok(())
    }

    pub(super) fn get(&self, index: usize) -> i64 {
        let (chunk, slot) = (index / CHUNK, index % CHUNK);
        match &self.store {
            Store::Narrow(chunks) => i64::from(chunks[chunk][slot]),
            Store::Wide(chunks) => chunks[chunk][slot],
        }
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    fn grow(&mut self) -> Result<(), Full> {
        let size = match self.store {
            Store::Narrow(_) => CHUNK * 4,
            Store::Wide(_) => CHUNK * 8,
        };
        if self.bytes + size > self.cap || !reserve(size) {
            return Err(Full);
        }
        self.bytes += size;
        match &mut self.store {
            Store::Narrow(chunks) => chunks.push(Vec::with_capacity(CHUNK)),
            Store::Wide(chunks) => chunks.push(Vec::with_capacity(CHUNK)),
        }
        Ok(())
    }
}

impl Drop for Rowids {
    fn drop(&mut self) {
        USED.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

fn last<T>(chunks: &mut [Vec<T>]) -> &mut Vec<T> {
    let end = chunks.len() - 1;
    &mut chunks[end]
}

/// Evict least-recently-used vectors until `size` fits under the budget.
/// Caveat: a refused charge is visible to other threads until it is undone;
/// only one build grows a vector at a time (OI10), so nobody else is charging.
/// Caveat: eviction only unlists an entry; one pinned by an in-flight hit stays
/// charged until that hit ends, so the budget can refuse a build it would fit.
fn reserve(size: usize) -> bool {
    loop {
        let used = USED.fetch_add(size, Ordering::Relaxed);
        if used + size <= BUDGET {
            return true;
        }
        USED.fetch_sub(size, Ordering::Relaxed);
        if !registry::evict_lru() {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_and_wide_round_trip_across_chunks() {
        let mut narrow = Rowids::new((Some(1), Some(i64::from(u32::MAX))), BUDGET);
        let mut wide = Rowids::new((Some(-1), Some(5)), BUDGET);
        for index in 0..(CHUNK + 3) {
            narrow.push(index as i64 * 7).unwrap();
            wide.push(-(index as i64)).unwrap();
        }
        assert_eq!(narrow.get(CHUNK + 2), (CHUNK as i64 + 2) * 7);
        assert_eq!(wide.get(CHUNK + 1), -(CHUNK as i64 + 1));
        assert_eq!((narrow.bytes, wide.bytes), (CHUNK * 8, CHUNK * 16));
    }

    #[test]
    fn a_cap_refuses_the_chunk_that_would_cross_it() {
        let mut rowids = Rowids::new((None, None), CHUNK * 4);
        for index in 0..CHUNK {
            rowids.push(index as i64).unwrap();
        }
        assert!(rowids.push(0).is_err());
    }
}
