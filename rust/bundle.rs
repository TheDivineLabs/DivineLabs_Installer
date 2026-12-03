use std::{
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use flate2::{Compression, write::GzEncoder};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    model::{CLASSIC, RuntimeInfo},
    package::{self, FILE_NAME},
    paths,
};

pub fn build(config: &Path, rid: &str, runtime_directory: &Path, output: &Path) -> Result<PathBuf> {
    let runtime_directory = paths::normal(runtime_directory)?;
    let output = paths::normal(output)?;
    paths::no_links(&output)?;
    ensure!(
        !output.starts_with(&runtime_directory) && !runtime_directory.starts_with(&output),
        "Use an output directory separate from the runtime source"
    );
    if output.exists() {
        ensure!(
            fs::read_dir(&output)?.next().is_none(),
            "Choose a new, empty output directory"
        );
    }
    let runtime: RuntimeInfo = paths::read_json(&runtime_directory.join("runtime.json"))?;
    ensure!(
        runtime.runtime == rid
            && ((runtime.format_version == 2 && runtime.native_aot)
                || (runtime.format_version == 3
                    && runtime.implementation.as_deref() == Some("rust"))),
        "A matching Rust or Native AOT runtime is required"
    );
    ensure!(
        runtime.template == package::read_product(config)?.template,
        "Product template differs from runtime template"
    );
    ensure!(
        paths::inside(&runtime_directory, &runtime.entry_point)?.is_file(),
        "Runtime executable is missing"
    );
    let parent = output.parent().context("Missing output parent")?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let pack = stage.path().join(FILE_NAME);
    let manifest = package::build(config, rid, &pack)?;
    let name = format!("{}-{rid}", manifest.product.id);
    let is_mac = rid.starts_with("osx-");
    let bundle = stage.path().join(if is_mac {
        format!("{name}.app")
    } else {
        name.clone()
    });
    let runtime_root = if is_mac {
        bundle.join("Contents/MacOS")
    } else {
        bundle.clone()
    };
    fs::create_dir_all(&runtime_root)?;
    for source in paths::inventory(&runtime_directory)? {
        let path = paths::portable(&runtime_directory, &source)?;
        if !paths::runtime_file(&path) {
            continue;
        }
        let destination = paths::inside(&runtime_root, &path)?;
        fs::create_dir_all(destination.parent().context("Missing runtime parent")?)?;
        fs::copy(source, destination)?;
    }
    fs::rename(pack, runtime_root.join(FILE_NAME))?;
    if is_mac {
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\"><dict>\
             <key>CFBundleExecutable</key><string>{}</string>\
             <key>CFBundleIdentifier</key><string>{}.installer</string>\
             <key>CFBundleName</key><string>{} Installer</string>\
             <key>CFBundlePackageType</key><string>APPL</string>\
             <key>CFBundleShortVersionString</key><string>{}</string>\
             <key>NSHighResolutionCapable</key><true/></dict></plist>\n",
            xml(&runtime.entry_point),
            xml(&manifest.product.id),
            xml(&manifest.product.name),
            env!("CARGO_PKG_VERSION"),
        );
        fs::write(bundle.join("Contents/Info.plist"), plist)?;
    }
    let linux = rid.starts_with("linux-");
    let archive_name = if linux {
        format!("{name}-installer.tar.gz")
    } else {
        format!("{name}-installer.zip")
    };
    let archive = fs::File::create(stage.path().join(&archive_name))?;
    if linux {
        let mut archive = tar::Builder::new(GzEncoder::new(archive, Compression::default()));
        for path in paths::inventory(&bundle)? {
            let name = paths::portable(stage.path(), &path)?;
            let input = fs::File::open(&path)?;
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(input.metadata()?.len());
            header.set_mode(mode(&path, &runtime_root, &runtime.entry_point));
            header.set_mtime(0);
            archive.append_data(&mut header, name, input)?;
        }
        archive.into_inner()?.finish()?.sync_all()?;
    } else {
        let mut archive = ZipWriter::new(archive);
        for path in paths::inventory(&bundle)? {
            let mut input = fs::File::open(&path)?;
            archive.start_file(
                paths::portable(stage.path(), &path)?,
                SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(mode(&path, &runtime_root, &runtime.entry_point))
                    .large_file(input.metadata()?.len() > u32::MAX as u64),
            )?;
            io::copy(&mut input, &mut archive)?;
        }
        archive.finish()?.sync_all()?;
    }
    if output.exists() {
        fs::remove_dir(&output).context("Output directory was filled during packaging")?;
    }
    fs::rename(stage.path(), &output)?;
    Ok(output.join(archive_name))
}

fn mode(path: &Path, root: &Path, executable: &str) -> u32 {
    if path == root.join(executable) {
        return 0o755;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).map_or(0o644, |value| value.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    0o644
}

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn write_runtime_metadata(output: &Path, rid: &str) -> Result<()> {
    ensure!(crate::model::RUNTIMES.contains(&rid), "Unsupported runtime");
    let entry = if rid.starts_with("win-") {
        "DivineLabs.Installer.exe"
    } else {
        "DivineLabs.Installer"
    };
    paths::write_json(
        &output.join("runtime.json"),
        &RuntimeInfo {
            format_version: 3,
            runtime: rid.to_owned(),
            entry_point: entry.to_owned(),
            native_aot: false,
            implementation: Some("rust".into()),
            template: CLASSIC.into(),
        },
    )
}
