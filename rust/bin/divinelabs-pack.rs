use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use divinelabs_installer::{
    bundle,
    model::{Application, Link, Options, Product, Progress, RUNTIMES, host_runtime},
    package::{self, Cancelled, Package},
    paths, platform,
    transaction::Engine,
};

#[derive(Parser)]
#[command(
    name = "divinelabs-pack",
    version,
    about = "DivineLabs Pack — build and manage application installers"
)]
struct Cli {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    Init {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    Validate {
        #[arg(long, default_value = "installer.json")]
        config: PathBuf,
    },
    Pack {
        #[arg(long, default_value = "installer.json")]
        config: PathBuf,
        #[arg(long, default_value_t = host_runtime())]
        runtime: String,
        #[arg(long)]
        output: PathBuf,
    },
    Build {
        #[arg(long, default_value = "installer.json")]
        config: PathBuf,
        #[arg(long, default_value_t = host_runtime())]
        runtime: String,
        #[arg(long)]
        runtime_dir: Option<PathBuf>,
        #[arg(long, default_value = "installer-output")]
        output: PathBuf,
    },
    Inspect {
        #[arg(long)]
        package: PathBuf,
    },
    Install {
        #[arg(long)]
        package: PathBuf,
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        runtime_dir: Option<PathBuf>,
        #[arg(long)]
        no_integrations: bool,
        #[arg(long)]
        no_desktop: bool,
        #[arg(long)]
        no_menu: bool,
    },
    Uninstall {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        remove_data: bool,
    },
    /// Write runtime.json beside the native desktop executable.
    RuntimeMetadata {
        #[arg(long, default_value_t = host_runtime())]
        runtime: String,
        #[arg(long)]
        output: PathBuf,
    },
}

fn main() -> std::process::ExitCode {
    if std::env::args_os().len() == 1 {
        use clap::CommandFactory;
        let _ = Cli::command().print_help();
        return std::process::ExitCode::SUCCESS;
    }
    match run(Cli::parse().command) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) if error.is::<Cancelled>() => {
            eprintln!("Cancelled. Installation changes were rolled back.");
            3.into()
        }
        Err(error) => {
            eprintln!("Error: {error:#}");
            2.into()
        }
    }
}

fn run(operation: Operation) -> Result<()> {
    match operation {
        Operation::Init { dir } => init(&dir)?,
        Operation::Validate { config } => {
            let product = package::read_product(&config)?;
            ensure!(
                !product.applications.is_empty(),
                "Configure at least one runtime"
            );
            let config = paths::normal(&config)?;
            let root = config.parent().context("Missing config parent")?;
            for (name, application) in &product.applications {
                ensure!(
                    RUNTIMES.contains(&name.as_str()),
                    "Unsupported runtime: {name}"
                );
                paths::relative(&application.entry_point)?;
                paths::no_links(&root.join(&application.source))?;
            }
            println!(
                "Valid: {} {}; {} runtimes.",
                product.name,
                product.version,
                product.applications.len()
            );
        }
        Operation::Pack {
            config,
            runtime,
            output,
        } => {
            let manifest = package::build(&config, &runtime, &output)?;
            println!(
                "Package: {} ({} files)",
                output.display(),
                manifest.files.len()
            );
        }
        Operation::Build {
            config,
            runtime,
            runtime_dir,
            output,
        } => {
            let current = std::env::current_exe()?;
            let runtime_dir = runtime_dir.unwrap_or_else(|| current.with_file_name("runtime"));
            let archive = bundle::build(&config, &runtime, &runtime_dir, &output)?;
            println!("Installer: {}", archive.display());
        }
        Operation::Inspect { package } => {
            let package = Package::open(&package)?;
            println!("{}", serde_json::to_string_pretty(&package.manifest)?);
        }
        Operation::Install {
            package,
            dir,
            runtime_dir,
            no_integrations,
            no_desktop,
            no_menu,
        } => {
            warnings(Engine::new(platform::System).install(
                &package,
                &dir,
                runtime_dir.as_deref(),
                Options {
                    integrations: !no_integrations,
                    desktop_shortcut: !no_desktop,
                    menu_shortcut: !no_menu,
                },
                &AtomicBool::new(false),
                progress,
            )?);
        }
        Operation::Uninstall { dir, remove_data } => {
            warnings(Engine::new(platform::System).uninstall(
                &dir,
                remove_data,
                &AtomicBool::new(false),
                progress,
            )?);
        }
        Operation::RuntimeMetadata { runtime, output } => {
            bundle::write_runtime_metadata(&output, &runtime)?
        }
    }
    Ok(())
}

fn warnings(warnings: Vec<String>) {
    for warning in warnings {
        eprintln!("Warning: {warning}");
    }
}

fn progress(event: Progress<'_>) {
    println!("{:3}% {}: {}", event.percent, event.phase, event.detail);
}

fn init(root: &Path) -> Result<()> {
    let root = paths::normal(root)?;
    paths::no_links(&root)?;
    let samples = [
        (
            "application/windows/hello.cmd",
            "@echo off\r\necho Installed with DivineLabs Installer.\r\npause\r\n",
        ),
        (
            "application/unix/hello.sh",
            "#!/bin/sh\nprintf 'Installed with DivineLabs Installer.\\n'\n",
        ),
        (
            "LICENSE.txt",
            "Example application license. Replace with your application's actual license.\n",
        ),
    ];
    for path in samples
        .iter()
        .map(|(path, _)| *path)
        .chain(["installer.json"])
    {
        let path = paths::inside(&root, path)?;
        paths::no_links(&path)?;
        ensure!(
            !path.exists(),
            "A sample file already exists: {}",
            path.display()
        );
    }
    let product = Product {
        schema: Some("https://raw.githubusercontent.com/TheDivineLabs/DivineLabs_Installer/main/schemas/installer.schema.json".into()),
        id: "org.example.hello".into(),
        name: "Hello Application".into(),
        publisher: "Example".into(),
        version: "1.0.0".into(),
        description: "A small application, ready to install.".into(),
        license: Some("LICENSE.txt".into()),
        links: [
            ("GitHub", "https://github.com/TheDivineLabs/DivineLabs_Installer"),
            ("Documentation", "https://github.com/TheDivineLabs/DivineLabs_Installer#readme"),
        ].into_iter().map(|(label, url)| Link { label: label.into(), url: url.into() }).collect(),
        applications: RUNTIMES.into_iter().map(|rid| {
            let (folder, entry) = if rid.starts_with("win-") { ("windows", "hello.cmd") } else { ("unix", "hello.sh") };
            (rid.into(), Application { source: format!("application/{folder}"), entry_point: entry.into(), executable_files: Vec::new() })
        }).collect(),
        ..Product::default()
    };
    for (path, contents) in samples {
        let path = root.join(path);
        fs::create_dir_all(path.parent().context("Missing sample parent")?)?;
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)?
            .write_all(contents.as_bytes())?;
    }
    let config = root.join("installer.json");
    let mut contents = tempfile::NamedTempFile::new_in(&root)?;
    serde_json::to_writer_pretty(&mut contents, &product)?;
    contents.persist_noclobber(&config)?;
    println!("Created {}", config.display());
    Ok(())
}
