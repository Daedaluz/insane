# Third-party licences

inSANE itself is MIT OR Apache-2.0 ([LICENSE-MIT](../LICENSE-MIT), [LICENSE-APACHE](../LICENSE-APACHE)).
The packages also carry other people's work, under these licences:

| What | Where it goes | Licence | Texts |
|---|---|---|---|
| The Rust crates compiled into `insane` | every package (in the program) | mostly MIT and/or Apache-2.0; also BSD, ISC, Zlib, Unicode-3.0, MPL-2.0, OFL-1.1 and others, each crate's own | [rust-crates.txt](rust-crates.txt) |
| SANE (`libsane` and the genesys backend), built from [daedaluz/sane-backends, `genesys-opticfilm-8200i-gray-exposure`](https://gitlab.com/daedaluz/sane-backends/-/tree/genesys-opticfilm-8200i-gray-exposure) | every package, in `/usr/lib/insane/sane` | GPL-2.0-or-later, with SANE's exception for programs that link to it | [sane-backends/](sane-backends/) |
| libusb 1.0 (Ubuntu 22.04's) | the AppImage only; the other packages use the system's | LGPL-2.1-or-later | [libusb/](libusb/) |

The SANE commit a package was built from is in its `/usr/share/licenses/insane/sane-backends/SOURCE`
(in the AppImage, `usr/share/licenses/...`); its source is the fork above at that commit.
libusb's source is Ubuntu's `libusb-1.0` package (`apt source libusb-1.0`) or
[libusb/libusb](https://github.com/libusb/libusb).

LaMa's weights (`big-lama.pt`, Apache-2.0, [advimman/lama](https://github.com/advimman/lama)) are
not in the packages: inSANE downloads them when asked.

`rust-crates.txt` is made by `tools/third-party-licenses.sh`; run it again when `Cargo.lock`
changes.
