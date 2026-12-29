//! Writing to child processes that may already have exited.

/// While this exists, writing to a closed pipe is an error instead of a signal.
///
/// `main` restores the default action of `SIGPIPE`, so that `great ... | head`
/// ends quietly. That also means a child closing its input early would end
/// `great` itself. Child processes are unaffected: the standard library resets
/// the signal when it starts them.
pub struct IgnoreSigpipe {
    #[cfg(unix)]
    previous: libc::sighandler_t,
}

impl IgnoreSigpipe {
    pub fn new() -> Self {
        Self {
            // SAFETY: only changes the disposition of SIGPIPE.
            #[cfg(unix)]
            previous: unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) },
        }
    }
}

impl Drop for IgnoreSigpipe {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.previous != libc::SIG_ERR {
            // SAFETY: restores the disposition returned by `signal`.
            unsafe {
                libc::signal(libc::SIGPIPE, self.previous);
            }
        }
    }
}
