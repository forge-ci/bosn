//! Rewrites the checked-in schema and TypeScript after an intentional
//! contract change: `soldr cargo run -p forge-events --example regenerate`.

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for (relative, text) in forge_events::GENERATED.iter().map(|(p, f)| (p, f())) {
        std::fs::write(root.join(relative), text).expect("write a generated file");
        println!("wrote crates/forge-events/{relative}");
    }
}
