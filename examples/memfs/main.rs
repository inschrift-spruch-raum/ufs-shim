//! Mount a small read-write filesystem backed by memory.

mod store;

use std::error::Error;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use ufs::{
    AccessMode, DispatchPolicy, DurabilityRequirement, Mount, Name, StopReport, VolumeOptions,
};

use store::MemFs;

const USAGE: &str = "memfs <absolute-mount-point>\n\
    Enable platform-fuser on Linux or platform-winfsp or platform-dokan on Windows x86-64 MSVC.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("memfs failed ({error})");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let (Some(arg), None) = (args.next(), args.next()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into());
    };
    if arg == "--help" || arg == "-h" {
        println!("{USAGE}");
        return Ok(());
    }

    let target = PathBuf::from(arg);
    if !target.is_absolute() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "use an absolute mount point").into(),
        );
    }
    if !cfg!(any(
        all(target_os = "linux", feature = "platform-fuser"),
        all(
            target_os = "windows",
            target_arch = "x86_64",
            target_env = "msvc",
            any(feature = "platform-winfsp", feature = "platform-dokan")
        )
    )) {
        return Err(io::Error::other(USAGE).into());
    }

    let fs = MemFs::for_mount_owner();
    fs.seed(Name::parse("hello.txt")?, b"Hello from ufs-shim memfs!\n")?;
    let mut mount = Mount::new(
        fs,
        VolumeOptions {
            mode: AccessMode::ReadWrite,
            durability: DurabilityRequirement::AllowVolatile,
            dispatch: DispatchPolicy::Serial,
        },
    )?;
    mount.bind(&target)?;
    mount.mount()?;

    println!("Mounted memfs on {}", target.display());
    println!("Press Enter to unmount. End of input also unmounts.");
    let input = io::stdin().read_line(&mut String::new());
    mount.unmount()?;
    if let StopReport::Disconnected { reason } = mount.wait()? {
        return Err(io::Error::other(reason).into());
    }
    input?;
    Ok(())
}
