//! Portable LRU eviction planning and reusable view-pool ledger decisions.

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
}
