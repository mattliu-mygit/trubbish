//! The stop flag SIGTERM, SIGINT, and SIGHUP set. Prompting Time sends SIGTERM to the start
//! command's process group when it quits, and SIGKILL 5 seconds later; `trubbish run` checks the flag
//! on every tick and returns, which releases its run lock.

use std::sync::atomic::{AtomicBool, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

pub fn catch() {
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(signal, on_stop as *const () as libc::sighandler_t);
        }
    }
}

pub fn stopping() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// The flag itself, for eevee-chat's host, which stops once it is set (`chat.rs`).
pub fn flag() -> &'static AtomicBool {
    &STOP
}
