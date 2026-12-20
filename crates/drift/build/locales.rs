use std::{
    collections::BTreeSet,
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
};

use unic_langid::LanguageIdentifier;

use crate::validation;

pub fn generate() -> Result<(), Box<dyn std::error::Error>> {
    let directory = Path::new("locales");
    println!("cargo:rerun-if-changed={}", directory.display());
    let english = directory.join("en.ftl");
    let resource = validation::parse(fs::read_to_string(&english)?)
        .map_err(|error| problem(&english, error))?;
    let default = validation::messages(&resource).map_err(|error| problem(&english, error))?;

    let mut tags = BTreeSet::new();
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("ftl") {
            continue;
        }
        let tag: LanguageIdentifier = path
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.parse().ok())
            .ok_or_else(|| problem(&path, "expected a BCP 47 language tag".into()))?;
        if !tags.insert(tag.clone()) {
            return Err(problem(&path, "duplicate language tag".into()).into());
        }
        let source = fs::read_to_string(&path)?;
        let resource = validation::parse(source).map_err(|error| problem(&path, error))?;
        validation::prepare(tag, resource, &default).map_err(|error| problem(&path, error))?;
        files.push(path);
    }

    let static_ids: Vec<_> = default
        .iter()
        .filter_map(|(id, args)| args.is_empty().then_some(*id))
        .collect();
    let mut generated = format!("const STATIC_IDS: &[&str] = &{static_ids:?};\n");
    writeln!(generated, "const SCHEMA: &[(&str, &[&str])] = &[")?;
    for (id, args) in &default {
        let args: Vec<_> = args.iter().copied().collect();
        writeln!(generated, "    ({id:?}, &{args:?}),")?;
    }
    writeln!(generated, "];")?;
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    stage_locales(&out, &files)?;

    writeln!(generated, "#[allow(dead_code)]\npub mod text {{")?;
    writeln!(generated, "    use super::{{Locale, Message}};")?;
    writeln!(
        generated,
        "    use fluent_bundle::{{FluentArgs, FluentValue}};"
    )?;
    for (index, id) in static_ids.iter().enumerate() {
        let name = id.replace('-', "_").to_ascii_uppercase();
        writeln!(
            generated,
            "    pub const {name}: Message = Message({index});"
        )?;
    }
    for (id, args) in default.iter().filter(|(_, args)| !args.is_empty()) {
        let name = id.replace('-', "_");
        write!(generated, "    pub fn {name}<'a>(locale: Locale")?;
        for arg in args {
            write!(
                generated,
                ", arg_{}: impl Into<FluentValue<'a>>",
                arg.replace('-', "_")
            )?;
        }
        writeln!(
            generated,
            ") -> String {{\n        let mut args = FluentArgs::new();"
        )?;
        for arg in args {
            writeln!(
                generated,
                "        args.set({arg:?}, arg_{});",
                arg.replace('-', "_")
            )?;
        }
        writeln!(generated, "        locale.format({id:?}, &args)\n    }}")?;
    }
    writeln!(generated, "}}")?;
    fs::write(out.join("locales.rs"), generated)?;
    Ok(())
}

fn problem(path: &Path, error: String) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {error}", path.display()),
    )
}

// OUT_DIR lives beneath the profile's build directory with either Cargo build layout.
fn stage_locales(out: &Path, files: &[PathBuf]) -> io::Result<()> {
    let profile = out
        .ancestors()
        .find(|part| part.file_name().is_some_and(|name| name == "build"))
        .and_then(Path::parent)
        .ok_or_else(|| io::Error::other("cannot locate Cargo's executable directory"))?;
    let directory = profile.join("locales");
    fs::create_dir_all(&directory)?;
    for path in files {
        let destination = directory.join(path.file_name().unwrap());
        let contents = fs::read(path)?;
        if fs::read(&destination).as_deref().ok() != Some(contents.as_slice()) {
            fs::write(destination, contents)?;
        }
    }
    Ok(())
}
