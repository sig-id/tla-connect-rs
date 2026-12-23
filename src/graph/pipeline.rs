//! Work shared among threads that finds more work, with its results taken in order.
//!
//! The threads live as long as the work does and none waits for a round to end: one that
//! is held up, by a hard item or by another program on its core, holds up only what
//! cannot go on without it. An item handed out is a place in a line, and what came of it
//! is taken at that place, so what is made of the results is what one thread makes.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread;

/// The most items a thread takes at a time.
const CHUNK: usize = 16;
/// How many chunks for each thread may be handed out before the first of them is taken in.
/// It bounds the results that wait behind a slow one.
const CHUNKS_PER_THREAD: usize = 8;

struct Line<T, R, S, E> {
    /// Items no thread has yet, in order.
    queue: VecDeque<T>,
    /// The chunks handed out and not taken in, in order: `None` where one is worked on.
    out: VecDeque<Option<R>>,
    /// How many chunks were taken in, which is the place of the first of `out`.
    taken: usize,
    /// What the results are taken into; away while a thread does it.
    sink: Option<S>,
    failed: Option<E>,
    stop: bool,
}

struct Shared<T, R, S, E> {
    line: Mutex<Line<T, R, S, E>>,
    /// The line has more to do, or is done.
    moved: Condvar,
}

impl<T, R, S, E> Shared<T, R, S, E> {
    fn lock(&self) -> MutexGuard<'_, Line<T, R, S, E>> {
        self.line.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Stops the other threads when the work of this one panics: they would wait for its
/// result for ever.
struct StopOnPanic<'a, T, R, S, E>(&'a Shared<T, R, S, E>);

impl<T, R, S, E> Drop for StopOnPanic<'_, T, R, S, E> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.lock().stop = true;
            self.0.moved.notify_all();
        }
    }
}

/// Does `work` on every item, on `threads` threads, and has `take` put each result into
/// `sink`, in the order of the items. `take` gives the items that were found, which go to
/// the end of the line; an error of it ends all. A panic of the work is a panic of the
/// caller, as it is on one thread.
pub(super) fn in_order<T: Send, R: Send, S: Send, E: Send>(
    threads: usize,
    items: Vec<T>,
    sink: S,
    work: impl Fn(Vec<T>) -> R + Sync,
    take: impl Fn(&mut S, R) -> Result<Vec<T>, E> + Sync,
) -> Result<S, E> {
    let threads = threads.max(1);
    let shared = Shared {
        line: Mutex::new(Line {
            queue: items.into(),
            out: VecDeque::new(),
            taken: 0,
            sink: Some(sink),
            failed: None,
            stop: false,
        }),
        moved: Condvar::new(),
    };
    let run = || {
        let _guard = StopOnPanic(&shared);
        let mut line = shared.lock();
        while !line.stop {
            // What is ready is taken in first: it is what makes more work.
            if matches!(line.out.front(), Some(Some(_))) {
                if let Some(mut sink) = line.sink.take() {
                    let result = line.out.front_mut().and_then(Option::take);
                    drop(line);
                    let found = result.map(|result| take(&mut sink, result)).transpose();
                    line = shared.lock();
                    line.out.pop_front();
                    line.taken += 1;
                    line.sink = Some(sink);
                    match found {
                        Ok(found) => line.queue.extend(found.into_iter().flatten()),
                        Err(error) => {
                            line.failed = Some(error);
                            line.stop = true;
                        }
                    }
                    shared.moved.notify_all();
                    continue;
                }
            }
            if !line.queue.is_empty() && line.out.len() < threads * CHUNKS_PER_THREAD {
                // Few items are shared out singly, so that no thread is left without.
                let count = (line.queue.len() / threads).clamp(1, CHUNK);
                let chunk = line.queue.drain(..count).collect();
                let place = line.taken + line.out.len();
                line.out.push_back(None);
                drop(line);
                let result = work(chunk);
                line = shared.lock();
                // Nothing is taken in past a chunk that is still out, so its place is there.
                let at = place - line.taken;
                line.out[at] = Some(result);
                continue;
            }
            if line.queue.is_empty() && line.out.is_empty() {
                line.stop = true;
                shared.moved.notify_all();
                break;
            }
            line = shared.moved.wait(line).unwrap_or_else(|e| e.into_inner());
        }
    };
    thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(run)).collect();
        run();
        for other in others {
            if let Err(panic) = other.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
    let line = shared.line.into_inner().unwrap_or_else(|e| e.into_inner());
    match (line.failed, line.sink) {
        (Some(error), _) => Err(error),
        (None, Some(sink)) => Ok(sink),
        (None, None) => unreachable!("a thread that takes a result in gives the sink back"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Each number below 2,000 finds two more, and some take long.
    fn tree(threads: usize, limit: usize) -> Result<Vec<u32>, usize> {
        in_order(
            threads,
            vec![0u32],
            Vec::new(),
            |chunk| {
                if chunk.iter().any(|n| n % 97 == 0) {
                    thread::sleep(Duration::from_micros(300));
                }
                chunk
            },
            |seen, chunk| {
                let mut found = Vec::new();
                for n in chunk {
                    if seen.len() == limit {
                        return Err(seen.len());
                    }
                    seen.push(n);
                    found.extend([2 * n + 1, 2 * n + 2].into_iter().filter(|n| *n < 2_000));
                }
                Ok(found)
            },
        )
    }

    #[test]
    fn results_are_taken_in_the_order_of_one_thread() {
        let one: Vec<u32> = (0..2_000).collect();
        for threads in [0, 1, 2, 7, 40] {
            assert_eq!(tree(threads, usize::MAX), Ok(one.clone()), "{threads}");
        }
    }

    #[test]
    fn an_error_ends_all() {
        for threads in [1, 2, 7] {
            assert_eq!(tree(threads, 700), Err(700));
        }
    }

    #[test]
    fn a_panic_of_the_work_is_passed_on_from_any_thread() {
        for threads in [1, 2, 8] {
            for bad in [0, 3, 500, 1_999] {
                let run = || {
                    let work = |chunk: Vec<u32>| assert!(!chunk.contains(&bad), "of the work");
                    in_order(threads, (0..2_000).collect(), (), work, |(), ()| {
                        Ok::<_, ()>(vec![])
                    })
                };
                let panic = std::panic::catch_unwind(run).expect_err("a panic");
                assert!(panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or(panic.downcast_ref::<&str>().copied())
                    .is_some_and(|text| text.contains("of the work")));
            }
        }
    }
}
