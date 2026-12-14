//! The key releases are signed with, for the owner and the release pipeline:
//!
//! ```sh
//! cargo run -p openrp-core --example release-key
//! UPDATE_SIGNING_KEY_2=<the secret line> cargo run -p openrp-core --example release-key -- <manifest.json> <update-2.manifest>
//! ```
//!
//! The first makes a key: its public half goes into
//! `packaging/update-key-2.pub` (commit it), and its secret line is printed
//! once, to be kept as the Actions secret `UPDATE_SIGNING_KEY_2` and nowhere
//! in the repository. The second signs a release's manifest with it
//! (`packaging/manifest.sh` does).

use std::path::Path;
use std::process::ExitCode;

use openrp_core::update;

/// Where the public half is kept, to be compiled into the app.
const PUBLIC: &str = "packaging/update-key-2.pub";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.as_slice() {
        [] => make(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(PUBLIC)),
        [json, manifest] => sign(Path::new(json), Path::new(manifest)),
        _ => Err("Give nothing to make a key, or <manifest.json> <update-2.manifest> to sign a release.".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

/// Makes a key, unless there is one: every installed copy believes only the
/// key it was built with, so replacing it is never done in passing.
fn make(public: &Path) -> Result<(), String> {
    if std::fs::read_to_string(public).is_ok_and(|held| !held.trim().is_empty()) {
        return Err(format!(
            "{PUBLIC} already holds a key, and installed copies believe only that one. Empty the file first if no \
             release was signed with it yet."
        ));
    }
    let (secret, line) = update::new_key()?;
    std::fs::write(public, format!("{line}\n")).map_err(|e| format!("Could not write {PUBLIC}: {e}"))?;
    eprintln!(
        "Wrote the public key to {PUBLIC}: commit it.\nThe line below is the private key. Save it as the Actions \
         secret UPDATE_SIGNING_KEY_2 and somewhere safe of your own; it is not shown again, and whoever has it can \
         sign an update.\n"
    );
    println!("{secret}");
    Ok(())
}

/// Signs the JSON in `json` into `manifest`, with the key in the environment.
fn sign(json: &Path, manifest: &Path) -> Result<(), String> {
    let key = std::env::var("UPDATE_SIGNING_KEY_2")
        .map_err(|_| "UPDATE_SIGNING_KEY_2 is not set: the release cannot be signed, and no app would take it.")?;
    let bytes = std::fs::read(json).map_err(|e| format!("Could not read {}: {e}", json.display()))?;
    let signed = update::sign(&key, &bytes)?;
    std::fs::write(manifest, signed).map_err(|e| format!("Could not write {}: {e}", manifest.display()))
}
