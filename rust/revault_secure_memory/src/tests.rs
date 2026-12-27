#[cfg(not(target_arch = "wasm32"))]
use std::{
    env,
    process::{Command, Stdio},
};

use crate::memory_region::page_size;
use crate::{
    allocation_chunk_bytes, read_access, secure_memory_capabilities,
    set_weakened_allocation_allowed, weakened_allocation_allowed, AllocationSecurity, Error,
    SecureString, SecureVec,
};

#[cfg(any(unix, windows))]
use crate::memory_region::MemoryRegion;

#[test]
fn secure_string_round_trips_utf8() {
    let mut secret = SecureString::new();
    secret.try_push_byte(b'a').unwrap();
    secret.try_push_utf8_char('b').unwrap();
    secret.try_push_utf8_char('c').unwrap();

    assert_eq!(secret.with_str(|text| text.to_owned()).unwrap(), "abc");
    secret
        .with_bytes(|bytes| assert_eq!(bytes, b"abc"))
        .unwrap();
    assert!(format!("{secret:?}").contains("redacted"));
}

#[test]
fn nested_access_reuses_one_guard() {
    let first = SecureString::try_from_bytes(b"alpha".to_vec()).unwrap();
    let second = SecureString::try_from_bytes(b"bravo".to_vec()).unwrap();

    let combined = read_access(|access| {
        access.with_str(&first, |left| {
            read_access(|nested| {
                nested
                    .with_str(&second, |right| format!("{left}:{right}"))
                    .unwrap()
            })
        })
    })
    .unwrap();

    assert_eq!(combined, "alpha:bravo");
}

#[test]
fn mutation_fails_while_read_access_is_active() {
    let secret = SecureString::try_from_bytes(b"alpha".to_vec()).unwrap();
    let mut other = SecureString::new();

    let err = read_access(|access| {
        access
            .with_str(&secret, |_| other.try_push_byte(b'!'))
            .unwrap()
    })
    .unwrap_err();

    assert_eq!(err, Error::ReadAccessActive);
}

#[test]
fn drop_during_read_access_is_deferred() {
    let secret = SecureString::try_from_bytes(b"alpha".to_vec()).unwrap();
    let mut temporary = Some(SecureString::try_from_bytes(b"temporary".to_vec()).unwrap());

    read_access(|access| {
        access
            .with_str(&secret, |_| {
                drop(temporary.take().unwrap());
            })
            .unwrap();
    });

    let replacement = SecureString::try_from_bytes(b"replacement".to_vec()).unwrap();
    assert_eq!(replacement.with_str(str::to_owned).unwrap(), "replacement");
}

#[test]
fn secure_vec_grow_and_zeroize() {
    let mut bytes = SecureVec::new();
    for index in 0..200 {
        bytes.try_push(index as u8).unwrap();
    }

    assert_eq!(bytes.len(), 200);
    assert_eq!(bytes.capacity_for_test(), 256);
    assert_eq!(bytes.try_pop().unwrap(), Some(199));
    bytes.zeroize().unwrap();
    assert!(bytes.is_empty());
    bytes.with_bytes(|bytes| assert!(bytes.is_empty())).unwrap();
}

#[test]
fn secure_vec_uses_smallest_secure_size_class() {
    assert_eq!(SecureVec::new().capacity_for_test(), 0);
    assert_secure_vec_capacity(1, 64);
    assert_secure_vec_capacity(64, 64);
    assert_secure_vec_capacity(65, 128);
    assert_secure_vec_capacity(128, 128);
    assert_secure_vec_capacity(129, 256);
    assert_secure_vec_capacity(255, 256);
    assert_secure_vec_capacity(257, 512);
    assert_secure_vec_capacity(4096, 4096);
    let page_size = page_size();
    assert_secure_vec_capacity(4097, 4097usize.div_ceil(page_size) * page_size);
}

fn assert_secure_vec_capacity(len: usize, expected_capacity: usize) {
    let bytes = SecureVec::try_from_slice(&vec![0xa5; len]).unwrap();
    assert_eq!(bytes.len(), len);
    assert_eq!(bytes.capacity_for_test(), expected_capacity);
}

