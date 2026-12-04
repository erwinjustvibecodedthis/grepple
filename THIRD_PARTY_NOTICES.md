# Third-party notices

Grepple is released under the MIT License (see `LICENSE`).

## ripgrep (external program, not bundled)

Grepple runs the `rg` executable that you install separately and talks to it
through its `--json` output. ripgrep is dual-licensed under the Unlicense and MIT.
Grepple does not include or redistribute ripgrep. If you ever ship `rg.exe`
together with Grepple, include ripgrep's license text alongside it.
https://github.com/BurntSushi/ripgrep

## Rust crates

Grepple depends on the crates listed in `Cargo.toml` and their transitive
dependencies (egui/eframe, egui_extras, rfd, serde_json, serde_yaml, regex, ...).
They are licensed under permissive terms (mostly MIT and/or Apache-2.0).

Compiled binaries also embed fonts that ship with egui (for example Hack, Ubuntu-Light,
Noto Emoji), which carry their own licenses (MIT, Ubuntu Font License, SIL OFL).

If you distribute binaries, generate a full notice file for the exact dependency set:

    cargo install cargo-about
    cargo about init
    cargo about generate about.hbs > THIRD_PARTY_LICENSES.html

and check the license allow-list with:

    cargo install cargo-deny
    cargo deny init
    cargo deny check licenses

## Trademarks

"MuleSoft", "Mule", "Anypoint", "CloudHub", "DataWeave" and "Salesforce" are trademarks
of Salesforce, Inc. "Google" is a trademark of Google LLC. Grepple is an independent
project and is not affiliated with, endorsed by, or sponsored by any of them.
Those names are used only to describe what the tool works with.
