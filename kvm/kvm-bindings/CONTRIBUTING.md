# Contributing to kvm-bindings

## Dependencies

### Bindgen
The bindings are currently generated using
[bindgen](https://crates.io/crates/bindgen) version 0.72.1:
```bash
cargo install bindgen-cli --vers 0.72.1
```

### Linux Kernel
Generating bindings depends on the Linux kernel, so you need to have the
repository on your machine. Replace `v7.3` with the kernel release for
which you wish to generate bindings:

```bash
git clone https://github.com/torvalds/linux.git --branch v7.3 --depth 1
```

## Updating bindings / adding a new architecture

When adding a new architecture, the bindings must be generated for all existing
versions for consistency reasons.

### Example for arm64 and kernel version 7.3

For this example we assume that the `rust-vmm` and `linux` checkouts share a
parent directory, and commands run from the `rust-vmm` root.

```bash
# Step 1 (if adding a new architecture): Create a new module using the name of the architecture in src/
mkdir -p kvm/kvm-bindings/src/arm64

# Step 2: Install the UAPI headers and generate the bindings.
# bindgen/flexarray.h flattens __DECLARE_FLEX_ARRAY without editing the
# kernel headers. Blocklist ioctls already defined by kvm-ioctls so
# --clang-macro-fallback does not redefine them.
export ARCH=arm64
MODULE=arm64 # x86 -> x86_64, arm64 -> arm64, riscv -> riscv64
make -C ../linux headers_install ARCH=$ARCH INSTALL_HDR_PATH=../linux/"$ARCH"_headers
mapfile -t BLOCKLIST < <(
     tr '\n' ' ' < kvm/kvm-ioctls/src/kvm_ioctls.rs \
          | grep -oE 'ioctl_io[a-z_]*_nr!\([[:space:]]*[A-Z0-9_]+' \
          | sed -E 's/.*\([[:space:]]*//' | sort -u \
          | sed 's/^/--blocklist-item=/'
)
bindgen ../linux/"$ARCH"_headers/include/linux/kvm.h \
     -o "kvm/kvm-bindings/src/$MODULE/bindings.rs" \
     --rust-target 1.85 --wrap-unsafe-ops --clang-macro-fallback \
     --impl-debug --with-derive-default --rust-edition 2024 \
     --with-derive-partialeq --impl-partialeq \
     "${BLOCKLIST[@]}" \
     -- -I../linux/"$ARCH"_headers/include -include kvm/kvm-bindings/bindgen/flexarray.h
rustfmt --edition 2024 "kvm/kvm-bindings/src/$MODULE/bindings.rs"
```

Step 2 must be repeated for all existing architectures on their respective
hosts, setting `ARCH` and `MODULE` to match each architecture. Re-add the
`zerocopy` derives described below before running `rustfmt`.

Now that we have the bindings generated, for a new architecture we can copy the
module file from one of the existing modules.

```bash
cp kvm/kvm-bindings/src/arm/mod.rs kvm/kvm-bindings/src/arm64/
```

Also, you will need to add the new architecture to `kvm/kvm-bindings/src/lib.rs`.

When regenerating bindings, care must be taken to re-add various `zerocopy`
derives under the `serde` feature. All items that require derives are
listed in the `x86_64/serialize.rs` and `arm64/serialize.rs` inside the
`serde_impls!` macro invocation, and missing derives will cause these
modules to fail compilation. For all items listed here, the following
derive should be present:

```rs
#[cfg_attr(
    feature = "serde",
    derive(zerocopy::IntoBytes, zerocopy::Immutable, zerocopy::FromBytes)
)]
```

Any types whose name contains a suffix akin to `__bindgen_ty_<number>` and
which is contained in any struct listed in `serialize.rs` will also need
to have this derive added (otherwise compilation will fail). Note that
these types are not explicitly listed in `serialize.rs`, as their names
can change across `bindgen.rs` versions.

Lastly, in `x86_64/bindings.rs`, the derives also need to be added to
`struct __BindgenBitfieldUnit<Storage>` and `struct __IncompleteArrayField<T>`.
Additionally, these structs need to have their layout changed from `#[repr(C)]`
to `#[repr(transparent)]`. This is needed because `zerocopy` traits can only be
derived on generic structures that are `repr(transparent)` or `repr(packed)`.

### Future Improvements
All the above steps are scriptable, so in the next iteration I will add a
script to generate the bindings.

# Testing

This crate is tested using
[rust-vmm-ci](https://github.com/rust-vmm/rust-vmm-ci) and
[Buildkite](https://buildkite.com/) pipelines. Each new feature added to this crate must be
accompanied by Buildkite steps for testing the following:
- Release builds (using musl/gnu) with the new feature on arm and x86
- Coverage test as specified in the
[rust-vmm-ci readme](https://github.com/rust-vmm/rust-vmm-ci#getting-started-with-rust-vmm-ci).
