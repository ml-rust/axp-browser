//! Thread CPU clock helper for benchmark timing (`bench-cpu-clock`).

/// Return the calling thread's CPU time in nanoseconds via `CLOCK_THREAD_CPUTIME_ID`.
///
/// Returns `None` on non-Unix targets or if `clock_gettime` fails.
#[cfg(unix)]
#[allow(unsafe_code)]
#[must_use]
pub fn current_thread_cpu_time_ns() -> Option<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid writable `libc::timespec` pointer for the duration
    // of the call, and `CLOCK_THREAD_CPUTIME_ID` is a valid clock id on Unix.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut ts) };
    if rc != 0 || ts.tv_sec < 0 || ts.tv_nsec < 0 {
        return None;
    }
    let secs = u64::try_from(ts.tv_sec).ok()?;
    let nanos = u64::try_from(ts.tv_nsec).ok()?;
    secs.checked_mul(1_000_000_000)?.checked_add(nanos)
}

/// Return the calling thread's CPU time in nanoseconds.
///
/// Always returns `None` on non-Unix targets.
#[cfg(not(unix))]
#[must_use]
pub fn current_thread_cpu_time_ns() -> Option<u64> {
    None
}
