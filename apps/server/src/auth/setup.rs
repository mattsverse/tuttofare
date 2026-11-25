use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use subtle::ConstantTimeEq;

/// Guards first-run setup. While no user exists the server holds a one-time token and prints a
/// setup link with it, so a stranger who reaches a fresh instance first cannot claim it.
#[derive(Clone, Default)]
pub struct SetupGate {
    token: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for SetupGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the token.
        f.debug_struct("SetupGate")
            .field("open", &self.is_open())
            .finish()
    }
}

impl SetupGate {
    #[must_use]
    pub fn with_token(token: String) -> Self {
        Self {
            token: Arc::new(Mutex::new(Some(token))),
        }
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.lock().is_some()
    }

    /// Consumes the token if `candidate` matches it.
    #[must_use]
    pub fn take(&self, candidate: &str) -> bool {
        let mut token = self.lock();
        let matches = token
            .as_deref()
            .is_some_and(|token| bool::from(token.as_bytes().ct_eq(candidate.as_bytes())));
        if matches {
            *token = None;
        }
        matches
    }

    /// Puts the token back after a setup attempt that failed after `take`.
    pub fn restore(&self, token: String) {
        *self.lock() = Some(token);
    }

    /// The token is a plain value, so a panic while holding the lock cannot leave it torn.
    fn lock(&self) -> MutexGuard<'_, Option<String>> {
        self.token.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
