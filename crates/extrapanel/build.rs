//! The web UI is embedded from `web/dist`. On a fresh checkout it has not been
//! built yet, so create a placeholder page; that way `cargo build` always works
//! and the real UI is a separate `npm run build` step (done by CI for releases).

use std::path::Path;

fn main() {
    let dist = Path::new("../../web/dist");
    let index = dist.join("index.html");
    if !index.exists() {
        let _ = std::fs::create_dir_all(dist);
        let _ = std::fs::write(
            &index,
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>ExtraPanel</title></head>\
             <body style=\"font-family:system-ui;background:#08090A;color:#F7F8F8;padding:2rem\">\
             <h1>ExtraPanel</h1><p>The web interface has not been built. Run <code>npm install &amp;&amp; npm run build</code> \
             in <code>web/</code> and rebuild the panel.</p></body></html>",
        );
    }
    println!("cargo:rerun-if-changed=../../web/dist");
    println!("cargo:rerun-if-changed=build.rs");
}
