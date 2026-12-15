//! The key releases are signed with, for the release pipeline:
//!
//! ```sh
//! UPDATE_SIGNING_KEY=<the release secret> cargo run -p openrp-core --example release-key
//! UPDATE_SIGNING_KEY=<the release secret> cargo run -p openrp-core --example release-key -- <manifest.json> <update-2.manifest>
//! ```
//!
//! The first prints the line `packaging/update-key-2.pub` holds: the public
//! half of the ML-DSA-87 key made from the secret. The second signs a
//! release's manifest with that key (`packaging/manifest.sh` does). The
//! secret is the one the releases before 0.3.8 were signed with; nothing
//! here writes it or the key made from it anywhere.

use std::path::Path;
use std::process::ExitCode;

use openrp_core::update;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = std::env::var("UPDATE_SIGNING_KEY")
        .map_err(|_| "UPDATE_SIGNING_KEY is not set: the release cannot be signed, and no app would take it.".into())
        .and_then(|secret| match args.as_slice() {
            [] => update::public_line(&secret).map(|line| println!("{line}")),
            [json, manifest] => sign(&secret, Path::new(json), Path::new(manifest)),
            _ => {
                Err("Give nothing for the public key, or <manifest.json> <update-2.manifest> to sign a release.".into())
            }
        });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

/// Signs the JSON in `json` into `manifest`.
fn sign(secret: &str, json: &Path, manifest: &Path) -> Result<(), String> {
    let bytes = std::fs::read(json).map_err(|e| format!("Could not read {}: {e}", json.display()))?;
    let signed = update::sign(secret, &bytes)?;
    std::fs::write(manifest, signed).map_err(|e| format!("Could not write {}: {e}", manifest.display()))
}
