use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Serialize scans without blocking reads of already completed reports.
pub struct ReportCache<K, V> {
    entries: Mutex<VecDeque<(K, Instant, Arc<V>)>>,
    scan: Mutex<()>,
    capacity: usize,
    ttl: Duration,
}

impl<K: PartialEq, V> ReportCache<K, V> {
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            scan: Mutex::new(()),
            capacity,
            ttl,
        }
    }

    fn lookup(&self, key: &K, requested_at: Instant, force: bool) -> Result<Option<Arc<V>>, String> {
        let entries = self.entries.lock().map_err(|_| "Report cache unavailable")?;
        Ok(entries.iter().find_map(|(k, built_at, result)| {
            (k == key && (*built_at >= requested_at || (!force && built_at.elapsed() < self.ttl)))
                .then(|| Arc::clone(result))
        }))
    }

    pub fn get_or_build(
        &self,
        key: K,
        requested_at: Instant,
        force: bool,
        build: impl FnOnce() -> V,
    ) -> Result<Arc<V>, String> {
        if let Some(hit) = self.lookup(&key, requested_at, force)? {
            return Ok(hit);
        }
        let _scan = self.scan.lock().map_err(|_| "Report scan unavailable")?;
        // Another window may have completed the same scan while we waited.
        if let Some(hit) = self.lookup(&key, requested_at, force)? {
            return Ok(hit);
        }
        let result = Arc::new(build());
        let mut entries = self.entries.lock().map_err(|_| "Report cache unavailable")?;
        entries.retain(|(k, _, _)| k != &key);
        if entries.len() == self.capacity {
            entries.pop_front();
        }
        entries.push_back((key, Instant::now(), result.clone()));
        Ok(result)
    }

    pub fn latest(&self) -> Option<Arc<V>> {
        self.entries
            .lock()
            .ok()?
            .back()
            .map(|(_, _, v)| v.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            atomic::{AtomicUsize, Ordering},
            Barrier,
        },
        thread,
    };

    #[test]
    fn concurrent_windows_share_one_scan_and_manual_refresh_still_works() {
        let cache = ReportCache::new(1, Duration::from_secs(30));
        let builds = AtomicUsize::new(0);
        let barrier = Barrier::new(4);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let request = Instant::now();
                    barrier.wait();
                    let value = cache
                        .get_or_build((), request, true, || builds.fetch_add(1, Ordering::Relaxed))
                        .unwrap();
                    assert_eq!(*value, 0);
                });
            }
        });
        assert_eq!(builds.load(Ordering::Relaxed), 1);
        assert_eq!(
            *cache.get_or_build((), Instant::now(), false, || 9).unwrap(),
            0
        );
        assert_eq!(
            *cache.get_or_build((), Instant::now(), true, || 1).unwrap(),
            1
        );
    }

    #[test]
    fn completed_report_remains_readable_during_an_unrelated_scan() {
        let cache = ReportCache::new(2, Duration::from_secs(60));
        cache.get_or_build(1, Instant::now(), false, || 11).unwrap();
        let (ready, started) = std::sync::mpsc::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                cache.get_or_build(2, Instant::now(), false, move || {
                    ready.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(3)).unwrap();
                    22
                }).unwrap()
            });
            started.recv().unwrap();
            assert_eq!(*cache.latest().unwrap(), 11);
            assert_eq!(*cache.get_or_build(1, Instant::now(), false, || 0).unwrap(), 11);
            resume.send(()).unwrap();
        });
        assert_eq!(*cache.latest().unwrap(), 22);
    }

    #[test]
    fn reports_expire_and_the_number_of_retained_filters_is_bounded() {
        let cache = ReportCache::new(2, Duration::ZERO);
        let request = Instant::now();
        for key in 0..3 {
            cache.get_or_build(key, request, false, || key).unwrap();
        }
        assert_eq!(*cache.get_or_build(0, request, false, || 5).unwrap(), 5);
        // A later request must be distinguishable even on a coarse system clock.
        let later = Instant::now() + Duration::from_millis(1);
        assert_eq!(
            *cache.get_or_build(0, later, false, || 6).unwrap(),
            6
        );
    }
}
