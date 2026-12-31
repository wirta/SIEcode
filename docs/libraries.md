# Libraries

SIECode is written by us, in Rust, on the operating system's own interfaces. **A new library needs the user's yes first.** Ask before you add one, and say what it is for, how many other packages it brings along (`cargo tree -p NAME`) and what writing it ourselves would take. The same goes for a feature of a library that brings new packages.

`cargo test` fails when `Cargo.lock` holds a package that isn't in the lists below, or when a library that SIECode uses directly has no row in the table. Add a name only after the yes. When a library goes, take its names out in the same change.

## What SIECode uses directly

| Library | What it does for SIECode |
| --- | --- |
| `egui` | Lays out the interface and makes the triangles that SIECode draws. |
| `egui-winit` | Turns what `winit` tells into what `egui` takes. |
| `winit` | The window itself: its messages, size, keys and mouse. |
| `arboard` | The clipboard: text, a copied image and copied files. |
| `windows-sys` | The declarations of Windows' own functions. |
| `libc` | The declarations of Linux' and macOS' own functions. |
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
ab_glyph ab_glyph_rasterizer adler2 ahash aho-corasick arboard base64 bitflags bytemuck
byteorder-lite bytes cfg-if clipboard-win crc32fast cursor-icon dpi ecolor egui egui-winit
emath epaint epaint_default_fonts error-code fallible-iterator fallible-streaming-iterator
fdeflate flate2 foldhash hashbrown hashlink http httparse image itoa libsqlite3-sys lock_api
log memchr miniz_oxide moxcms nohash-hasher num-traits once_cell owned_ttf_parser parking_lot
parking_lot_core percent-encoding pin-project-lite png profiling pxfm raw-window-handle regex
regex-automata regex-syntax rusqlite scopeguard serde serde_core serde_json simd-adler32
similar smallvec smol_str tracing tracing-core ttf-parser unicode-segmentation ureq ureq-proto
utf8-zero web-time windows-link windows-sys windows-targets windows_x86_64_msvc winit zerocopy
zmij zune-core zune-jpeg
```

## Also in the Linux program

It has all of the above except `clipboard-win`, `error-code`, `unicode-segmentation` and those with `windows` in their names.

```text
as-raw-xcb-connection calloop dlib gethostname libc libloading linux-raw-sys polling rustix
slab thiserror x11-dl x11rb x11rb-protocol xkbcommon-dl xkeysym
```

## Only for building, tests or other systems

`Cargo.lock` covers every system and every optional part, so most of these are never downloaded.

```text
android-activity android-properties atomic-waker autocfg block2 bumpalo bytemuck_derive cc
cfg_aliases combine concurrent-queue cookie cookie_store core-foundation core-foundation-sys
core-graphics core-graphics-types crossbeam-utils crunchy deranged dispatch dispatch2
displaydoc document-features equivalent errno fastrand fax find-msvc-tools foreign-types
foreign-types-macros foreign-types-shared form_urlencoded futures-core futures-task
futures-util getrandom half hermit-abi icu_collections icu_locale_core icu_normalizer
icu_normalizer_data icu_properties icu_properties_data icu_provider idna idna_adapter indexmap
jni jni-macros jni-sys jni-sys-macros jobserver js-sys libredox litemap litrs ndk ndk-context
ndk-sys num-conv num_enum num_enum_derive objc-sys objc2 objc2-app-kit objc2-cloud-kit
objc2-contacts objc2-core-data objc2-core-foundation objc2-core-graphics objc2-core-image
objc2-core-location objc2-encode objc2-foundation objc2-io-surface objc2-link-presentation
objc2-metal objc2-quartz-core objc2-symbols objc2-ui-kit objc2-uniform-type-identifiers
objc2-user-notifications orbclient pin-project pin-project-internal pkg-config plain
potential_utf powerfmt proc-macro-crate proc-macro2 quick-error quote r-efi redox_syscall
rustc_version rustversion same-file semver serde_derive shlex simd_cesu8 simdutf8
stable_deref_trait syn synstructure tempfile thiserror-impl tiff time time-core time-macros
tinystr tokio toml_datetime toml_edit toml_parser unicode-ident url utf8_iter utf_types vcpkg
version_check walkdir wasm-bindgen wasm-bindgen-futures wasm-bindgen-macro
wasm-bindgen-macro-support wasm-bindgen-shared web-sys weezl winapi-util
windows_aarch64_gnullvm windows_aarch64_msvc windows_i686_gnu windows_i686_gnullvm
windows_i686_msvc windows_x86_64_gnu windows_x86_64_gnullvm winnow writeable yoke yoke-derive
zerocopy-derive zerofrom zerofrom-derive zerotrie zerovec zerovec-derive zlib-rs
```

## Before a release

`python tests/third_party.py` checks that the lists are what the program for this system, Windows or Linux, really holds, that each library has a license to pass on, and that osv.dev knows no security problem in these versions. Update a library that has one. A report that doesn't concern SIECode goes into the script's `ACCEPTED`, with the reason.
