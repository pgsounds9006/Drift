#[path = "build/locales.rs"]
mod locales;
#[path = "src/localization/validation.rs"]
mod validation;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    locales::generate()?;
    println!("cargo:rerun-if-changed=resources/drift.rc");
    println!("cargo:rerun-if-changed=resources/launcher.rc");
    println!("cargo:rerun-if-changed=resources/drift.ico");
    let version = [
        concat!("DRIFT_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
        concat!("DRIFT_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
        concat!("DRIFT_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
        concat!("DRIFT_VERSION=\"", env!("CARGO_PKG_VERSION"), "\""),
    ];
    embed_resource::compile_for("resources/drift.rc", ["DriftExplorer"], &version)
        .manifest_required()?;
    embed_resource::compile_for("resources/launcher.rc", ["DriftLauncher"], &version)
        .manifest_required()?;

    // Compile private protocols in the adapter, reusing public value types.
    let root = std::path::Path::new("../../contracts");
    let schemas = [
        root.join("drift/windows/v1/menu_cache.proto"),
        #[cfg(feature = "onboarding")]
        root.join("drift/onboarding/v1/lesson.proto"),
    ];
    for schema in &schemas {
        println!("cargo:rerun-if-changed={}", schema.display());
    }
    println!("cargo:rerun-if-changed={}", root.join("drift/v1").display());
    prost_build::Config::new()
        .extern_path(".drift.v1", "::drift_core::v1")
        .compile_fds(protox::compile(schemas, [root])?)?;
    Ok(())
}
