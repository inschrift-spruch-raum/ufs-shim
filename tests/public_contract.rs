mod support;

use std::ffi::OsStr;
use support::fixtures::Catalog;
use ufs::{
    AccessIntent, Filesystem, KindConstraint, Name, NameAt, NodeAddress, OpenIntent, OpenMode,
    SharePolicy, SyncScopes, WindowsAttrs,
};

#[test]
fn downstream_can_preserve_a_portable_component() {
    let name = Name::parse("Récap-東京.txt").expect("portable UTF-8 component");
    assert_eq!(name.as_os_str(), OsStr::new("Récap-東京.txt"));
    let address = NodeAddress::<<Catalog as Filesystem>::Node>::Named(NameAt::FromRoot(
        std::slice::from_ref(&name),
    ));
    let intent = OpenIntent {
        mode: OpenMode::Existing,
        kind: KindConstraint::File,
        access: AccessIntent::READ_DATA,
        share: SharePolicy::NoWindowsSharing,
        create: None,
        allocation: None,
        delete_on_cleanup: false,
    };
    assert!(
        matches!(address, NodeAddress::Named(NameAt::FromRoot([component])) if component == &name)
    );
    assert!(intent.access.contains(AccessIntent::READ_DATA));
    let _downstream = Catalog::new(name);
}

#[test]
fn downstream_can_combine_sync_scopes_and_update_attributes() {
    let scopes = SyncScopes::FILE_DATA_AND_METADATA | SyncScopes::DIRECTORY;
    assert!(scopes.contains(SyncScopes::DIRECTORY));
    assert!(!scopes.contains(SyncScopes::FILE_DATA | SyncScopes::DIRECTORY));
    assert!(!SyncScopes::default().contains(SyncScopes::VOLUME));

    let original = WindowsAttrs::HIDDEN | WindowsAttrs::ARCHIVE;
    let updated = (original | WindowsAttrs::READ_ONLY).difference(WindowsAttrs::HIDDEN);
    assert!(updated.contains(WindowsAttrs::READ_ONLY | WindowsAttrs::ARCHIVE));
    assert!(!updated.contains(WindowsAttrs::HIDDEN));
    assert!(!WindowsAttrs::default().contains(WindowsAttrs::READ_ONLY));
}
