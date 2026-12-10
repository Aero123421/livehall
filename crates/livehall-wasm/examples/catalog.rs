//! Prints the catalogue of venues and rigs that the browser extension ships
//! as `browser-extension/engine/catalog.json`:
//!
//! ```text
//! cargo run --release -p livehall-wasm --example catalog > browser-extension/engine/catalog.json
//! ```

fn main() {
    match livehall_wasm::handle(r#"{"cmd":"catalog"}"#) {
        Ok(reply) => println!("{}", reply.text),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
