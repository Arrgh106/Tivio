//! One build in flight per key: concurrent requests for the same cached
//! thing (a catalog list, a genre list) wait for the first build and then
//! read its result from the cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Locks = HashMap<String, Arc<tokio::sync::Mutex<()>>>;

static FLIGHTS: Mutex<Option<Locks>> = Mutex::new(None);

fn flights() -> std::sync::MutexGuard<'static, Option<Locks>> {
    FLIGHTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A share in the lock of `key`; the last share removes the map entry, also
/// when a waiter is cancelled.
struct Ticket {
    key: String,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut flights = flights();
        if let Some(map) = flights.as_mut()
            && map.get(&self.key).is_some_and(|l| Arc::ptr_eq(l, &self.lock))
            // Only the map and this ticket hold the lock: nobody else waits.
            && Arc::strong_count(&self.lock) <= 2
        {
            map.remove(&self.key);
        }
    }
}

/// Held while a build of its key runs; see [`single_flight`].
pub(crate) struct Flight {
    // Dropped first: the lock is released before the ticket looks at the map.
    _guard: tokio::sync::OwnedMutexGuard<()>,
    _ticket: Ticket,
}

/// Waits until no other build of `key` runs and returns the right to build
/// it. The caller looks at its cache again afterwards: the build it waited
/// for may have filled it.
pub(crate) async fn single_flight(key: String) -> Flight {
    let lock = Arc::clone(
        flights()
            .get_or_insert_with(HashMap::new)
            .entry(key.clone())
            .or_default(),
    );
    // The ticket exists while waiting: a cancelled waiter cleans up too.
    let ticket = Ticket {
        key,
        lock: Arc::clone(&lock),
    };
    let guard = lock.lock_owned().await;
    Flight {
        _guard: guard,
        _ticket: ticket,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_waiter_leaves_no_entry() {
        let key = format!("test-{}", uuid::Uuid::new_v4());
        let first = single_flight(key.clone()).await;
        let waiter = tokio::spawn(single_flight(key.clone()));
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        drop(first);
        waiter.abort();
        let _ = waiter.await;
        assert!(!flights().as_ref().unwrap().contains_key(&key));
        // And the usual case: one holder, released.
        drop(single_flight(key.clone()).await);
        assert!(!flights().as_ref().unwrap().contains_key(&key));
    }
}