#[test]
fn secure_vec_support_values_at_default_chunk_boundary() {
    assert_secure_vec_round_trip_with_len(allocation_chunk_bytes());
}

#[test]
fn secure_vec_support_values_larger_than_default_chunk() {
    assert_secure_vec_round_trip_with_len(allocation_chunk_bytes() + 8192);
}

fn assert_secure_vec_round_trip_with_len(len: usize) {
    let payload = (0..len)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();

    let mut bytes = SecureVec::try_from_vec(payload.clone()).unwrap();
    assert_eq!(bytes.len(), len);
    bytes
        .with_bytes(|stored| {
            assert_eq!(stored.len(), len);
            assert_eq!(&stored[..64], &payload[..64]);
            assert_eq!(&stored[len - 64..], &payload[len - 64..]);
        })
        .unwrap();

    let cloned = bytes.try_clone().unwrap();
    cloned
        .with_bytes(|stored| assert_eq!(stored, payload.as_slice()))
        .unwrap();

    {
        read_access(|access| {
            access
                .with_bytes(&bytes, |stored| assert_eq!(stored[4096], payload[4096]))
                .unwrap();
        });
    }

    bytes.zeroize().unwrap();
    assert!(bytes.is_empty());
    bytes
        .with_bytes(|stored| assert!(stored.is_empty()))
        .unwrap();
}

#[test]
fn allocation_chunk_defaults_match_platform_budget() {
    #[cfg(not(target_os = "android"))]
    assert_eq!(allocation_chunk_bytes(), 64 * 1024);
    #[cfg(target_os = "android")]
    assert_eq!(allocation_chunk_bytes(), page_size());
}

#[test]
fn weakened_allocation_is_explicit_opt_in() {
    // The production opt-in is process-wide. Do not allow parallel native
    // tests to accidentally inherit it while allocating their own memory.
    #[cfg(any(unix, windows))]
    if !run_native_test_in_own_process("tests::weakened_allocation_is_explicit_opt_in") {
        return;
    }
    let original = weakened_allocation_allowed();
    set_weakened_allocation_allowed(true);
    assert!(weakened_allocation_allowed());
    set_weakened_allocation_allowed(original);

    let capabilities = secure_memory_capabilities();
    assert_eq!(capabilities.memory_locked, cfg!(any(unix, windows)));
}

#[test]
fn capabilities_match_target_family() {
    let capabilities = secure_memory_capabilities();

    if cfg!(any(unix, windows)) {
        assert_eq!(capabilities.security, AllocationSecurity::Hardened);
        assert!(capabilities.memory_locked);
        assert!(capabilities.page_protected);
        assert!(capabilities.guard_pages);
    } else {
        assert_eq!(capabilities.security, AllocationSecurity::Weakened);
        assert!(!capabilities.memory_locked);
        assert!(!capabilities.page_protected);
        assert!(!capabilities.guard_pages);
    }

    assert_eq!(
        capabilities.dump_excluded,
        cfg!(any(target_os = "linux", target_os = "android"))
    );
    assert_eq!(
        capabilities.fork_excluded,
        cfg!(any(target_os = "linux", target_os = "android"))
    );
}

#[test]
#[cfg(not(any(unix, windows)))]
fn weakened_targets_require_explicit_opt_in() {
    let original = weakened_allocation_allowed();
    set_weakened_allocation_allowed(false);
    assert_eq!(
        SecureString::try_from_bytes(b"secret".to_vec()).unwrap_err(),
        Error::WeakAllocationDisabled
    );

    set_weakened_allocation_allowed(true);
    let secret = SecureString::try_from_bytes(b"secret".to_vec()).unwrap();
    assert_eq!(secret.with_str(str::to_owned).unwrap(), "secret");
    set_weakened_allocation_allowed(original);
}

