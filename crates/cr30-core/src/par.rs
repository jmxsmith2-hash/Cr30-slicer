//! Doing many independent pieces of work on all the processor's cores.
//!
//! Each call starts its own threads and ends them before returning. Threads
//! take the next few items as they finish, so uneven work evens out, and the
//! results always come back in the order of the items, whatever order they
//! were done in. A call made from inside another runs on its own thread.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

thread_local! {
    static WORKING: Cell<bool> = const { Cell::new(false) };
}

fn cores() -> usize {
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CORES.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// `f(0)`, `f(1)`, … `f(n - 1)`.
pub(crate) fn map_range<U: Send>(n: usize, f: impl Fn(usize) -> U + Sync) -> Vec<U> {
    let threads = cores().min(n);
    if threads < 2 || WORKING.get() {
        return (0..n).map(f).collect();
    }
    // Small enough that no thread is left with a long tail, large enough that
    // they don't queue for the counter.
    let step = (n / (threads * 32)).max(1);
    let next = AtomicUsize::new(0);
    let work = || {
        WORKING.set(true);
        let mut done = Vec::new();
        loop {
            let from = next.fetch_add(step, Ordering::Relaxed);
            if from >= n {
                return done;
            }
            done.push((from, (from..n.min(from + step)).map(&f).collect::<Vec<U>>()));
        }
    };
    let mut runs: Vec<(usize, Vec<U>)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
    });
    runs.sort_unstable_by_key(|r| r.0);
    let mut out = Vec::with_capacity(n);
    for (_, mut run) in runs {
        out.append(&mut run);
    }
    out
}

/// `f(index, item)` for every item.
pub(crate) fn map<T: Sync, U: Send>(items: &[T], f: impl Fn(usize, &T) -> U + Sync) -> Vec<U> {
    map_range(items.len(), |i| f(i, &items[i]))
}

/// Like [`map`], handing each item over to `f`.
pub(crate) fn map_owned<T: Send, U: Send>(items: Vec<T>, f: impl Fn(usize, T) -> U + Sync) -> Vec<U> {
    // Each slot is taken once, by whichever thread gets its number.
    let slots: Vec<Mutex<Option<T>>> = items.into_iter().map(|t| Mutex::new(Some(t))).collect();
    map_range(slots.len(), |i| {
        let item = slots[i].lock().ok().and_then(|mut slot| slot.take()).expect("each item is taken once");
        f(i, item)
    })
}

/// Sort, using the cores for long lists. Equal items may change places.
pub(crate) fn sort<T: Ord + Copy + Send + Sync>(items: &mut Vec<T>) {
    let parts = cores();
    if parts < 2 || items.len() < 1 << 16 || WORKING.get() {
        items.sort_unstable();
        return;
    }
    // Sort a part on each core, then merge the parts two at a time.
    let mut width = items.len().div_ceil(parts);
    std::thread::scope(|s| {
        for part in items.chunks_mut(width) {
            s.spawn(|| part.sort_unstable());
        }
    });
    let mut other = items.clone();
    while width < items.len() {
        std::thread::scope(|s| {
            for (from, into) in items.chunks(2 * width).zip(other.chunks_mut(2 * width)) {
                s.spawn(move || merge(from, width.min(from.len()), into));
            }
        });
        std::mem::swap(items, &mut other);
        width *= 2;
    }
}

/// Merge the sorted `from[..middle]` and `from[middle..]` into `into`.
fn merge<T: Ord + Copy>(from: &[T], middle: usize, into: &mut [T]) {
    let (mut a, mut b) = (0, middle);
    for slot in into {
        let first = b >= from.len() || (a < middle && from[a] <= from[b]);
        *slot = if first { from[a] } else { from[b] };
        if first {
            a += 1;
        } else {
            b += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_keep_the_order_of_the_items() {
        for n in [0, 1, 2, 3, 100, 10_007] {
            // Uneven work, so threads finish out of turn.
            let got = map_range(n, |i| {
                let spin = (i * 7919) % 101;
                (0..spin * 20).fold(i, |a, _| std::hint::black_box(a))
            });
            assert_eq!(got, (0..n).collect::<Vec<_>>());
        }
        let words = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(map(&words, |i, w| format!("{i}{w}")), ["0a", "1b", "2c"]);
        assert_eq!(map_owned(words, |i, w| w + &i.to_string()), ["a0", "b1", "c2"]);
    }

    #[test]
    fn calls_inside_calls_work() {
        let got = map_range(50, |i| map_range(50, move |j| i * j).iter().sum::<usize>());
        assert_eq!(got[2], 2 * 49 * 50 / 2);
    }

    #[test]
    fn a_panic_reaches_the_caller() {
        let r = std::panic::catch_unwind(|| map_range(100, |i| assert!(i != 57, "boom")));
        assert!(r.is_err());
    }

    #[test]
    fn sorts_like_the_standard_sort() {
        let mut x = 0x9E37_79B9u64;
        for n in [0, 1, 1000, (1 << 16) - 1, 1 << 16, 200_003, 1 << 19] {
            let mut items: Vec<(u64, u32)> = (0..n)
                .map(|i| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x % 5000, i as u32)
                })
                .collect();
            let mut want = items.clone();
            want.sort_unstable();
            sort(&mut items);
            assert_eq!(items, want, "{n}");
        }
    }
}
