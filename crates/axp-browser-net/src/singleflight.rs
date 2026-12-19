//! Keyed single-flight deduplication for concurrent in-flight GET fetches.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

use tokio::sync::broadcast::{self, error::RecvError};

use crate::error::NetError;

/// Composite deduplication key scoped by profile, origin isolation scope, and URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SingleFlightKey {
    /// Browser profile identifier.
    pub profile_id: String,
    /// Origin or top-site isolation scope.
    pub origin_scope: String,
    /// Target request URL.
    pub url: String,
}

impl SingleFlightKey {
    /// Create a new deduplication key from profile, origin scope, and URL components.
    #[must_use]
    pub fn new(
        profile_id: impl Into<String>,
        origin_scope: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            profile_id: profile_id.into(),
            origin_scope: origin_scope.into(),
            url: url.into(),
        }
    }
}

/// Deduplicates concurrent identical in-flight fetches and cleans up every entry on exit.
#[derive(Debug)]
pub struct SingleFlight<V> {
    in_flight: Mutex<HashMap<SingleFlightKey, broadcast::Sender<Result<V, NetError>>>>,
}

impl<V> Default for SingleFlight<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> SingleFlight<V> {
    /// Create an empty single-flight coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self {
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    /// Return the number of currently active in-flight keys.
    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        self.lock_map().len()
    }

    fn lock_map(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<SingleFlightKey, broadcast::Sender<Result<V, NetError>>>>
    {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl<V: Clone> SingleFlight<V> {
    /// Execute `fetch` once for concurrent callers sharing `(profile_id, origin_scope, url)`.
    ///
    /// Followers receive a cloned copy of the leader's result. If the leader task is dropped
    /// before completion, the key is removed and waiting followers receive an error.
    pub async fn do_fetch<F, Fut>(
        &self,
        profile_id: &str,
        origin_scope: &str,
        url: &str,
        fetch: F,
    ) -> Result<V, NetError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V, NetError>>,
    {
        let key = SingleFlightKey::new(profile_id, origin_scope, url);
        let role = {
            let mut map = self.lock_map();
            if let Some(existing_tx) = map.get(&key) {
                FlightRole::Follower(existing_tx.subscribe())
            } else {
                let (tx, _rx) = broadcast::channel(1);
                map.insert(key.clone(), tx.clone());
                FlightRole::Leader(tx)
            }
        };

        let leader_tx = match role {
            FlightRole::Follower(mut rx) => {
                return match rx.recv().await {
                    Ok(result) => result,
                    Err(RecvError::Closed) => {
                        Err(NetError::Http("in-flight fetch cancelled".to_owned()))
                    }
                    Err(RecvError::Lagged(_)) => {
                        Err(NetError::Http("in-flight fetch lagged".to_owned()))
                    }
                };
            }
            FlightRole::Leader(tx) => tx,
        };

        let mut guard = FlightGuard {
            map: &self.in_flight,
            key,
            finished: false,
        };
        let result = fetch().await;
        guard.remove_now();
        if leader_tx.receiver_count() > 0 {
            let _ = leader_tx.send(result.clone());
        }
        result
    }
}

enum FlightRole<V> {
    Leader(broadcast::Sender<Result<V, NetError>>),
    Follower(broadcast::Receiver<Result<V, NetError>>),
}

struct FlightGuard<'a, V> {
    map: &'a Mutex<HashMap<SingleFlightKey, broadcast::Sender<Result<V, NetError>>>>,
    key: SingleFlightKey,
    finished: bool,
}

impl<V> FlightGuard<'_, V> {
    fn remove_now(&mut self) {
        if !self.finished {
            self.finished = true;
            let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
            map.remove(&self.key);
        }
    }
}

impl<V> Drop for FlightGuard<'_, V> {
    fn drop(&mut self) {
        self.remove_now();
    }
}
