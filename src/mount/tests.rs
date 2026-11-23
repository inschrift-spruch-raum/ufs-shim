use std::{
    path::Path,
    sync::{Arc, Mutex, Weak},
};

use crate::contract_fixture::Catalog;
use crate::platform::{NativeBindPhase, PlatformKind, test_owner};
use crate::{
    AccessIntent, AccessMode, Authorization, DispatchPolicy, DurabilityRequirement, Filesystem,
    KindConstraint, Mount, Name, NameAt, NodeAddress, OpenIntent, OpenMode, RequestClass,
    SharePolicy, StopReport, Target, VolumeOptions,
};

use super::select::Candidates;

fn target() -> &'static Path {
    #[cfg(windows)]
    let target = Path::new("X:\\");
    #[cfg(not(windows))]
    let target = Path::new("/mnt/ufs-test");
    target
}

const OPTIONS: VolumeOptions = VolumeOptions {
    mode: AccessMode::ReadOnly,
    durability: DurabilityRequirement::AllowVolatile,
    dispatch: DispatchPolicy::Serial,
};

#[test]
fn one_mount_can_stop_and_bind_again_with_the_same_config() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&calls);
    let candidates = Candidates::test(&[PlatformKind::WinFsp], {
        let sessions = Arc::clone(&sessions);
        move |_, session| {
            sessions.lock().unwrap().push(Arc::downgrade(session));
            let record = Arc::clone(&record);
            Ok(test_owner(
                Arc::clone(session),
                NativeBindPhase::OnBind,
                move |stage| {
                    record.lock().unwrap().push(stage);
                    Ok(())
                },
            ))
        }
    });
    let name = Name::parse("readme.txt").unwrap();
    let fs = Catalog::new(name.clone());
    let mut mount = Mount::with_candidates(fs, OPTIONS, candidates).unwrap();
    let config = mount.config().clone();
    assert_eq!(*config.options(), OPTIONS);
    assert!(calls.lock().unwrap().is_empty());

    for run in 0..2 {
        mount.bind(target()).unwrap();
        mount.mount().unwrap();
        let session = sessions.lock().unwrap()[run].upgrade().unwrap();
        assert!(std::ptr::eq(mount.config(), session.config()));
        {
            let request = session
                .enter(None, Authorization::Unverified, RequestClass::Application)
                .unwrap();
            let root = request
                .call(false, |fs, cx| {
                    fs.inspect(cx, Target::Node(NodeAddress::Root))
                })
                .unwrap();
            let intent = OpenIntent {
                mode: OpenMode::Existing,
                kind: KindConstraint::File,
                access: AccessIntent::READ_DATA,
                share: SharePolicy::NoWindowsSharing,
                create: None,
                allocation: None,
                delete_on_cleanup: false,
            };
            let opened = request
                .call(false, |fs, cx| {
                    let at = NameAt::Child {
                        parent: &root.node,
                        name: &name,
                    };
                    fs.open(cx, NodeAddress::Named(at), &intent)
                })
                .unwrap();
            let mut data = [0; 8];
            let read = request
                .call(false, |fs, cx| fs.read(cx, &opened.handle, 0, &mut data))
                .unwrap();
            assert_eq!(&data[..read.count], b"portable");
        }
        drop(session);
        mount.unmount().unwrap();
        assert_eq!(mount.wait().unwrap(), StopReport::Stopped);
        assert_eq!(mount.config(), &config);
        assert!(
            sessions
                .lock()
                .unwrap()
                .iter()
                .all(|session: &Weak<_>| session.upgrade().is_none())
        );
    }
    assert_eq!(
        *calls.lock().unwrap(),
        ["check", "bind", "start", "stop", "wait"].repeat(2)
    );
}
