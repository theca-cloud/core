//! The browser's password strength scorer, a crate of its own so that it builds
//! to a WASM module of its own.
//!
//! Why not a function of `theca-client`: zxcvbn and its dictionaries are heavy,
//! and `theca-client`'s module is loaded by every page and every Worker, while
//! only the few pages where a password is chosen need the scorer. A package has
//! one library target, so a second WASM module takes a second crate (the other
//! way, a feature building `theca-client` twice, is harder to follow). It builds
//! beside the engine into `@theca/client/password/` (`scripts/release-ci.sh`),
//! and the web app imports it lazily (`web/src/lib/password.ts`).
//!
//! Why in the browser at all, rather than a call to the server: the strength bar
//! follows each keystroke. It scores with `common`'s code, the server's own, so
//! the bar and the server's verdict agree.

use wasm_bindgen::prelude::*;

/// A password's strength, as the server judges it: JSON
/// `{ score, warning, suggestions }`, the account's email counting against it.
#[wasm_bindgen]
pub fn strength(password: &str, email: &str) -> String {
    serde_json::to_string(&theca_common::password::strength(password, email))
        .expect("plain data serializes")
}
