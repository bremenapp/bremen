//! Looks up GitHub's merge time of a merged PR whose observed output carried
//! none, off the host's request queue: one `gh pr view <url> --json mergedAt`
//! per PR, ever. Home asks with the PRs it shows and never waits. The store
//! keeps the answer, a time or none when gh is missing, signed out or fails,
//! so a later launch does not ask again; Home is told to refresh when a time
//! is found. One pass runs at a time and looks up its PRs in turn.
use app_core::Store;
use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

type LookUp = dyn Fn(&str) -> Option<i64> + Send + Sync;
type Changed = dyn Fn() + Send + Sync;

#[derive(Default)]
struct State {
    asked: BTreeSet<String>,
    queue: VecDeque<String>,
    running: bool,
}

pub(crate) struct MergeTimes {
    state: Arc<(Mutex<State>, Condvar)>,
    look_up: Arc<LookUp>,
    changed: Arc<Changed>,
}

impl Default for MergeTimes {
    fn default() -> Self {
        Self::new(
            |url| app_core::PullRequestTools::user().merge_time(url),
            crate::bridge::changed,
        )
    }
}

impl MergeTimes {
    pub(crate) fn new(
        look_up: impl Fn(&str) -> Option<i64> + Send + Sync + 'static,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Arc::default(),
            look_up: Arc::new(look_up),
            changed: Arc::new(changed),
        }
    }

    /// Asks for the merge times of `urls` not asked for since launch, and
    /// returns at once.
    pub(crate) fn request(&self, database: &Path, urls: impl IntoIterator<Item = String>) {
        let mut state = lock(&self.state);
        for url in urls {
            if state.asked.insert(url.clone()) {
                state.queue.push_back(url);
            }
        }
        if state.running || state.queue.is_empty() {
            return;
        }
        state.running = true;
        drop(state);
        let (shared, look_up, changed) = (
            self.state.clone(),
            self.look_up.clone(),
            self.changed.clone(),
        );
        let database = database.to_owned();
        thread::spawn(move || {
            // Ends the pass when the thread does, a panic included, so the
            // next request starts another.
            struct Finish(Arc<(Mutex<State>, Condvar)>);
            impl Drop for Finish {
                fn drop(&mut self) {
                    if let Ok(mut state) = self.0 .0.lock() {
                        state.running = false;
                    }
                    self.0 .1.notify_all();
                }
            }
            let _finish = Finish(shared.clone());
            if pass(&shared, &database, &*look_up) {
                changed();
            }
        });
    }

    /// Waits until no pass runs.
    #[cfg(test)]
    pub(crate) fn wait(&self) {
        let mut state = lock(&self.state);
        while state.running {
            state = self
                .state
                .1
                .wait(state)
                .expect("Merge time state must not be poisoned");
        }
    }
}

/// Looks up each queued PR the store has no answer for; true when one found
/// a time.
fn pass(shared: &(Mutex<State>, Condvar), database: &Path, look_up: &LookUp) -> bool {
    let store = match Store::open(database) {
        Ok(store) => store,
        Err(error) => {
            app_core::diagnostic!("merge_time", "could not open the store: {error:#}");
            return false;
        }
    };
    let mut found = false;
    while let Some(url) = lock(shared).queue.pop_front() {
        if store.merge_time_looked_up(&url).unwrap_or(true) {
            continue;
        }
        let merged_ms = look_up(&url);
        if let Err(error) = store.record_merge_time(&url, merged_ms) {
            app_core::diagnostic!("merge_time", "could not keep a merge time: {error:#}");
        }
        found |= merged_ms.is_some();
    }
    found
}

fn lock(state: &(Mutex<State>, Condvar)) -> std::sync::MutexGuard<'_, State> {
    state
        .0
        .lock()
        .expect("Merge time state must not be poisoned")
}

#[cfg(test)]
mod tests {
    use super::MergeTimes;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn each_pr_is_looked_up_once_and_a_failure_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let database = root.path().join("tasks.sqlite");
        let store = app_core::Store::open(&database).unwrap();
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let changed = Arc::new(AtomicUsize::new(0));
        let times = |asked: &Arc<Mutex<Vec<String>>>, changed: &Arc<AtomicUsize>| {
            let (asked, changed) = (asked.clone(), changed.clone());
            MergeTimes::new(
                move |url| {
                    asked.lock().unwrap().push(url.to_owned());
                    url.ends_with("/1").then_some(1_796_569_071_000)
                },
                move || {
                    changed.fetch_add(1, Ordering::SeqCst);
                },
            )
        };
        let url = |n: u32| format!("https://github.com/example/repo/pull/{n}");
        let first = times(&asked, &changed);
        first.request(&database, [url(1), url(2), url(1)]);
        first.wait();
        first.request(&database, [url(1), url(2)]);
        first.wait();
        assert_eq!(*asked.lock().unwrap(), [url(1), url(2)]);
        assert_eq!(changed.load(Ordering::SeqCst), 1);
        assert!(store.merge_time_looked_up(&url(1)).unwrap());
        assert!(store.merge_time_looked_up(&url(2)).unwrap());
        // After a relaunch neither is asked again, the failed one included.
        let second = times(&asked, &changed);
        second.request(&database, [url(1), url(2), url(3)]);
        second.wait();
        assert_eq!(*asked.lock().unwrap(), [url(1), url(2), url(3)]);
    }
}
