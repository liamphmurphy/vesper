//! Explicit media provider registry.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::descriptor::{Descriptor, ResolvedConfig};
use super::errors::{ErrorKind, ProviderError};
use super::provider::{Capability, Provider};

pub type AvailabilityFn = Arc<dyn Fn(&ResolvedConfig) -> (bool, String) + Send + Sync>;
pub type ProviderFactoryFn =
    Arc<dyn Fn(&ResolvedConfig) -> Result<Arc<dyn Provider>, ProviderError> + Send + Sync>;

/// Binds a provider [`Descriptor`] to its availability check and constructor.
#[derive(Clone)]
pub struct Entry {
    pub descriptor: Descriptor,
    pub check_availability: Option<AvailabilityFn>,
    pub new_provider: Option<ProviderFactoryFn>,
}

/// Holds explicitly registered media providers in registration order.
#[derive(Default)]
pub struct Registry {
    inner: RwLock<RegistryInner>,
}

#[derive(Default)]
struct RegistryInner {
    order: Vec<String>,
    entries: HashMap<String, Entry>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a provider entry in the registry.
    pub fn register(&self, entry: Entry) {
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let id = entry.descriptor.id.clone();
        if !inner.order.contains(&id) {
            inner.order.push(id.clone());
        }
        inner.entries.insert(id, entry);
    }

    /// Returns all registered entries in registration order.
    pub fn entries(&self) -> Vec<Entry> {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        inner
            .order
            .iter()
            .filter_map(|id| inner.entries.get(id).cloned())
            .collect()
    }

    /// Returns the registered entry for `id`, if any.
    pub fn lookup(&self, id: &str) -> Option<Entry> {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner());
        inner.entries.get(id).cloned()
    }

    /// Constructs a [`Provider`] instance for `id` from `cfg`.
    pub fn build(
        &self,
        id: &str,
        cfg: &ResolvedConfig,
    ) -> Result<Arc<dyn Provider>, ProviderError> {
        let entry = self.lookup(id).ok_or_else(|| {
            ProviderError::new(
                id,
                ErrorKind::Unavailable,
                format!("media: unknown provider \"{id}\""),
            )
        })?;
        let factory = entry.new_provider.ok_or_else(|| {
            ProviderError::new(
                id,
                ErrorKind::Unavailable,
                format!("media: unknown provider \"{id}\""),
            )
        })?;
        factory(cfg)
    }

    /// Reports whether provider `id` is registered and supports `cap`.
    pub fn has_capability(&self, id: &str, cap: Capability) -> bool {
        self.lookup(id).is_some_and(|e| e.descriptor.supports(cap))
    }
}

/// Registers the extensible Local MLX placeholder slot shown in Settings so
/// future Apple Silicon adapters slot in cleanly.
pub fn register_local_mlx_placeholder(reg: &Registry) {
    reg.register(Entry {
        descriptor: Descriptor {
            id: "local-mlx".to_owned(),
            label: "Local MLX (Apple Silicon)".to_owned(),
            description: "Extensible adapter slot · Not yet installed".to_owned(),
            capabilities: vec![Capability::Music],
            coming_soon: true,
            fields: Vec::new(),
        },
        check_availability: Some(Arc::new(|_| {
            (false, "Local MLX adapter is not installed yet".to_owned())
        })),
        new_provider: None,
    });
}
