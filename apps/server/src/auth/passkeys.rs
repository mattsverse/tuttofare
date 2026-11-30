//! Passkeys (WebAuthn): a second way to sign in, next to the password.
//!
//! Each ceremony has two steps. `start` hands the browser a challenge and keeps webauthn-rs's state
//! for it in memory under a random id, for [`CEREMONY_TTL`]. `finish` takes that state back exactly
//! once and checks the browser's answer against it. Sign-in uses discoverable credentials, so the
//! person picks a passkey without typing an email first; the passkey's user handle is the user id.
//!
//! Browsers only allow passkeys on a domain (`localhost` counts), never an IP address, so a server
//! whose origin is `http://127.0.0.1:…` has them turned off.

mod repo;
mod routes;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use webauthn_rs::prelude::{DiscoverableAuthentication, PasskeyRegistration, Url};
use webauthn_rs::{Webauthn, WebauthnBuilder};

pub(super) use routes::router;

use super::new_token;
use crate::error::ApiError;

/// How long a started ceremony waits for its `finish`. webauthn-rs asks browsers for the same.
const CEREMONY_TTL: Duration = Duration::from_mins(5);

/// At most this many unfinished ceremonies. Starting a sign-in needs no account, so beyond this the
/// oldest is dropped rather than letting memory grow.
const MAX_CEREMONIES: usize = 10_000;

/// WebAuthn for this server's origin, and the ceremonies in progress.
#[derive(Clone)]
pub struct Passkeys {
    webauthn: Option<Arc<Webauthn>>,
    ceremonies: Arc<Mutex<HashMap<String, Ceremony>>>,
}

impl std::fmt::Debug for Passkeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Passkeys")
            .field("enabled", &self.webauthn.is_some())
            .finish_non_exhaustive()
    }
}

struct Ceremony {
    expires_at: Instant,
    kind: CeremonyKind,
}

enum CeremonyKind {
    Registration {
        user_id: String,
        state: PasskeyRegistration,
    },
    SignIn(DiscoverableAuthentication),
}

impl Passkeys {
    /// Passkeys for the server at `origin`, the URL people open. Off when it is not on a domain.
    #[must_use]
    pub fn new(origin: &str) -> Self {
        let webauthn = Self::webauthn(origin)
            .inspect_err(|reason| tracing::info!(origin, "passkeys are off: {reason}"))
            .ok()
            .map(Arc::new);
        Self {
            webauthn,
            ceremonies: Arc::default(),
        }
    }

    fn webauthn(origin: &str) -> Result<Webauthn, String> {
        let url = Url::parse(origin).map_err(|error| error.to_string())?;
        // `domain` is `None` for IP addresses, which WebAuthn does not accept as a relying party.
        let rp_id = url
            .domain()
            .ok_or("the origin's host is not a domain name")?;
        WebauthnBuilder::new(rp_id, &url)
            .and_then(|builder| builder.rp_name("Tuttofare").timeout(CEREMONY_TTL).build())
            .map_err(|error| error.to_string())
    }

    /// Whether this server can use passkeys.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.webauthn.is_some()
    }

    fn require(&self) -> Result<&Webauthn, ApiError> {
        self.webauthn.as_deref().ok_or_else(|| {
            ApiError::Refused(
                "passkeys_unavailable",
                "Passkeys need Tuttofare to be opened on a domain name, like http://localhost:8888 \
                 rather than http://127.0.0.1:8888. Set TUTTOFARE_ORIGIN to it."
                    .into(),
            )
        })
    }

    fn insert(&self, kind: CeremonyKind) -> String {
        let id = new_token();
        let now = Instant::now();
        let mut ceremonies = self.lock();
        ceremonies.retain(|_, ceremony| ceremony.expires_at > now);
        if ceremonies.len() >= MAX_CEREMONIES
            && let Some(oldest) = ceremonies
                .iter()
                .min_by_key(|(_, ceremony)| ceremony.expires_at)
                .map(|(id, _)| id.clone())
        {
            ceremonies.remove(&oldest);
        }
        ceremonies.insert(
            id.clone(),
            Ceremony {
                expires_at: now + CEREMONY_TTL,
                kind,
            },
        );
        id
    }

    /// Takes the ceremony `id` out, so it can only finish once. `None` once it has expired.
    fn take(&self, id: &str) -> Option<CeremonyKind> {
        self.lock()
            .remove(id)
            .filter(|ceremony| ceremony.expires_at > Instant::now())
            .map(|ceremony| ceremony.kind)
    }

    /// The map holds whole values that are inserted and removed in one step, so a panic while
    /// holding the lock cannot leave it torn.
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Ceremony>> {
        self.ceremonies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn expired() -> ApiError {
    ApiError::BadRequest(
        "passkey_expired",
        "That passkey request expired. Try again.".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_without_a_domain() {
        assert!(!Passkeys::new("http://127.0.0.1:8888").enabled());
        assert!(!Passkeys::new("http://[::1]:8888").enabled());
        assert!(!Passkeys::new("not a url").enabled());
    }

    #[test]
    fn on_for_a_domain() {
        assert!(Passkeys::new("http://localhost:8888").enabled());
        assert!(Passkeys::new("https://tuttofare.example.com").enabled());
    }

    #[test]
    fn a_ceremony_finishes_once() {
        let passkeys = Passkeys::new("http://localhost:8888");
        let webauthn = passkeys.require().unwrap();
        let (_, state) = webauthn.start_discoverable_authentication().unwrap();
        let id = passkeys.insert(CeremonyKind::SignIn(state));
        assert!(passkeys.take(&id).is_some());
        assert!(passkeys.take(&id).is_none());
        assert!(passkeys.take("unknown").is_none());
    }
}
