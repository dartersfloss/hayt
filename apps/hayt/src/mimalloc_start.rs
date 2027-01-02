// LLVM-MinGW also compiles mimalloc for the MSVC ARM64EC target. It can put the
// callback pointers in .rdata instead of the loader's .CRT$XL sections. Only
// supply thread cleanup when we had to initialize this allocator ourselves.
#[cfg(target_arch = "arm64ec")]
static MANUAL_THREAD_DONE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn init() {
    #[cfg(target_arch = "arm64ec")]
    if !hayt_core::under_mast() {
        return;
    }
    unsafe extern "C" {
        fn _mi_preloading() -> bool;
        fn _mi_auto_process_init();
    }
    // SAFETY: mimalloc's own init, on the main thread before any worker thread
    // spawns, matching what its process-attach callback would have run.
    unsafe {
        if _mi_preloading() {
            _mi_auto_process_init();
            #[cfg(target_arch = "arm64ec")]
            MANUAL_THREAD_DONE.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Report thread exit after std's `.CRT$XLB` TLS destructors.
#[used]
#[unsafe(link_section = ".CRT$XLY")]
static MIMALLOC_THREAD_DONE: unsafe extern "system" fn(
    *mut std::ffi::c_void,
    u32,
    *mut std::ffi::c_void,
) = mimalloc_thread_done;

unsafe extern "system" fn mimalloc_thread_done(
    _: *mut std::ffi::c_void,
    reason: u32,
    _: *mut std::ffi::c_void,
) {
    const DLL_THREAD_DETACH: u32 = 3;
    unsafe extern "C" {
        fn mi_thread_done();
    }
    if reason == DLL_THREAD_DETACH {
        // Avoid environment queries and module lookups under the loader lock.
        #[cfg(target_arch = "arm64ec")]
        if !MANUAL_THREAD_DONE.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        // SAFETY: mimalloc's thread-exit hook on the exiting thread.
        unsafe { mi_thread_done() };
    }
}

#[cfg(test)]
mod mimalloc_start_tests {
    unsafe extern "C" {
        fn _mi_preloading() -> bool;
        fn mi_process_info(
            elapsed: *mut usize,
            user: *mut usize,
            system: *mut usize,
            rss: *mut usize,
            peak_rss: *mut usize,
            commit: *mut usize,
            peak_commit: *mut usize,
            faults: *mut usize,
        );
    }

    fn committed() -> usize {
        let mut c = 0;
        // SAFETY: output pointers stay valid for the call.
        unsafe {
            mi_process_info(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut c,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        c
    }

    fn exit_round(keeper: &std::sync::mpsc::Sender<Vec<Vec<u8>>>) {
        let keeper = keeper.clone();
        std::thread::spawn(move || {
            let mut blocks: Vec<Vec<u8>> =
                (0..3000).map(|i| vec![2u8; 64 + (i % 9) * 900]).collect();
            blocks.extend((1..=120).map(|i| vec![3u8; i * 40]));
            keeper.send(blocks).unwrap();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mimalloc_starts_and_reclaims_exited_threads() {
        // SAFETY: read the allocator flag before starting any workers.
        let preloading = unsafe { _mi_preloading() };
        super::init();
        #[cfg(target_arch = "arm64ec")]
        {
            let mast = hayt_core::under_mast();
            assert_eq!(
                super::MANUAL_THREAD_DONE.load(std::sync::atomic::Ordering::Acquire),
                mast && preloading
            );
            if !mast {
                // SAFETY: this path must leave the Wine allocator alone.
                assert_eq!(unsafe { _mi_preloading() }, preloading);
                return;
            }
        }
        #[cfg(not(target_arch = "arm64ec"))]
        assert!(preloading, "loader already started mimalloc");
        super::init();
        // SAFETY: the flag is stable after initialization.
        assert!(
            !unsafe { _mi_preloading() },
            "start_mimalloc did not initialize mimalloc"
        );

        let (tx, rx) = std::sync::mpsc::channel::<Vec<Vec<u8>>>();
        let (freed_tx, freed_rx) = std::sync::mpsc::channel::<()>();
        let freer = std::thread::spawn(move || {
            for blocks in rx {
                drop(blocks);
                freed_tx.send(()).unwrap();
            }
        });
        for _ in 0..20 {
            exit_round(&tx);
            freed_rx.recv().unwrap();
        }
        let before = committed();
        for _ in 0..1500 {
            exit_round(&tx);
            freed_rx.recv().unwrap();
        }
        let grew = committed().saturating_sub(before);
        drop(tx);
        freer.join().unwrap();
        assert!(
            grew < 64 << 20,
            "rounds of ended threads grew committed memory by {} MiB",
            grew >> 20
        );
    }
}
