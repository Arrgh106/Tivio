//! Regenerates `assets/app.css` with the Tailwind v4 standalone CLI when it
//! is available (`TAILWIND_BIN`, or `tools/tailwindcss[.exe]`). Without it the
//! committed `assets/app.css` is used; the build never fails because of CSS.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=TAILWIND_BIN");
    for path in ["tailwind.css", "templates", "src/web"] {
        println!("cargo:rerun-if-changed={path}");
    }

    let local = if cfg!(windows) {
        "tools/tailwindcss.exe"
    } else {
        "tools/tailwindcss"
    };
    let bin = match std::env::var_os("TAILWIND_BIN") {
        Some(bin) if !bin.is_empty() => PathBuf::from(bin),
        _ => PathBuf::from(local),
    };
    if !bin.is_file() {
        return;
    }
    println!("cargo:rerun-if-changed={}", bin.display());

    let status = Command::new(&bin)
        .args([
            "--input",
            "tailwind.css",
            "--output",
            "assets/app.css",
            "--minify",
        ])
        .output();
    match status {
        Ok(output) if output.status.success() => {}
        Ok(output) => println!(
            "cargo:warning=Tailwind fehlgeschlagen, eingecheckte assets/app.css bleibt: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(e) => println!(
            "cargo:warning=Tailwind nicht startbar ({e}), eingecheckte assets/app.css bleibt"
        ),
    }
}
