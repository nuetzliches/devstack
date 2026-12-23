//! The OS's keychain (ADR-0069): the Windows Credential Manager, the macOS
//! Keychain, the Secret Service on Linux. One store per process, opened with
//! the first entry; the daemon and the hub keep their secrets through it.

pub use keyring_core::{Entry, Error};
use std::sync::OnceLock;

/// The entry of `account` under `service`. An error when the keychain could
/// not be opened (a Linux without a Secret Service).
pub fn entry(service: &str, account: &str) -> Result<Entry, Error> {
    static OPENED: OnceLock<bool> = OnceLock::new();
    if !*OPENED.get_or_init(|| open().is_ok()) {
        return Err(Error::NoDefaultStore);
    }
    Entry::new(service, account)
}

/// Opened on a thread of its own: zbus ties a connection to the tokio
/// runtime current where it is made (a `spawn_blocking` thread has one too),
/// and this one is the process's, so it must not end with a runtime. Without
/// one it runs on zbus's own.
fn open() -> Result<(), Error> {
    std::thread::spawn(|| {
        #[cfg(windows)]
        let store = windows_native_keyring_store::Store::new()?;
        #[cfg(target_os = "macos")]
        let store = apple_native_keyring_store::keychain::Store::new()?;
        #[cfg(all(unix, not(target_os = "macos")))]
        let store = zbus_secret_service_keyring_store::Store::new()?;
        keyring_core::set_default_store(store);
        Ok(())
    })
    .join()
    .unwrap_or(Err(Error::NoDefaultStore))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The store is the process's: it outlives the runtime it was first
    /// used from. Against the machine's keychain; a Linux without a Secret
    /// Service has none to test.
    #[test]
    fn the_store_outlives_the_runtime_that_opened_it() {
        let service = format!("devstack-test-runtime-{}", std::process::id());
        let on_a_runtime = |f: Box<dyn FnOnce() -> Result<String, Error> + Send>| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async { tokio::task::spawn_blocking(f).await.unwrap() })
        };
        let s = service.clone();
        let first = on_a_runtime(Box::new(move || {
            let e = entry(&s, "a")?;
            e.set_password("kept")?;
            e.get_password()
        }));
        if cfg!(target_os = "linux") && first.is_err() {
            eprintln!("skipped: no Secret Service here");
            return;
        }
        assert_eq!(first.unwrap(), "kept");
        let s = service.clone();
        let second = on_a_runtime(Box::new(move || entry(&s, "a")?.get_password()));
        assert_eq!(second.unwrap(), "kept");
        entry(&service, "a").unwrap().delete_credential().unwrap();
        assert!(matches!(
            entry(&service, "a").unwrap().get_password(),
            Err(Error::NoEntry)
        ));
    }
}
