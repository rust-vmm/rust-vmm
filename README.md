# rust-vmm

rust-vmm is an open-source project that empowers the community to build
custom Virtual Machine Monitors (VMMs) and hypervisors. It provides a set of
virtualization components that any project can use to quickly develop
virtualization solutions while focusing on the key differentiators of their
product rather than re-implementing common components like KVM wrappers, virtio
devices and other VMM libraries.

For more details about the rust-vmm scope, governance, and organization, please
check the [rust-vmm/community](https://github.com/rust-vmm/community)
repository.

## Scope

This repository contains the rust-vmm crates.
Each crate has its code owners as
defined in the [CODEOWNERS](CODEOWNERS) file.
For more details about each crate, you can check their corresponding readme.

## Current Status

This repository is still under construction as we're working towards merging
all rust-vmm crates here. Once a crate/workspace is moved, its original
repository becomes a public archive that can still be accessed. All future
development moves to this repository.

We're tracking the progress of this move as part of
[community#193](https://github.com/rust-vmm/community/issues/193).

## The rust-vmm crates

*NOTE: As we're working on merging all crates under this mono-repo, we're
listing below only the crates that currently live here. You can find all other
rust-vmm crates in the root organization [rust-vmm](https://github.com/rust-vmm).*

- [acpi_tables](acpi_tables): Infrastructure for creating dynamic (via AML) and
  static ACPI tables.
- [event-manager](event-manager): Abstractions for implementing event based systems.
- [kvm-bindings](kvm/kvm-bindings): Rust FFI bindings to KVM.
- [kvm-ioctls](kvm/kvm-ioctls): Safe wrappers over the KVM API.
- [linux-loader](linux-loader): Linux kernel image loading crate.
- [vm-allocator](vm-allocator): Allocation and release strategies for the
  resources a VMM needs, such as MMIO/PIO addresses, GSI numbers and device IDs.
- [vm-device](vm-device): Device traits and a device manager for operating
  devices and dispatching I/O on PIO and MMIO buses.
- [vm-fdt](vm-fdt): Crate for writing Flattened Devicetree blobs.
- [vmm-sys-util](vmm-sys-util): Helpers and utilities used by multiple rust-vmm
  components.
- [vm-memory](vm-memory): Virtual machine's guest memory crate.
- [seccompiler](seccompiler): Provides easy-to-use seccomp-bpf jailing.
- [vm-virtio](vm-virtio): Implementation of Virtio Queue and Virtio Devices.
- [vhost](vhost/vhost): vDPA, vhost and vhost-user.
- [vhost-user-backend](vhost/vhost-user-backend): Library for `vhost-user` backend implementations.
