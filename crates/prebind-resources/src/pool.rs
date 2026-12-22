use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use prebind::Result;

pub const MAX_RESOURCES: usize = 32;
pub const MAX_RETAINED_BYTES: usize = 32 * 1024 * 1024;

/// Provider-side key used by the slot table. A key is an identity, not a secret.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolKey {
    pub session: u64,
    pub slot: u32,
    pub generation: u64,
}

struct Slot<T> {
    generation: u64,
    resource: Option<(T, usize)>,
}

/// A bounded slot table. Callers account for each resource's retained storage.
/// A key is only usable in the pool that issued it, for one slot generation.
pub struct Pool<T> {
    session: u64,
    slots: Vec<Slot<T>>,
    retained: usize,
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        static PROCESS_SEED: OnceLock<u64> = OnceLock::new();
        static NEXT_POOL: AtomicU64 = AtomicU64::new(0);
        let seed = PROCESS_SEED.get_or_init(|| {
            let epoch = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            RandomState::new().hash_one((std::process::id(), epoch))
        });
        Self {
            session: seed.wrapping_add(NEXT_POOL.fetch_add(1, Ordering::Relaxed)),
            slots: Vec::new(),
            retained: 0,
        }
    }
}

impl<T> Pool<T> {
    fn vacant(&self) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.resource.is_none() && slot.generation < u64::MAX)
    }

    /// Check capacity before constructing an engine resource.
    pub fn check_insert(&self, bytes: usize) -> Result<()> {
        if self.slots.len() == MAX_RESOURCES && self.vacant().is_none() {
            return Err(io::Error::other("resource pool has no available slots"));
        }
        self.check_bytes(0, bytes)
    }

    pub fn insert(&mut self, value: T, bytes: usize) -> Result<PoolKey> {
        self.check_insert(bytes)?;
        let index = self.vacant().unwrap_or(self.slots.len());
        if index == self.slots.len() {
            self.slots.push(Slot {
                generation: 0,
                resource: None,
            });
        }
        let slot = &mut self.slots[index];
        slot.generation += 1;
        slot.resource = Some((value, bytes));
        self.retained += bytes;
        Ok(PoolKey {
            session: self.session,
            slot: index as u32,
            generation: slot.generation,
        })
    }

    pub fn get(&self, key: PoolKey) -> Result<&T> {
        Ok(&self.slots[self.index(key)?]
            .resource
            .as_ref()
            .expect("occupied slot")
            .0)
    }

    /// Mutate in place without changing the resource's accounted storage.
    pub fn get_mut(&mut self, key: PoolKey) -> Result<&mut T> {
        let index = self.index(key)?;
        Ok(&mut self.slots[index]
            .resource
            .as_mut()
            .expect("occupied slot")
            .0)
    }

    /// Check whether a resource can be replaced at the proposed size.
    pub fn check_replace(&self, key: PoolKey, bytes: usize) -> Result<()> {
        let index = self.index(key)?;
        self.check_bytes(
            self.slots[index]
                .resource
                .as_ref()
                .expect("occupied slot")
                .1,
            bytes,
        )
    }

    pub fn replace(&mut self, key: PoolKey, value: T, bytes: usize) -> Result<()> {
        self.check_replace(key, bytes)?;
        let slot = &mut self.slots[key.slot as usize];
        let (_, old) = slot
            .resource
            .replace((value, bytes))
            .expect("occupied slot");
        self.retained = self.retained - old + bytes;
        Ok(())
    }

    pub fn remove(&mut self, key: PoolKey) -> Result<T> {
        let index = self.index(key)?;
        let (value, bytes) = self.slots[index].resource.take().expect("occupied slot");
        self.retained -= bytes;
        Ok(value)
    }

    fn index(&self, key: PoolKey) -> Result<usize> {
        let index = key.slot as usize;
        if key.session != self.session
            || !self
                .slots
                .get(index)
                .is_some_and(|slot| slot.generation == key.generation && slot.resource.is_some())
        {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "stale, foreign, or closed resource ID",
            ));
        }
        Ok(index)
    }

    fn check_bytes(&self, old: usize, new: usize) -> Result<()> {
        if new > MAX_RETAINED_BYTES - (self.retained - old) {
            return Err(io::Error::other(
                "resource pool exceeds its 32 MiB storage budget",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_closed_reused_and_foreign_keys() {
        let mut pool = Pool::default();
        let old = pool.insert(1, 8).unwrap();
        assert_eq!(pool.remove(old).unwrap(), 1);
        assert!(pool.get(old).is_err());
        let new = pool.insert(2, 8).unwrap();
        assert_eq!(old.slot, new.slot);
        assert_ne!(old.generation, new.generation);
        assert!(pool.remove(old).is_err());
        let mut other = Pool::default();
        let foreign = other.insert(3, 8).unwrap();
        assert!(pool.get(foreign).is_err());
        assert_eq!(*pool.get(new).unwrap(), 2);
    }

    #[test]
    fn enforces_slot_and_byte_bounds_and_preserves_failed_replacements() {
        let mut pool = Pool::default();
        let large = pool.insert("large", MAX_RETAINED_BYTES).unwrap();
        assert!(pool.insert("too big", 1).is_err());
        let small = pool.insert("free", 0).unwrap();
        assert!(pool.replace(small, "failed", usize::MAX).is_err());
        assert_eq!(*pool.get(small).unwrap(), "free");
        pool.remove(large).unwrap();
        pool.replace(small, "new", MAX_RETAINED_BYTES).unwrap();
        for _ in 1..MAX_RESOURCES {
            pool.insert("free", 0).unwrap();
        }
        assert!(pool.insert("full", 0).is_err());
    }

    #[test]
    fn exhausts_a_slot_without_wrapping_its_generation() {
        let mut pool = Pool::default();
        let key = pool.insert(1, 0).unwrap();
        pool.slots[0].generation = u64::MAX - 1;
        let almost = PoolKey {
            generation: u64::MAX - 1,
            ..key
        };
        pool.remove(almost).unwrap();
        let last = pool.insert(2, 0).unwrap();
        assert_eq!(last.generation, u64::MAX);
        pool.remove(last).unwrap();
        let next = pool.insert(3, 0).unwrap();
        assert_ne!(last.slot, next.slot);
        assert!(pool.get(last).is_err());
    }
}
