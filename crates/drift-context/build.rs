use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new("../../contracts");
    for name in ["context", "item"] {
        println!(
            "cargo:rerun-if-changed={}/drift/v1/{name}.proto",
            root.display()
        );
    }
    let schema = protox::compile([root.join("drift/v1/context.proto")], [root])?;
    prost_build::Config::new()
        .boxed(".drift.v1.ItemTarget.expected_identity")
        .enable_type_names()
        .compile_fds(schema)?;
    Ok(())
}
