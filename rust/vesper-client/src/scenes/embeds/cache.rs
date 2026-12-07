//! Portable LRU eviction planning and reusable view-pool ledger decisions.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmLruEntry {
    pub key: String,
    pub cost: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmLruEvictionPlan {
    pub accepted: bool,
    pub next_order: Vec<String>,
    pub evicted_keys: Vec<String>,
    pub total_cost: i64,
}

/// Computes the new LRU order and evicted keys when inserting `(key, cost)` into an LRU cache.
#[uniffi::export]
pub fn em_lru_plan_insert(
    entries: Vec<EmLruEntry>,
    count_limit: i64,
    cost_limit: i64,
    key: String,
    cost: i64,
) -> EmLruEvictionPlan {
    let count_limit = count_limit.max(1) as usize;
    let cost_limit = cost_limit.max(1);
    if cost > cost_limit {
        let total_cost = entries.iter().map(|e| e.cost).sum();
        return EmLruEvictionPlan {
            accepted: false,
            next_order: entries.into_iter().map(|e| e.key).collect(),
            evicted_keys: Vec::new(),
            total_cost,
        };
    }

    let mut queue: Vec<EmLruEntry> = entries.into_iter().filter(|e| e.key != key).collect();
    queue.push(EmLruEntry { key, cost });
    let mut total_cost: i64 = queue.iter().map(|e| e.cost).sum();
    let mut evicted_keys = Vec::new();

    while (queue.len() > count_limit || total_cost > cost_limit) && !queue.is_empty() {
        let oldest = queue.remove(0);
        total_cost -= oldest.cost;
        evicted_keys.push(oldest.key);
    }

    EmLruEvictionPlan {
        accepted: true,
        next_order: queue.into_iter().map(|e| e.key).collect(),
        evicted_keys,
        total_cost,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmPoolState {
    pub capacity: i64,
    pub slots: Vec<Option<String>>,
    pub last_use_owners: Vec<String>,
    pub last_use_ticks: Vec<u64>,
    pub clock: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EmPoolAcquisition {
    Existing { slot: i64 },
    Reuse { slot: i64 },
    Create { slot: i64 },
    Evict { slot: i64, previous: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmPoolAcquireResult {
    pub state: EmPoolState,
    pub acquisition: EmPoolAcquisition,
}

#[uniffi::export]
pub fn em_pool_acquire(mut state: EmPoolState, owner: String) -> EmPoolAcquireResult {
    let capacity = state.capacity.max(1) as usize;
    state.capacity = capacity as i64;
    state.clock += 1;
    let tick = state.clock;

    let mut last_use: HashMap<String, u64> = state
        .last_use_owners
        .into_iter()
        .zip(state.last_use_ticks)
        .collect();

    let acquisition = if let Some(held) = state
        .slots
        .iter()
        .position(|s| s.as_deref() == Some(&owner))
    {
        EmPoolAcquisition::Existing { slot: held as i64 }
    } else if let Some(idle) = state.slots.iter().position(Option::is_none) {
        state.slots[idle] = Some(owner.clone());
        EmPoolAcquisition::Reuse { slot: idle as i64 }
    } else if state.slots.len() < capacity {
        let idx = state.slots.len();
        state.slots.push(Some(owner.clone()));
        EmPoolAcquisition::Create { slot: idx as i64 }
    } else {
        let mut live: Vec<String> = state.slots.iter().flatten().cloned().collect();
        live.sort_by_key(|o| last_use.get(o).copied().unwrap_or(0));
        let victim = live[0].clone();
        let at = state
            .slots
            .iter()
            .position(|s| s.as_deref() == Some(&victim))
            .unwrap_or(0);
        state.slots[at] = Some(owner.clone());
        last_use.remove(&victim);
        EmPoolAcquisition::Evict {
            slot: at as i64,
            previous: victim,
        }
    };

    last_use.insert(owner, tick);
    let mut pairs: Vec<(String, u64)> = last_use.into_iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    state.last_use_owners = pairs.iter().map(|(k, _)| k.clone()).collect();
    state.last_use_ticks = pairs.iter().map(|(_, v)| *v).collect();

    EmPoolAcquireResult { state, acquisition }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_eviction_by_count_and_cost() {
        let plan = em_lru_plan_insert(
            vec![
                EmLruEntry {
                    key: "b".into(),
                    cost: 10,
                },
                EmLruEntry {
                    key: "c".into(),
                    cost: 10,
                },
                EmLruEntry {
                    key: "a".into(),
                    cost: 10,
                },
            ],
            3,
            100,
            "d".into(),
            10,
        );
        assert!(plan.accepted);
        assert_eq!(plan.evicted_keys, vec!["b"]);
        assert_eq!(plan.next_order, vec!["c", "a", "d"]);

        let cost_plan = em_lru_plan_insert(
            vec![
                EmLruEntry {
                    key: "c".into(),
                    cost: 10,
                },
                EmLruEntry {
                    key: "a".into(),
                    cost: 10,
                },
                EmLruEntry {
                    key: "d".into(),
                    cost: 10,
                },
            ],
            3,
            100,
            "e".into(),
            85,
        );
        assert_eq!(cost_plan.evicted_keys, vec!["c", "a"]);
        assert_eq!(cost_plan.next_order, vec!["d", "e"]);
    }

    #[test]
    fn pool_acquire_evicts_lru() {
        let s0 = EmPoolState {
            capacity: 2,
            slots: vec![],
            last_use_owners: vec![],
            last_use_ticks: vec![],
            clock: 0,
        };
        let r1 = em_pool_acquire(s0, "a".into());
        assert_eq!(r1.acquisition, EmPoolAcquisition::Create { slot: 0 });
        let r2 = em_pool_acquire(r1.state, "b".into());
        assert_eq!(r2.acquisition, EmPoolAcquisition::Create { slot: 1 });
        let r3 = em_pool_acquire(r2.state, "a".into());
        assert_eq!(r3.acquisition, EmPoolAcquisition::Existing { slot: 0 });
        let r4 = em_pool_acquire(r3.state, "c".into());
        assert_eq!(
            r4.acquisition,
            EmPoolAcquisition::Evict {
                slot: 1,
                previous: "b".into()
            }
        );
    }
}
