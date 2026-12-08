use std::env::consts::ARCH;

use seccompiler::{BpfProgram, Error, SeccompAction, SeccompApply, SeccompFilter};

#[test]
fn test_apply_with_listener() {
    let filter: BpfProgram = SeccompFilter::new(
        vec![(libc::SYS_getpid, vec![])].into_iter().collect(),
        SeccompAction::Allow,
        SeccompAction::UserNotif,
        ARCH.try_into().unwrap(),
    )
    .unwrap()
    .try_into()
    .unwrap();

    let _listener = SeccompApply::new().apply_with_listener(&filter).unwrap();

    // Only one listener can exist per thread, so this shows that the first call created one.
    match SeccompApply::new().apply_with_listener(&filter) {
        Err(Error::Seccomp(err)) => assert_eq!(err.raw_os_error(), Some(libc::EBUSY)),
        other => panic!("expected EBUSY, got {:?}", other),
    }
}
