//! Work shared among threads, with its results in the order of the work.

use std::sync::Mutex;
use std::thread;

/// One thread for each core this process may use.
pub(super) fn available_threads() -> usize {
    thread::available_parallelism().map_or(1, usize::from)
}

/// Does `work` on each item, on up to `threads` threads, and gives the results in the order
/// of the items. A panic of the work is a panic of the caller, as it is on one thread.
pub(super) fn in_parallel<T: Send, R: Send>(
    threads: usize,
    items: Vec<T>,
    work: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let threads = threads.min(items.len());
    if threads <= 1 {
        return items.into_iter().map(work).collect();
    }
    let count = items.len();
    let queue = Mutex::new(items.into_iter().enumerate());
    let run = || {
        let mut done = Vec::new();
        loop {
            // A thread holds the lock only to take an item, which cannot panic.
            let next = queue.lock().unwrap_or_else(|e| e.into_inner()).next();
            let Some((at, item)) = next else {
                return done;
            };
            done.push((at, work(item)));
        }
    };
    let mut results: Vec<Option<R>> = (0..count).map(|_| None).collect();
    thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(run)).collect();
        let mut keep = |done: Vec<(usize, R)>| {
            for (at, result) in done {
                results[at] = Some(result);
            }
        };
        keep(run());
        for other in others {
            match other.join() {
                Ok(done) => keep(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
    results.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_come_in_the_order_of_the_work() {
        for threads in [0, 1, 2, 7, 100] {
            let results = in_parallel(threads, (0..50).collect(), |n: u32| n * 2);
            assert_eq!(results, (0..50).map(|n| n * 2).collect::<Vec<_>>());
        }
        assert!(in_parallel(4, Vec::<u32>::new(), |n| n).is_empty());
    }

    #[test]
    #[should_panic(expected = "of the work")]
    fn a_panic_of_the_work_is_passed_on() {
        in_parallel(4, (0..50).collect(), |n: u32| {
            assert!(n != 40, "of the work")
        });
    }
}
