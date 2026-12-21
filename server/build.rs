use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.parent().unwrap().to_path_buf();

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for top in ["web", "assets"] {
        let base = root.join(top);
        collect_files(&base, &base, top, &mut files);
    }

    // Keep build script re-running when these trees change.
    println!("cargo:rerun-if-changed={}", root.join("web").display());
    println!("cargo:rerun-if-changed={}", root.join("assets").display());

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let out_file = out_dir.join("embedded.rs");

    let mut code = String::new();
    code.push_str("pub static EMBEDDED_FILES: &[(&str, &[u8])] = &[\n");
    for (rel, path) in &files {
        let abs = path.to_string_lossy().replace('\\', "/");
        code.push_str(&format!(
            "    (\"{}\", include_bytes!(\"{}\")),\n",
            rel.replace('\\', "/"),
            abs
        ));
    }
    code.push_str("];\n");
    fs::write(out_file, code).unwrap();
}

fn collect_files(base: &Path, dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(base, &path, prefix, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(base.parent().unwrap())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            // rel already like "web/..." because base.parent is root
            let _ = prefix;
            out.push((rel, path));
        }
    }
}
