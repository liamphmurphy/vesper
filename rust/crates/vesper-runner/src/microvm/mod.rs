//! Host-side microVM management: driver contract, in-memory test driver,
//! `vesper-vz` Unix-socket + `SCM_RIGHTS` client, macOS golden image loader,
//! synthetic-DNS vsock egress proxy, and strictly-downward pull-through cache.

pub mod cache;
pub mod driver;
pub mod egress;
pub mod kvm;
pub mod macos_image;
pub mod vz_client;

pub use cache::{
    BuildCacheScope, CACHE_KIND_BUILD, CACHE_KIND_CRATES, CACHE_KIND_GIT, CacheBucketStats,
    CacheOfflineOnly, CacheStats, CacheStore, CacheStoreConfig, DEFAULT_GIT_CACHE_MAX_AGE,
    DEFAULT_GIT_CACHE_MAX_BYTES, build_cache_repo_hash,
};
pub use driver::{
    BoxFuture, ByteStream, DriveSpec, Driver, MacOsBoot, MemDriver, MemVm, VSockHandler,
    VirtioFsSpec, Vm, VmConfig, VmDialer,
};
pub use egress::{
    Egress, EgressConfig, INTERNAL_API_HOST, INTERNAL_APP_RPC_HOST, INTERNAL_CACHE_HOST,
    INTERNAL_GIT_HOST, INTERNAL_MAC_HOST, INTERNAL_PLAYGROUND_HOST, SyntheticEntry, SyntheticTable,
    is_allowed_public_ip,
};
pub use kvm::{KvmDriver, KvmDriverConfig, KvmVm, KvmVmmKind};
pub use macos_image::{
    MACOS_AUX_FILE, MACOS_CONFIG_FILE, MACOS_DISK_FILE, MacOsImage, is_macos_image_missing,
    load_macos_image,
};
pub use vz_client::{VzDriver, VzVm};
