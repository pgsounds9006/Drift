use std::error::Error;
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    let root = Path::new("../../contracts");
    println!("cargo:rerun-if-changed={}", root.join("drift/v1").display());
    let schema = protox::compile(
        [
            root.join("drift/v1/session.proto"),
            root.join("drift/v1/session_legacy.proto"),
            root.join("drift/v1/index.proto"),
            root.join("drift/v1/index_policy.proto"),
            root.join("drift/v1/index_engine.proto"),
            root.join("drift/v1/folder_size.proto"),
            root.join("drift/v1/search.proto"),
            root.join("drift/v1/action.proto"),
            root.join("drift/v1/menu.proto"),
            root.join("drift/v1/placement.proto"),
            root.join("drift/v1/selection.proto"),
            root.join("drift/v1/launch.proto"),
            root.join("drift/v1/keyboard.proto"),
            root.join("drift/v1/shortcuts.proto"),
            root.join("drift/v1/preferences.proto"),
            root.join("drift/v1/update.proto"),
        ],
        [root],
    )?;
    // Keep one Rust type for each shared item in the explorer and the plugin.
    let mut config = prost_build::Config::new();
    for name in ["PathValue", "ItemKind"] {
        config.extern_path(
            format!(".drift.v1.{name}"),
            format!("::drift_context::v1::{name}"),
        );
    }
    config
        .boxed(".drift.v1.ItemTarget.expected_identity")
        .boxed(".drift.v1.IndexConfigurationResult.outcome.configuration")
        .type_attribute(
            ".drift.v1.Preferences.Design",
            "#[derive(serde::Serialize, serde::Deserialize)] #[serde(default)]",
        )
        .type_attribute(
            ".drift.v1.Preferences.FileColumns",
            "#[derive(serde::Serialize, serde::Deserialize)] #[serde(default)]",
        )
        .enable_type_names()
        .compile_fds(schema)?;
    Ok(())
}
