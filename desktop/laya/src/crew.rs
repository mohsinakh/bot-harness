//! A few threads that share one piece of work after another. Starting a thread for every matrix product would take longer
//! than the product, so the crew stays awake for as long as one text is read (a few milliseconds) and then goes home.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::{Acquire, Relaxed, Release, SeqCst}};

type Work<'a> = &'a (dyn Fn(usize) + Sync);

pub struct Crew {
    others: usize,
    /// Counts the pieces of work. A new number means: look at `work`.
    round: AtomicUsize,
    /// None: go home.
    work: UnsafeCell<Option<(Work<'static>, usize)>>,
    next: AtomicUsize,
    finished: AtomicUsize,
    failed: AtomicBool,
}

// SAFETY: `work` is only written while every other thread waits for the next round (see `share`).
unsafe impl Sync for Crew {}

/// Sends the crew home, also when the work panics. Otherwise the threads would wait forever.
struct Home<'a>(&'a Crew);
impl Drop for Home<'_> {
    fn drop(&mut self) {
        self.0.begin(None);
    }
}

impl Crew {
    /// Runs `job` with a crew of `size` threads, this one included.
    pub fn with<T>(size: usize, job: impl FnOnce(&Crew) -> T) -> T {
        let crew = Crew { others: size.max(1) - 1, round: AtomicUsize::new(0), work: UnsafeCell::new(None), next: AtomicUsize::new(0),
            finished: AtomicUsize::new(0), failed: AtomicBool::new(false) };
        std::thread::scope(|s| {
            for _ in 0..crew.others {
                s.spawn(|| crew.wait_and_help());
            }
            let _home = Home(&crew);
            job(&crew)
        })
    }

    /// How many threads there are, with the caller's own.
    pub fn size(&self) -> usize {
        self.others + 1
    }

    /// Calls `work` once for each number below `count`, on all threads, and returns when all calls are done.
    pub fn share(&self, count: usize, work: Work) {
        if self.others == 0 || count < 2 {
            return (0..count).for_each(work);
        }
        // SAFETY: the threads use `work` only until `finished` reaches their number, and this function waits for that.
        let work = unsafe { std::mem::transmute::<Work<'_>, Work<'static>>(work) };
        self.next.store(0, Relaxed);
        self.finished.store(0, Relaxed);
        self.begin(Some((work, count)));
        let mine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.help(work, count)));
        pause_until(|| self.finished.load(Acquire) == self.others);
        if let Err(e) = mine {
            std::panic::resume_unwind(e);
        }
        assert!(!self.failed.load(SeqCst), "a thread of the crew failed");
    }

    fn begin(&self, work: Option<(Work<'static>, usize)>) {
        // SAFETY: all other threads wait for `round` to change and look at `work` only after that.
        unsafe { *self.work.get() = work };
        self.round.fetch_add(1, Release);
    }

    fn help(&self, work: Work, count: usize) {
        loop {
            let i = self.next.fetch_add(1, Relaxed);
            if i >= count {
                return;
            }
            work(i);
        }
    }

    fn wait_and_help(&self) {
        let mut seen = 0;
        loop {
            pause_until(|| self.round.load(Acquire) != seen);
            seen += 1;
            // SAFETY: `begin` wrote it before it changed `round`, and does not write again before this thread is finished.
            let Some((work, count)) = (unsafe { *self.work.get() }) else { return };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.help(work, count))).is_err() {
                self.failed.store(true, SeqCst);
                self.next.store(count, SeqCst);
            }
            self.finished.fetch_add(1, Release);
        }
    }
}

/// Looks again and again: the wait is mostly shorter than going to sleep. On a busy computer it lets others in.
fn pause_until(ready: impl Fn() -> bool) {
    let mut looks = 0u32;
    while !ready() {
        looks += 1;
        if looks < 20_000 { std::hint::spin_loop() } else { std::thread::yield_now() }
    }
}

/// Lets several threads write to different parts of one slice.
pub struct Shared<T>(*mut T, usize);
// SAFETY: whoever calls `part` promises that no two threads get the same numbers.
unsafe impl<T: Send> Sync for Shared<T> {}

impl<T> Shared<T> {
    pub fn new(all: &mut [T]) -> Shared<T> {
        Shared(all.as_mut_ptr(), all.len())
    }
    /// Where a part starts. It is checked to be inside.
    pub fn place(&self, from: usize, length: usize) -> *mut T {
        assert!(from + length <= self.1);
        self.0.wrapping_add(from)
    }
    /// # Safety
    /// No other thread may use any number of this part at the same time.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn part(&self, from: usize, length: usize) -> &mut [T] {
        std::slice::from_raw_parts_mut(self.place(from, length), length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_done_once() {
        for size in [1, 2, 4] {
            let mut done = vec![0u32; 1000];
            Crew::with(size, |crew| {
                for _ in 0..200 {
                    let all = Shared::new(&mut done);
                    crew.share(1000, &|i| unsafe { all.part(i, 1)[0] += 1 });
                }
            });
            assert!(done.iter().all(|n| *n == 200));
        }
    }

    #[test]
    fn a_failure_is_passed_on() {
        let run = || Crew::with(3, |crew| crew.share(50, &|i| assert!(i != 20)));
        assert!(std::panic::catch_unwind(run).is_err());
    }
}
