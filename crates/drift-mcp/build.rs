fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=drift-mcp.rc");
    let version = [
        concat!("MCP_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
        concat!("MCP_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
        concat!("MCP_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
        concat!("MCP_VERSION=\"", env!("CARGO_PKG_VERSION"), "\""),
    ];
    embed_resource::compile("drift-mcp.rc", &version).manifest_required()?;
    Ok(())
}
