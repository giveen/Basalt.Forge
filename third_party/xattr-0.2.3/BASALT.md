# Vendored xattr 0.2.3

Upstream xattr 0.2.3 (MIT/Apache-2.0, licenses kept) with one change in `src/sys/mod.rs`:
on Linux and Android `ENOATTR` is `libc::ENODATA`. libc 0.2.191 no longer defines
`ENOATTR` on linux-gnu, which broke the build through gpui -> gpui_http_client ->
zed-async-tar 0.5.0-zed -> xattr 0.2.3.

Wired in through `[patch.crates-io]` in the root `Cargo.toml`. Remove both once gpui (or
zed-async-tar) depends on an xattr release that builds against current libc.
