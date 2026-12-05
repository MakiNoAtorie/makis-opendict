//! Thin CLI over the `importer` library. Implemented from checkpoint 1.

fn main() -> anyhow::Result<()> {
    println!("{}", importer::describe());
    Ok(())
}
