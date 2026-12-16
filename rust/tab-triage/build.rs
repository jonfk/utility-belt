//! Rebuild when the embedded extension or skill changes, and refuse to build
//! without a built extension.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=extension/dist");
    println!("cargo:rerun-if-changed=skill/tab-triage");

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("extension/dist/manifest.json");
    if !manifest.is_file() {
        panic!(
            "\n\n{} is missing: the extension is embedded in the binary and must be built first.\n\
             Run `pnpm install && pnpm run build` in extension/, then build again.\n\n",
            manifest.display()
        );
    }
}
