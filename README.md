# ufs-shim

`ufs-shim` is a Rust userspace filesystem adapter. Import the library as `ufs` and implement `ufs::Filesystem` on your own storage. The shim translates native operations, owns the mount lifecycle, and enforces the negotiated limits; it does not store file data or choose your filesystem semantics.

## Build and runtime

The package requires Rust 1.100 or newer. The default build has no native backend. Enable the Cargo feature or features appropriate for the target:

| Target | Cargo features | Native prerequisites |
| --- | --- | --- |
| Linux | `platform-fuser` | A usable `/dev/fuse`, an absolute local mount directory, and mount permission (or an installed `fusermount3`/`fusermount` helper). |
| Windows x86-64 MSVC | `platform-winfsp` | WinFsp 2.1-compatible DLL and filesystem driver from the official installer. |
| Windows x86-64 MSVC | `platform-dokan` | Dokan 2.3 DLL and driver with protocol `0x0190`. For the build, point `DokanLibrary2_LibraryPath_x64` at the SDK import-library directory if it is not in the default location. |
| Windows x86-64 MSVC | Both Windows features | Candidates are tried WinFsp first, then Dokan only when the former is definitively unavailable or incompatible before any native mount attempt. |

The Windows builds use MSVC tooling and, for WinFsp, a usable libclang for bindgen. Windows requires an unused local drive or eligible directory; a native error after binding starts does not try the other framework. Refer to the [validation record](<docs/plans/ufs-shim-v1/progress.md>) for the combinations actually exercised. Building a feature is not a claim that its full runtime matrix has passed.

## Integrate a filesystem

For a local checkout, add the dependency to your application and replace `platform-fuser` with the Windows feature or features when targeting Windows:

```toml
[dependencies]
ufs = { package = "ufs-shim", path = "../ufs-shim", default-features = false, features = ["platform-fuser"] }
```

Implement the [twelve operations](<docs/design/filesystem-downstream-interface.md#filesystem-trait>) on your own type, including its `Node`, `Handle`, and `DirScan` types. Among other responsibilities:

- Check initial names during `init`, and resolve and enumerate exact, portable UTF-8 `Name` values. Use stable node and link identities: a rename preserves the binding, whereas a new object at a removed name gets new identities.
- Use `RequestContext` authorization and enforce atomic open, share, namespace, and attribute operations. Keep foreground client/share leases separate from data handles. For Windows read-write, support prepared unlink: approval is revocable until the native cleanup signal, and publishing consumes the reserved binding rather than looking up a path again.
- Choose stable sync scopes only if your storage can return a real barrier for them. In `AllowVolatile`, report `Volatile` for a volatile sync; in `RequireStable` an insufficient scope prevents mounting and a failed barrier is returned as an error. A read-only mount does not enable mutations even if the filesystem implements them.

`SyncScopes` and `WindowsAttrs` are typed flag sets. Use `Default::default()` for no flags, combine named constants with `|` (for example, `SyncScopes::FILE_DATA_AND_METADATA | SyncScopes::DIRECTORY`), and check them with `contains`. Replace old boolean-field literals and field reads with those operations. For a Windows attribute merge, use `(old | set).difference(clear)`.

After building your own `Filesystem`, pass it and your requirements to the same `Mount` for the entire lifecycle:

```rust
use std::path::Path;
use ufs::{AccessMode, DispatchPolicy, DurabilityRequirement, Filesystem, Mount};

fn serve<F: Filesystem>(
    filesystem: F, target: &Path, until_stop: impl FnOnce(),
) -> Result<(), Box<dyn std::error::Error>> {
    let mut volume = Mount::new(filesystem, ufs::VolumeOptions {
        mode: AccessMode::ReadOnly,
        durability: DurabilityRequirement::AllowVolatile,
        dispatch: DispatchPolicy::Serial,
    })?;
    volume.bind(target)?;
    volume.mount()?;
    until_stop();
    volume.unmount()?;
    volume.wait()?;
    // A later bind on this Mount reuses the implementation and frozen config.
    Ok(())
}
```

`Mount::new` calls downstream `init` once and validates and freezes the returned `Config`. `bind` does not admit applications; I/O is available only after a successful `mount`. `unmount` requests stop; `wait` confirms native retirement and resource drain. Branch on the stage in `MountError`: `NoCandidate` includes each exclusion, and `Native` with `cleanup_pending` means keep ownership and handle `unmount`/`wait` errors before attempting a new bind. A `Disconnected` stop report is abnormal exit after confirmed retirement, not a clean shutdown.

Only regular files and directories are in scope. Reparse points, alternate streams, POSIX links, writable cross-host coherence, arbitrary Windows ACL editing, and framework-specific extension hooks are not portable operations here. See the [adapter contracts](<docs/design/filesystem-adapter-contracts.md>) for authorization, cache and native operation details.

## In-memory example

Mount a private read-write volume with `hello.txt` at its root. Each file can hold up to 2 MiB. Data lives in memory until the process exits. [Example entry point](<examples/memfs/main.rs>) · [Storage implementation](<examples/memfs/store.rs>)

On Linux, run the example on a new mount directory.

```sh
mkdir "$PWD/memfs-mount" &&
  cargo run --locked --example memfs --features platform-fuser -- "$PWD/memfs-mount"
```

On Windows x86-64 MSVC, choose the feature for your installed backend and an unused drive letter.

```powershell
cargo run --locked --example memfs --features platform-winfsp -- 'M:\'
# Or use Dokan
cargo run --locked --example memfs --features platform-dokan -- 'M:\'
```

Open the mount point from another terminal or your file manager to read `hello.txt`, create files and directories, or rename and delete them. Press Enter in the example's terminal to unmount and wait for the session to stop. Closing standard input also triggers that shutdown.

## Validation

```sh
cargo test --locked --no-default-features

# Linux
cargo test --locked --no-default-features --features platform-fuser

# Windows x86-64 MSVC
cargo test --locked --no-default-features --features platform-winfsp
cargo test --locked --no-default-features --features platform-dokan
cargo test --locked --no-default-features --features platform-winfsp,platform-dokan
```

On a target with the necessary driver and permissions, set `UFS_TEST_MOUNT` to a private, unused local drive root or Linux mount directory. Run `cargo test --locked --no-default-features --features <feature> --test native_mount -- --ignored --nocapture`. Never point the test at an existing mount or at application data. The [acceptance matrix](<docs/plans/ufs-shim-v1/acceptance.md>) distinguishes the retained smoke test from full release evidence.
