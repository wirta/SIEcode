# Libraries

SIECode is written by us, in Rust, on the operating system's own interfaces. **A new library needs the user's yes first.** Ask before you add one, and say what it is for, how many other packages it brings along (`cargo tree -p NAME`) and what writing it ourselves would take. The same goes for a feature of a library that brings new packages.

`cargo test` fails when `Cargo.lock` holds a package that isn't in the two lists below, or when a library that SIECode uses directly has no row in the table. Add a name only after the yes. When a library goes, take its names out in the same change.

## What SIECode uses directly

| Library | What it does for SIECode |
| --- | --- |
| `eframe` | The window, its controls and the drawing of text. Most of the names below come with it. |
| `wgpu` | Turns on Direct3D 12 in the window. |
| `winit` | Sees Ctrl+V when the clipboard holds an image. Part of the window. |
| `arboard` | Reads a copied image or copied files. Part of the window. |
| `windows-sys` | The declarations of Windows' own functions. |
| `rusqlite` | SQLite, the database of the map, the history and the notes. |
| `serde`, `serde_json` | JSON, which the agents, the settings and the MCP server use. |
| `image` | Reads and writes PNG, JPEG, BMP and icon files. |
| `ureq` | Talks to the local model over HTTP. |
| `regex` | The patterns that agents and users search with. |
| `similar` | Finds the changed lines of a file. |
| `base64` | Packs images into the messages to the agents. |
| `find-msvc-tools` | Finds Windows' resource compiler while SIECode is built. |
| `tempfile` | Folders for the tests. Not in the program. |

## In the Windows program

```text
ab_glyph ab_glyph_rasterizer adler2 ahash aho-corasick arboard arrayvec ash base64 bit-set
bit-vec bitflags bytemuck byteorder-lite bytes cfg-if clipboard-win codespan-reporting crc32fast
cursor-icon dpi ecolor eframe egui egui-wgpu egui-winit egui_glow emath epaint
epaint_default_fonts equivalent error-code fallible-iterator fallible-streaming-iterator
fdeflate flate2 foldhash form_urlencoded glow glutin glutin-winit glutin_egl_sys glutin_wgl_sys
gpu-alloc gpu-alloc-types gpu-allocator gpu-descriptor gpu-descriptor-types hashbrown hashlink
hexf-parse http httparse icu_collections icu_locale_core icu_normalizer icu_normalizer_data
icu_properties icu_properties_data icu_provider idna idna_adapter image indexmap itoa
khronos-egl libc libloading libsqlite3-sys litemap lock_api log memchr memoffset miniz_oxide
moxcms naga nohash-hasher num-traits once_cell ordered-float owned_ttf_parser parking_lot
parking_lot_core percent-encoding pin-project-lite png pollster potential_utf presser profiling
pxfm range-alloc raw-window-handle regex regex-automata regex-syntax renderdoc-sys rusqlite
rustc-hash scopeguard serde serde_core serde_json simd-adler32 similar smallvec smol_str spirv
stable_deref_trait static_assertions strum termcolor thiserror tinystr tracing tracing-core
ttf-parser type-map unicode-segmentation unicode-width unicode-xid ureq ureq-proto url utf8-zero
utf8_iter utf_types web-time webbrowser wgpu wgpu-core wgpu-hal wgpu-types winapi winapi-util
windows windows-core windows-link windows-result windows-strings windows-sys windows-targets
windows_x86_64_msvc winit writeable yoke zerocopy zerofrom zerotrie zerovec zmij zune-core
zune-jpeg
```

## Only for building, tests or other systems

`Cargo.lock` covers every system and every optional part, so most of these are never downloaded for the Windows program.

```text
android-activity android-properties android_system_properties atomic-waker autocfg block block2
bumpalo bytemuck_derive calloop calloop-wayland-source cc cfg_aliases cgl combine
concurrent-queue cookie cookie_store core-foundation core-foundation-sys core-graphics
core-graphics-types crossbeam-utils crunchy deranged dispatch dispatch2 displaydoc dlib
document-features downcast-rs errno fastrand fax find-msvc-tools foreign-types
foreign-types-macros foreign-types-shared futures-core futures-task futures-util gethostname
getrandom gl_generator half heck hermit-abi jni jni-macros jni-sys jni-sys-macros jobserver
js-sys khronos_api libredox linux-raw-sys litrs malloc_buf memmap2 metal ndk ndk-context ndk-sys
num-conv num_enum num_enum_derive objc objc-sys objc2 objc2-app-kit objc2-cloud-kit
objc2-contacts objc2-core-data objc2-core-foundation objc2-core-graphics objc2-core-image
objc2-core-location objc2-encode objc2-foundation objc2-io-surface objc2-link-presentation
objc2-metal objc2-quartz-core objc2-symbols objc2-ui-kit objc2-uniform-type-identifiers
objc2-user-notifications orbclient paste pin-project pin-project-internal pkg-config plain
polling powerfmt proc-macro-crate proc-macro2 quick-error quick-xml quote r-efi redox_syscall
rustc_version rustix rustversion same-file scoped-tls semver serde_derive shlex simd_cesu8
simdutf8 slab slotmap smithay-client-toolkit smithay-clipboard strum_macros syn synstructure
tempfile thiserror-impl tiff time time-core time-macros tokio toml_datetime toml_edit
toml_parser unicode-ident vcpkg version_check walkdir wasm-bindgen wasm-bindgen-futures
wasm-bindgen-macro wasm-bindgen-macro-support wasm-bindgen-shared wayland-backend wayland-client
wayland-csd-frame wayland-cursor wayland-protocols wayland-protocols-experimental
wayland-protocols-misc wayland-protocols-wlr wayland-scanner wayland-sys web-sys weezl
winapi-i686-pc-windows-gnu winapi-x86_64-pc-windows-gnu windows-implement windows-interface
windows_aarch64_gnullvm windows_aarch64_msvc windows_i686_gnu windows_i686_gnullvm
windows_i686_msvc windows_x86_64_gnu windows_x86_64_gnullvm winnow x11rb x11rb-protocol xcursor
xkbcommon-dl xkeysym xml-rs yoke-derive zerocopy-derive zerofrom-derive zerovec-derive zlib-rs
```

## Before a release

`python tests/third_party.py` checks that the first list is what the Windows program really holds, that each library has a license to pass on, and that osv.dev knows no security problem in these versions. Update a library that has one. A report that doesn't concern SIECode goes into the script's `ACCEPTED`, with the reason.
