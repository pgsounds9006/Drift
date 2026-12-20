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

    // The optional feature consumes drift-core's generated contracts. Its
    // own script is not part of the explorer's protocol or generated module.
    #[cfg(feature = "onboarding")]
    {
        let root = std::path::Path::new("../../contracts");
        let script = root.join("drift/onboarding/v1/lesson.proto");
        println!("cargo:rerun-if-changed={}", script.display());
        println!("cargo:rerun-if-changed={}", root.join("drift/v1").display());
        let schema = protox::compile([script], [root])?;
        prost_build::Config::new()
            .extern_path(".drift.v1", "::drift_core::v1")
            .compile_fds(schema)?;
    }
    Ok(())
}
