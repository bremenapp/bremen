use super::Provider;
use crate::Store;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

type Account = (PathBuf, Provider, String);
static SESSIONS: Mutex<BTreeMap<Account, usize>> = Mutex::new(BTreeMap::new());

/// A live adapter owns the account's latest snapshot until its session is dropped.
pub(crate) struct UsageSession(Option<Account>);
impl UsageSession {
    pub(crate) fn register(store: &Store, provider: Provider, account: &str) -> Self {
        let key = (store.path.clone(), provider, account.to_owned());
        *SESSIONS
            .lock()
            .expect("Usage session ownership must not be poisoned")
            .entry(key.clone())
            .or_default() += 1;
        Self(Some(key))
    }
    pub(crate) fn contains(store: &Store, provider: Provider, account: &str) -> bool {
        SESSIONS
            .lock()
            .expect("Usage session ownership must not be poisoned")
            .contains_key(&(store.path.clone(), provider, account.to_owned()))
    }
    pub(crate) fn release(&mut self) {
        let Some(key) = self.0.take() else {
            return;
        };
        let mut sessions = SESSIONS
            .lock()
            .expect("Usage session ownership must not be poisoned");
        let count = sessions
            .get_mut(&key)
            .expect("A live usage session has a registered owner");
        *count -= 1;
        if *count == 0 {
            sessions.remove(&key);
        }
    }
}

impl Drop for UsageSession {
    fn drop(&mut self) {
        self.release();
    }
}
