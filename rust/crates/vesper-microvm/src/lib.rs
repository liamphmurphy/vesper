//! Layer 2 microVM host side for Vesper's runner: the KVM and
//! Virtualization.framework drivers, the egress proxy and the pull-through
//! caches. Split out of `vesper-runner`, which re-exports it as
//! `vesper_runner::microvm`.

pub mod microvm;