#[test]
fn canary_corruption_is_detected() {
    let mut bytes = SecureVec::try_from_vec(b"canary-check".to_vec()).unwrap();

    assert!(bytes.canaries_intact_for_test());
    bytes.corrupt_after_canary_for_test();
    assert!(!bytes.canaries_intact_for_test());

    bytes.restore_canaries_for_test();
    assert!(bytes.canaries_intact_for_test());
    bytes.zeroize().unwrap();
    assert!(bytes.is_empty());
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn canary_corruption_fails_scoped_read() {
    assert_child_fails(
        "canary-scoped-read",
        "tests::canary_scoped_read_failure_child",
    );
}

#[test]
#[cfg(any(unix, windows))]
fn protected_page_faults_after_access_guard_drops() {
    assert_child_faults("protected-page-read", "tests::protected_page_fault_child");
}

#[test]
#[cfg(any(unix, windows))]
fn guard_pages_fault_on_direct_access() {
    assert_child_faults("guard-before-read", "tests::guard_page_fault_child");
    assert_child_faults("guard-after-read", "tests::guard_page_fault_child");
}

#[test]
#[cfg(any(unix, windows))]
fn protected_page_fault_child() {
    if env::var("LOCKBOX_SECURE_FAULT_TEST").as_deref() != Ok("protected-page-read") {
        return;
    }

    let bytes = SecureVec::try_from_vec(vec![42]).unwrap();
    let ptr = bytes.protected_ptr_for_test();
    // SAFETY: this child-process test deliberately reads a protected page to
    // verify that page protection is active. The parent process asserts that
    // this process terminates unsuccessfully.
    unsafe {
        std::ptr::read_volatile(ptr);
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn canary_scoped_read_failure_child() {
    if env::var("LOCKBOX_SECURE_FAULT_TEST").as_deref() != Ok("canary-scoped-read") {
        return;
    }

    let bytes = SecureVec::try_from_vec(b"corrupt me".to_vec()).unwrap();
    bytes.corrupt_after_canary_for_test();
    bytes.with_bytes(|_| {}).unwrap();
}

#[test]
#[cfg(any(unix, windows))]
fn guard_page_fault_child() {
    let Ok(action) = env::var("LOCKBOX_SECURE_FAULT_TEST") else {
        return;
    };
    if action != "guard-before-read" && action != "guard-after-read" {
        return;
    }

    let region = MemoryRegion::new(page_size()).expect("secure memory region");
    let ptr = if action == "guard-before-read" {
        region.guard_before_ptr_for_test()
    } else {
        region.guard_after_ptr_for_test()
    };
    // SAFETY: this child-process test deliberately reads a guard page to verify
    // that guard pages are inaccessible. The parent process asserts that this
    // process terminates unsuccessfully.
    unsafe {
        std::ptr::read_volatile(ptr);
    }
}

// The OS limits locked pages per process, not per SecureHeap. Fresh native
// test processes keep private reclamation heaps separate from each other and
// from the global heap, and isolate tests that change the process-wide opt-in.
// A child must actually execute the exact named test and exit successfully;
// starting a child with an unavailable lock budget is a test failure.
#[cfg(any(unix, windows))]
pub(crate) fn run_native_test_in_own_process(test_name: &str) -> bool {
    const CHILD_ENV: &str = "REVAULT_SECURE_MEMORY_TEST_CHILD";
    const MARKER: &str = "secure-memory isolated test";
    if env::var(CHILD_ENV).as_deref() == Ok(test_name) {
        assert!(
            !weakened_allocation_allowed(),
            "native isolation child must start with strict memory allocation"
        );
        println!("{MARKER}: {test_name} pid={}", std::process::id());
        return true;
    }

    let child = Command::new(env::current_exe().expect("current test binary"))
        .args(["--exact", test_name, "--test-threads=1", "--nocapture"])
        .env(CHILD_ENV, test_name)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("isolated native test child process");
    let child_pid = child.id();
    assert_ne!(child_pid, std::process::id());
    let output = child
        .wait_with_output()
        .expect("isolated native test output");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stdout.contains(&format!("{MARKER}: {test_name} pid={child_pid}")),
        "isolated native test {test_name} did not execute successfully: {:?}\n{stdout}\n{stderr}",
        output.status
    );
    false
}

#[cfg(any(unix, windows))]
fn assert_child_faults(action: &str, test_name: &str) {
    assert_child_fails(action, test_name);
}

#[cfg(not(target_arch = "wasm32"))]
fn assert_child_fails(action: &str, test_name: &str) {
    let status = Command::new(env::current_exe().expect("current test binary"))
        .args(["--exact", test_name, "--nocapture"])
        .env("LOCKBOX_SECURE_FAULT_TEST", action)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("fault-test child process");

    assert!(
        !status.success(),
        "expected child process for {action} to fail, got {status:?}"
    );
}

#[test]
fn secure_empty_range_copy_validates_bounds_without_requiring_allocation() {
    let empty = SecureVec::new();
    assert!(empty.try_clone_range(0, 0).unwrap().is_empty());
    let mut target = SecureVec::try_from_slice(b"preserved").unwrap();
    let capacity = target.capacity_for_test();
    target.try_extend_from_secure(&empty).unwrap();
    target
        .with_bytes(|bytes| assert_eq!(bytes, b"preserved"))
        .unwrap();
    assert_eq!(target.capacity_for_test(), capacity);
    let source = SecureVec::try_from_slice(b"source").unwrap();
    target
        .try_extend_secure_range(&source, source.len(), 0)
        .unwrap();
    assert!(source.try_clone_range(source.len(), 0).unwrap().is_empty());
    for (offset, length) in [(1, 0), (0, 1), (usize::MAX, 1)] {
        assert!(matches!(
            target.try_extend_secure_range(&empty, offset, length),
            Err(Error::CapacityOverflow)
        ));
    }
    assert!(matches!(
        source.try_clone_range(source.len() + 1, 0),
        Err(Error::CapacityOverflow)
    ));
    assert!(matches!(
        source.try_clone_range(usize::MAX, 1),
        Err(Error::CapacityOverflow)
    ));
    target
        .with_bytes(|bytes| assert_eq!(bytes, b"preserved"))
        .unwrap();
}

#[test]
fn secure_string_range_append_keeps_bounds_utf8_bytes_and_read_scope_policy() {
    let empty = SecureString::new();
    let source = SecureString::try_from_slice("A🦀Z".as_bytes()).unwrap();
    let mut target = SecureVec::new();
    empty.append_range_to_secure_vec(&mut target, 0, 0).unwrap();
    assert_eq!(target.capacity_for_test(), 0);
    source
        .append_range_to_secure_vec(&mut target, 1, 2)
        .unwrap();
    target
        .with_bytes(|v| assert_eq!(v, &"🦀".as_bytes()[..2]))
        .unwrap();
    source
        .append_range_to_secure_vec(&mut target, 3, 2)
        .unwrap();
    target
        .with_bytes(|v| assert_eq!(v, "🦀".as_bytes()))
        .unwrap();
    let capacity = target.capacity_for_test();
    source
        .append_range_to_secure_vec(&mut target, 6, 0)
        .unwrap();
    empty.append_range_to_secure_vec(&mut target, 0, 0).unwrap();
    for (offset, len) in [(7, 0), (6, 1), (usize::MAX, 1), (1, usize::MAX)] {
        assert_eq!(
            source.append_range_to_secure_vec(&mut target, offset, len),
            Err(Error::CapacityOverflow)
        );
    }
    assert_eq!(
        empty.append_range_to_secure_vec(&mut target, 1, 0),
        Err(Error::CapacityOverflow)
    );
    let error = source
        .with_str(|_| source.append_range_to_secure_vec(&mut target, 0, 1))
        .unwrap()
        .unwrap_err();
    assert_eq!(error, Error::ReadAccessActive);
    assert_eq!(target.capacity_for_test(), capacity);
    target
        .with_bytes(|v| assert_eq!(v, "🦀".as_bytes()))
        .unwrap();
}
