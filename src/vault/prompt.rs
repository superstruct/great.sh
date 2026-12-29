//! Reading a secret from the terminal without showing it.

use std::io::{IsTerminal, Read};

use anyhow::{Context, Result};

use super::SecretValue;

/// Read a secret from standard input.
///
/// On a terminal the user is prompted and nothing they type is echoed; the
/// terminal is restored even if the prompt is interrupted. Otherwise all of
/// standard input is read, minus one trailing line ending.
pub fn read_secret(prompt: &str) -> Result<SecretValue> {
    let stdin = std::io::stdin();
    let mut value = String::new();
    if stdin.is_terminal() {
        let _echo_off = terminal::EchoOff::new().context("could not hide terminal input")?;
        eprint!("{prompt}: ");
        let read = stdin.read_line(&mut value);
        // The user's own Enter was not echoed.
        eprintln!();
        read.context("failed to read the secret")?;
    } else {
        stdin
            .lock()
            .read_to_string(&mut value)
            .context("failed to read the secret from standard input")?;
    }
    let value = value.strip_suffix('\n').unwrap_or(&value);
    Ok(SecretValue::new(value.strip_suffix('\r').unwrap_or(value)))
}

#[cfg(unix)]
mod terminal {
    use std::io;
    use std::mem::MaybeUninit;
    use std::sync::OnceLock;

    /// Signals that end or suspend the process while the prompt is open.
    const FATAL: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];
    const SUSPEND: libc::c_int = libc::SIGTSTP;

    /// Terminal settings to put back. Written once, before the handler that
    /// reads it is installed.
    static ORIGINAL: OnceLock<libc::termios> = OnceLock::new();

    /// Restore the terminal, then let the signal take its default effect.
    extern "C" fn restore_and_reraise(signal: libc::c_int) {
        // Only async-signal-safe calls are allowed here: `OnceLock::get` is an
        // atomic load, and POSIX lists tcsetattr, signal and raise as safe.
        if let Some(original) = ORIGINAL.get() {
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, original);
            }
        }
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }

    /// Terminal echo is off for as long as this exists.
    pub struct EchoOff {
        previous: Vec<(libc::c_int, libc::sigaction)>,
    }

    impl EchoOff {
        pub fn new() -> io::Result<Self> {
            let mut current = MaybeUninit::<libc::termios>::uninit();
            // SAFETY: tcgetattr fills the struct when it returns 0.
            let current = unsafe {
                if libc::tcgetattr(libc::STDIN_FILENO, current.as_mut_ptr()) != 0 {
                    return Err(io::Error::last_os_error());
                }
                current.assume_init()
            };
            let original = *ORIGINAL.get_or_init(|| current);

            // Handlers first: an interrupt must never find echo already off
            // with nothing in place to restore it.
            let mut guard = EchoOff {
                previous: Vec::new(),
            };
            for signal in FATAL {
                guard.set_handler(
                    signal,
                    restore_and_reraise as *const () as libc::sighandler_t,
                )?;
            }
            // Suspending would hand a silent terminal back to the shell.
            guard.set_handler(SUSPEND, libc::SIG_IGN)?;

            let mut silent = original;
            silent.c_lflag &= !(libc::ECHO | libc::ECHONL);
            // SAFETY: `silent` is a valid termios derived from the current one.
            if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &silent) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(guard)
        }

        fn set_handler(
            &mut self,
            signal: libc::c_int,
            handler: libc::sighandler_t,
        ) -> io::Result<()> {
            // SAFETY: both structs are valid for the call, and the handler is
            // async-signal-safe.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handler;
                libc::sigemptyset(&mut action.sa_mask);
                let mut old = MaybeUninit::<libc::sigaction>::uninit();
                if libc::sigaction(signal, &action, old.as_mut_ptr()) != 0 {
                    return Err(io::Error::last_os_error());
                }
                self.previous.push((signal, old.assume_init()));
            }
            Ok(())
        }
    }

    impl Drop for EchoOff {
        fn drop(&mut self) {
            // SAFETY: restores settings and handlers obtained from the OS.
            unsafe {
                if let Some(original) = ORIGINAL.get() {
                    libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, original);
                }
                for (signal, old) in &self.previous {
                    libc::sigaction(*signal, old, std::ptr::null_mut());
                }
            }
        }
    }
}

#[cfg(not(unix))]
mod terminal {
    use std::io;

    pub struct EchoOff;

    impl EchoOff {
        pub fn new() -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "hidden input is not supported on this platform; \
                 pipe the secret into this command instead",
            ))
        }
    }
}
