# Third-Party Notices & License Compliance

HikView itself is licensed under the `MIT` License (see [LICENSE](./LICENSE)).

## Native Runtime Dependency: `libmpv` / FFmpeg

HikView loads `libmpv` dynamically at runtime (`libmpv-2.dll` / `mpv-2.dll` on Windows, `libmpv.2.dylib` on macOS, `libmpv.so.2` on Linux).

- **`mpv` / `libmpv`**: Licensed under GPLv2+ or LGPLv2.1+ depending on build configuration (when built with `--enable-lgpl` vs GPL FFmpeg components).
- **FFmpeg**: Licensed under LGPLv2.1+ or GPLv2+/GPLv3+ depending on enabled codecs/filters (e.g. `libx264`, `libx265`).
- Before distributing binary releases bundling `libmpv-2.dll` or FFmpeg libraries, verify the exact build flags of the distributed `libmpv` package and include the corresponding LGPL/GPL license text and source offer as required by the library's license.

## Rust Crates

All Rust dependencies are declared in `Cargo.toml` and pinned in `Cargo.lock` with permissive open-source licenses (`MIT`, `Apache-2.0`, `BSD-3-Clause`, `ISC`, `MPL-2.0`, `Zlib`).
