#![allow(clippy::undocumented_unsafe_blocks)]

use std::collections::BTreeMap;
use std::env::consts::ARCH;
use std::io;
use std::os::unix::io::AsRawFd;
use std::sync::mpsc::channel;
use std::thread;

use seccompiler::{BpfProgram, Error, SeccompAction, SeccompApply, SeccompFilter};

#[test]
fn test_apply_with_listener_empty_filter() {
    assert!(matches!(
        SeccompApply::new().apply_with_listener(&Vec::new()),
        Err(Error::EmptyFilter)
    ));
}

/// Only one listener can exist per thread. Asserts that the second listener fails with EBUSY.
#[test]
fn test_apply_with_listener_ebusy() {
    // No rules, so the match action is never used.
    let filter: BpfProgram = SeccompFilter::new(
        BTreeMap::new(),
        SeccompAction::Allow,
        SeccompAction::UserNotif,
        ARCH.try_into().unwrap(),
    )
    .unwrap()
    .try_into()
    .unwrap();
    thread::spawn(move || {
        let _listener = SeccompApply::new().apply_with_listener(&filter).unwrap();

        match SeccompApply::new().apply_with_listener(&filter) {
            Err(Error::Seccomp(err)) => assert_eq!(err.kind(), io::ErrorKind::ResourceBusy),
            other => panic!("expected EBUSY, got {:?}", other),
        }
    })
    .join()
    .unwrap();
}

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

    const SPOOFED_PID: i32 = 42;
    let ppid = unsafe { libc::getppid() };
    let (tx, rx) = channel();

    let filtered = thread::spawn(move || {
        tx.send(SeccompApply::new().apply_with_listener(&filter).unwrap())
            .unwrap();

        // Not notified. The supervisor should not get this syscall
        assert_eq!(unsafe { libc::getppid() }, ppid);

        // Blocks until the supervisor responds with a spoofed response
        assert_eq!(unsafe { libc::getpid() }, SPOOFED_PID);
    });

    // the main thread acts as the supervisor, take and read the OwnedFd
    let listener = rx.recv().unwrap();
    let mut notif: libc::seccomp_notif = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::ioctl(
            listener.as_raw_fd(),
            libc::SECCOMP_IOCTL_NOTIF_RECV,
            &mut notif,
        )
    };
    assert_eq!(rc, 0, "{}", io::Error::last_os_error());

    // the intercepted syscall should be getpid, and not getppid or anything else
    assert_eq!(i64::from(notif.data.nr), libc::SYS_getpid);

    // return a spoofed `42` return value from `getpid`
    let mut resp = libc::seccomp_notif_resp {
        id: notif.id,
        val: i64::from(SPOOFED_PID),
        error: 0, // getpid can never fail, but can be spoofed by seccomp
        flags: 0, // do not pass through to the actual sycall
    };
    let rc = unsafe {
        libc::ioctl(
            listener.as_raw_fd(),
            libc::SECCOMP_IOCTL_NOTIF_SEND,
            &mut resp,
        )
    };
    assert_eq!(rc, 0, "{}", io::Error::last_os_error());

    filtered.join().unwrap();
}
