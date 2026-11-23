#![cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan")),
))]

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use ufs::{AccessMode, DispatchPolicy, DurabilityRequirement, Mount, StopReport, VolumeOptions};

#[path = "support/native.rs"]
mod native;

#[test]
#[ignore = "requires a private test mount target in UFS_TEST_MOUNT and the native driver"]
fn reads_its_own_changes_across_rebind() {
    let target = PathBuf::from(std::env::var_os("UFS_TEST_MOUNT").expect("set UFS_TEST_MOUNT"));
    #[cfg(target_os = "linux")]
    // SAFETY: these identity queries have no caller preconditions.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    #[cfg(windows)]
    let (uid, gid) = (0, 0);
    let store = native::Store::new(uid, gid);
    store
        .seed(ufs::Name::parse("catalog.txt").unwrap(), b"from downstream")
        .unwrap();
    let mut mounted = Mount::new(
        store,
        VolumeOptions {
            mode: AccessMode::ReadWrite,
            durability: DurabilityRequirement::AllowVolatile,
            dispatch: DispatchPolicy::Serial,
        },
    )
    .unwrap();
    let dir = target.join("dir");
    let first = dir.join("mémo.txt");
    let renamed = dir.join("renamed.txt");
    mounted.bind(&target).unwrap();
    mounted.mount().unwrap();
    assert_eq!(
        fs::read(target.join("catalog.txt")).unwrap(),
        b"from downstream"
    );
    fs::create_dir(&dir).unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&first)
        .unwrap();
    file.write_all(b"abc").unwrap();
    file.seek(SeekFrom::Start(1)).unwrap();
    file.write_all(b"Z").unwrap();
    fs::rename(&first, &renamed).unwrap();
    let mut append = OpenOptions::new().append(true).open(&renamed).unwrap();
    append.write_all(b"!").unwrap();
    append.sync_all().unwrap();
    drop(append);
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut appended = [0; 4];
    file.read_exact(&mut appended).unwrap();
    assert_eq!(&appended, b"aZc!");
    file.set_len(3).unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"aZc");
    assert_eq!(
        fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>(),
        ["renamed.txt"]
    );
    drop(file);
    mounted.unmount().unwrap();
    assert_eq!(mounted.wait().unwrap(), StopReport::Stopped);
    mounted.bind(&target).unwrap();
    mounted.mount().unwrap();
    assert_eq!(fs::read(&renamed).unwrap(), b"aZc");
    fs::remove_file(&renamed).unwrap();
    fs::remove_dir(&dir).unwrap();
    mounted.unmount().unwrap();
    assert_eq!(mounted.wait().unwrap(), StopReport::Stopped);
}
