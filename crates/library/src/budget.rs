//! Running memory-hungry jobs in parallel within a memory budget.

use parking_lot::{Condvar, Mutex};

/// Memory that running jobs may hold together.
struct Budget {
    limit: u64,
    used: Mutex<u64>,
    freed: Condvar,
}

/// A job's share of a [`Budget`], given back when dropped (also when the job panics).
struct Share<'a> {
    budget: &'a Budget,
    cost: u64,
}

impl Budget {
    /// Wait until `cost` fits. A job larger than the whole budget waits until it can run alone.
    fn take(&self, cost: u64) -> Share<'_> {
        let mut used = self.used.lock();
        while *used > 0 && used.saturating_add(cost) > self.limit {
            self.freed.wait(&mut used);
        }
        *used = used.saturating_add(cost);
        Share { budget: self, cost }
    }
}

impl Drop for Share<'_> {
    fn drop(&mut self) {
        let mut used = self.budget.used.lock();
        *used = used.saturating_sub(self.cost);
        self.budget.freed.notify_all();
    }
}

/// Run `job` on every item, in order, on all threads of `pool`, starting an item only when its
/// `cost` fits in what the running ones leave of `limit`.
///
/// Every pool thread takes one item at a time from a shared queue. A parallel iterator would not
/// do: a thread that waits inside a job (`rayon::join`) may steal another whole item from it and
/// hold both in memory.
pub(crate) fn for_each<T: Sync>(
    pool: &rayon::ThreadPool,
    items: &[T],
    limit: u64,
    cost: impl Fn(&T) -> u64 + Sync,
    job: impl Fn(&T) + Sync,
) {
    let budget = Budget { limit, used: Mutex::new(0), freed: Condvar::new() };
    let queue = Mutex::new(items.iter());
    pool.broadcast(|_| loop {
        let (item, _share) = {
            // Held while waiting for memory, so later small items do not overtake a large one.
            let mut queue = queue.lock();
            let Some(item) = queue.next() else { return };
            (item, budget.take(cost(item)))
        };
        job(item);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn jobs_stay_within_the_budget_and_all_run() {
        // Costs around a budget of 10, two of them larger than all of it.
        let items: Vec<u64> = vec![3, 4, 25, 1, 6, 6, 2, 11, 5, 5, 1, 1, 9, 3, 3];
        let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
        let running = Mutex::new(Vec::<u64>::new());
        let (seen, together) = (Mutex::new(Vec::new()), Mutex::new(0));
        for_each(
            &pool,
            &items,
            10,
            |c| *c,
            |c| {
                {
                    let mut r = running.lock();
                    r.push(*c);
                    assert!(r.len() == 1 || r.iter().sum::<u64>() <= 10, "running together: {r:?}");
                    let mut most = together.lock();
                    *most = r.len().max(*most);
                }
                // The analysis splits its work like this; waiting must not start another item.
                rayon::join(
                    || std::thread::sleep(Duration::from_millis(2)),
                    || std::thread::sleep(Duration::from_millis(8)),
                );
                let mut r = running.lock();
                let at = r.iter().position(|x| x == c).unwrap();
                r.swap_remove(at);
                seen.lock().push(*c);
            },
        );
        let (mut seen, mut all) = (seen.into_inner(), items);
        seen.sort_unstable();
        all.sort_unstable();
        assert_eq!(seen, all);
        assert!(*together.lock() > 1, "small jobs run in parallel");
    }
}
