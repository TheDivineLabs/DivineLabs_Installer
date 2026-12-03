#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use divinelabs_installer::{
    model::{CLASSIC, Link, Options, Product},
    package::{self, Package},
    paths, platform,
    transaction::{Engine, read_receipt},
};

#[path = "../classic.rs"]
mod classic;

#[derive(Parser)]
#[command(version, about = "DivineLabs Installer")]
struct Arguments {
    #[arg(long)]
    package: Option<PathBuf>,
    #[arg(long)]
    dir: Option<PathBuf>,
    #[arg(long)]
    uninstall: bool,
    #[arg(long)]
    silent: bool,
    #[arg(long)]
    no_integrations: bool,
    #[arg(long, requires = "uninstall")]
    remove_data: bool,
    #[cfg(windows)]
    #[arg(long, hide = true, requires = "uninstall")]
    wait_for: Option<u32>,
}

struct Session {
    product: Product,
    icon: Option<Vec<u8>>,
    cover: Option<Vec<u8>>,
    license: String,
    notices: String,
    entry: Option<String>,
    package: Option<PathBuf>,
    runtime: PathBuf,
    target: PathBuf,
    options: Options,
    uninstall: bool,
    remove_data: bool,
}

fn main() -> std::process::ExitCode {
    let args = Arguments::parse();
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            if !args.silent {
                let _ = rfd::MessageDialog::new()
                    .set_title("DivineLabs Installer")
                    .set_level(rfd::MessageLevel::Error)
                    .set_description(format!("{error:#}"))
                    .show();
            }
            if error.is::<package::Cancelled>() {
                3.into()
            } else {
                2.into()
            }
        }
    }
}

fn run(args: &Arguments) -> Result<()> {
    let current = std::env::current_exe()?;
    let runtime = current
        .parent()
        .context("Missing installer runtime directory")?
        .to_owned();
    let engine = Engine::new(platform::System);
    let cancel = AtomicBool::new(false);
    let options = Options {
        integrations: !args.no_integrations,
        ..Options::default()
    };
    let path = args
        .package
        .clone()
        .unwrap_or_else(|| runtime.join(package::FILE_NAME));
    if args.uninstall {
        let target = args.dir.as_deref().context("--uninstall requires --dir")?;
        #[cfg(windows)]
        {
            if let Some(pid) = args.wait_for {
                platform::wait_for_parent(pid)?;
            } else if platform::relocate_maintenance(
                target,
                &std::env::args_os().skip(1).collect::<Vec<_>>(),
            )? {
                return Ok(());
            }
        }
        if args.silent {
            engine.uninstall(target, args.remove_data, &cancel, |_| {})?;
            return Ok(());
        }
        engine.recover_interrupted(target)?;
    } else if args.silent {
        let package = Package::open(&path)?;
        let target = args.dir.clone().map_or_else(
            || platform::default_directory(&package.manifest.product),
            Ok,
        )?;
        for warning in engine.install(&path, &target, Some(&runtime), options, &cancel, |_| {})? {
            eprintln!("Warning: {warning}");
        }
        return Ok(());
    }

    let mut session = if args.uninstall {
        let target = args
            .dir
            .clone()
            .context("Installation directory is required")?;
        let receipt = read_receipt(&target)?.context("No installed copy found")?;
        let branding = target.join(paths::BRANDING);
        session(
            receipt.product,
            None,
            runtime,
            None,
            Some(target),
            options,
            true,
            |asset| {
                let path = paths::inside(&branding, asset)?;
                paths::no_links(&path)?;
                if !path.is_file() {
                    return Ok(None);
                }
                ensure!(
                    fs::metadata(&path)?.len() <= 16 * 1024 * 1024,
                    "Branding asset too large"
                );
                Ok(Some(fs::read(path)?))
            },
        )?
    } else if path.is_file() || args.package.is_some() {
        let mut package = Package::open(&path)?;
        session(
            package.manifest.product.clone(),
            Some(path),
            runtime,
            Some(package.manifest.entry_point.clone()),
            args.dir.clone(),
            options,
            false,
            |asset| package.asset(asset).map(Some),
        )?
    } else {
        let product = Product {
            id: "org.divinelabs.example".into(),
            name: "DivineLabs Installer".into(),
            publisher: "DivineLabs".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: "Your application. One configuration. Every desktop.".into(),
            links: vec![
                Link {
                    label: "GitHub".into(),
                    url: "https://github.com/TheDivineLabs/DivineLabs_Installer".into(),
                },
                Link {
                    label: "Documentation".into(),
                    url: "https://github.com/TheDivineLabs/DivineLabs_Installer#readme".into(),
                },
            ],
            ..Product::default()
        };
        session(
            product,
            None,
            runtime,
            None,
            args.dir.clone(),
            options,
            false,
            |_| Ok(None),
        )?
    };
    session.remove_data = args.remove_data;
    classic::run(session)
}

fn session(
    product: Product,
    package: Option<PathBuf>,
    runtime: PathBuf,
    entry: Option<String>,
    target: Option<PathBuf>,
    options: Options,
    uninstall: bool,
    mut asset: impl FnMut(&str) -> Result<Option<Vec<u8>>>,
) -> Result<Session> {
    ensure!(
        product.template == CLASSIC,
        "This package requires a different installer template"
    );
    let icon = product
        .branding
        .icon
        .as_deref()
        .map(&mut asset)
        .transpose()?
        .flatten();
    let cover = product
        .branding
        .cover
        .as_deref()
        .map(&mut asset)
        .transpose()?
        .flatten();
    let license = product
        .license
        .as_deref()
        .map(&mut asset)
        .transpose()?
        .flatten()
        .map_or_else(
            || include_str!("../../LICENSE").to_owned(),
            |bytes| String::from_utf8_lossy(&bytes).into_owned(),
        );
    let notices = component_notices(&runtime);
    let target = target.map_or_else(|| platform::default_directory(&product), Ok)?;
    Ok(Session {
        product,
        icon,
        cover,
        license,
        notices,
        entry,
        package,
        runtime,
        target,
        uninstall,
        options,
        remove_data: false,
    })
}

fn component_notices(runtime: &Path) -> String {
    let path = runtime.join("licenses");
    if let Ok(files) = paths::inventory(&path) {
        let text = files
            .iter()
            .filter_map(|file| {
                let content = fs::read_to_string(file).ok()?;
                Some(format!(
                    "{}\n\n{content}",
                    file.file_name()?.to_string_lossy()
                ))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        if !text.is_empty() {
            return text;
        }
    }
    "Component notices are included with the published runtime.".into()
}
