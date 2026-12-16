//! Where a provider's key is kept (`§6.3`).
//!
//! In the desktop's own keyring, and in the environment for whoever prefers
//! that. Never in a file of ours: a project's folder is committed and a
//! settings folder is backed up, and neither is a place for a secret.

use crate::openai::HttpTransport;
use crate::provider::{ApiShape, PROVIDERS, ProviderSpec};
use binmap_core::error::{Error, Result};
use binmap_core::reasoner::{ProviderKey, ProviderKeys, Secret};
use oo7::dbus::{Collection, Service};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Somewhere that keeps one key per provider.
pub trait KeyStore: fmt::Debug + Send + Sync {
    /// Which providers have one, and how each ends. Never asks to unlock
    /// anything: it is called to draw a list.
    fn kept(&self) -> Result<BTreeMap<String, String>>;
    /// May ask the reader to unlock it.
    fn read(&self, provider: &str) -> Result<Option<Secret>>;
    fn keep(&self, provider: &ProviderSpec, key: &Secret) -> Result<()>;
    fn forget(&self, provider: &str) -> Result<()>;
}

/// Keeps nothing, so that only the environment is read. What an engine has
/// until it is given another, because a test must not reach a real keyring.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoStore;

impl KeyStore for NoStore {
    fn kept(&self) -> Result<BTreeMap<String, String>> {
        Ok(BTreeMap::new())
    }
    fn read(&self, _: &str) -> Result<Option<Secret>> {
        Ok(None)
    }
    fn keep(&self, _: &ProviderSpec, _: &Secret) -> Result<()> {
        Err(Error::Other("there is nowhere to keep a key here".into()))
    }
    fn forget(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

/// The desktop's keyring: GNOME's, KDE's, or anything else that speaks the
/// Secret Service protocol.
#[derive(Debug, Clone, Copy, Default)]
pub struct Keyring;

const APPLICATION: (&str, &str) = ("application", "binmap");
const PROVIDER: &str = "provider";
/// How the key ends, beside it and not inside it, so that a list can say
/// which key this is without unlocking anything.
const ENDS_IN: &str = "ends-in";

/// The keyring new secrets go to, if there is one yet.
async fn existing(service: &Service) -> std::result::Result<Option<Collection>, oo7::dbus::Error> {
    service.with_alias(Service::DEFAULT_COLLECTION).await
}

impl KeyStore for Keyring {
    fn kept(&self) -> Result<BTreeMap<String, String>> {
        ask(async {
            let service = Service::new().await?;
            let Some(collection) = existing(&service).await? else { return Ok(BTreeMap::new()) };
            let mut kept = BTreeMap::new();
            for item in collection.search_items(&[APPLICATION]).await? {
                let mut about = item.attributes().await?;
                if let Some(provider) = about.remove(PROVIDER) {
                    kept.insert(provider, about.remove(ENDS_IN).unwrap_or_default());
                }
            }
            Ok(kept)
        })
    }

    fn read(&self, provider: &str) -> Result<Option<Secret>> {
        ask(async {
            let service = Service::new().await?;
            let Some(collection) = existing(&service).await? else { return Ok(None) };
            let items = collection.search_items(&[APPLICATION, (PROVIDER, provider)]).await?;
            let Some(item) = items.first() else { return Ok(None) };
            if item.is_locked().await? {
                item.unlock(None).await?;
            }
            Ok(Some(item.secret().await?))
        })?
        .map(|secret| {
            let text = String::from_utf8(secret.as_bytes().to_vec());
            text.map(Secret::new).map_err(|_| Error::Other("the key kept is not text".into()))
        })
        .transpose()
    }

    fn keep(&self, provider: &ProviderSpec, key: &Secret) -> Result<()> {
        ask(async {
            let service = Service::new().await?;
            let collection = service.default_collection().await?;
            if collection.is_locked().await? {
                collection.unlock(None).await?;
            }
            let label = format!("Binmap's key for {}", provider.display);
            let named = [APPLICATION, (PROVIDER, provider.id)];
            // Found by its provider alone: how the old one ended is part of
            // what it is filed under, so replacing would leave it there.
            let before = collection.search_items(&named).await?;
            let ends = key.ends_in();
            let about = [named[0], named[1], (ENDS_IN, ends.as_str())];
            let kept = collection.create_item(&label, &about, key.reveal(), true, None).await?;
            for old in before {
                if old.path() != kept.path() {
                    old.delete(None).await?;
                }
            }
            Ok(())
        })
    }

    fn forget(&self, provider: &str) -> Result<()> {
        ask(async {
            let service = Service::new().await?;
            let Some(collection) = existing(&service).await? else { return Ok(()) };
            for item in collection.search_items(&[APPLICATION, (PROVIDER, provider)]).await? {
                if item.is_locked().await? {
                    item.unlock(None).await?;
                }
                item.delete(None).await?;
            }
            Ok(())
        })
    }
}

/// Wait for the keyring, which may be waiting for the reader.
fn ask<T>(asked: impl Future<Output = std::result::Result<T, oo7::dbus::Error>>) -> Result<T> {
    async_io::block_on(asked).map_err(refused)
}

fn refused(error: oo7::dbus::Error) -> Error {
    Error::Other(match error {
        oo7::dbus::Error::Dismissed => "the keyring was not unlocked".into(),
        error => format!("this computer's keyring could not be used: {error}"),
    })
}

/// What was typed, if it can be a key.
///
/// Whatever is wrong with it is said here, where it was typed, and not by a
/// provider that only answers "unauthorized".
pub fn checked(typed: &Secret) -> Result<Secret> {
    let key = typed.reveal().trim();
    let wrong = if key.is_empty() {
        "there is no key to keep"
    } else if key.chars().any(char::is_whitespace) {
        "a key has no spaces or line breaks in it, so this is more than the key"
    } else if !key.chars().all(|c| c.is_ascii_graphic()) {
        "a key is plain letters, digits and signs, and this has something else in it"
    } else {
        return Ok(Secret::new(key));
    };
    Err(Error::Other(wrong.into()))
}

/// Where one backend finds its key, each time it needs it.
#[derive(Debug, Clone)]
pub struct Credential {
    provider: &'static str,
    variable: &'static str,
    /// `None` for a local runner, which is not worth unlocking a keyring for.
    store: Option<Arc<dyn KeyStore>>,
}

impl Credential {
    pub fn new(spec: &ProviderSpec, store: Arc<dyn KeyStore>) -> Self {
        Self { provider: spec.id, variable: spec.key_env, store: spec.cloud.then_some(store) }
    }

    /// The one kept here, and what the environment says if there is none.
    ///
    /// Read at the moment of use and never held. A keyring that refuses is an
    /// error only when nothing else has the key.
    pub fn read(&self) -> Result<Option<Secret>> {
        let kept = self.store.as_ref().map_or(Ok(None), |store| store.read(self.provider));
        match kept {
            Ok(Some(key)) => Ok(Some(key)),
            otherwise => match environment(self.variable) {
                Some(key) => Ok(Some(key)),
                None => otherwise,
            },
        }
    }
}

/// The headers a key goes in. No key, no header: a local runner needs none,
/// and an empty one is worse than nothing.
pub(crate) fn authorization(shape: ApiShape, key: Option<Secret>) -> Vec<(&'static str, String)> {
    let mut headers = Vec::new();
    if shape == ApiShape::Anthropic {
        headers.push(("anthropic-version", crate::anthropic::API_VERSION.to_string()));
    }
    headers.extend(key.map(|key| match shape {
        ApiShape::Anthropic => ("x-api-key", key.reveal().to_string()),
        _ => ("authorization", format!("Bearer {}", key.reveal())),
    }));
    headers
}

/// Ask a provider which models this key may use, and say how many. It costs
/// nothing and sends nothing but the key, which is why it is what is asked.
pub fn try_out(
    spec: &ProviderSpec,
    base_url: &str,
    keys: Arc<dyn KeyStore>,
    transport: &dyn HttpTransport,
) -> Result<usize> {
    let key = Credential::new(spec, keys)
        .read()?
        .ok_or_else(|| Error::Other(format!("there is no key for {} to try", spec.display)))?;
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let answer = transport.get(&url, &authorization(spec.shape, Some(key)))?;
    serde_json::from_str::<serde_json::Value>(&answer)
        .ok()
        .and_then(|answer| Some(answer.get("data")?.as_array()?.len()))
        .ok_or_else(|| Error::Other(format!("{url} answered with something else than its models")))
}

fn environment(variable: &str) -> Option<Secret> {
    std::env::var(variable).ok().filter(|key| !key.trim().is_empty()).map(Secret::new)
}

/// Every provider that needs a key, and where its key is. No key is in it.
pub fn about(store: &dyn KeyStore) -> ProviderKeys {
    let (kept, unreachable) = match store.kept() {
        Ok(kept) => (kept, None),
        Err(error) => (BTreeMap::new(), Some(error.to_string())),
    };
    let providers = PROVIDERS.iter().filter(|spec| spec.cloud).map(|spec| ProviderKey {
        provider: spec.id.into(),
        name: spec.display.into(),
        kept: kept.get(spec.id).cloned(),
        variable: spec.key_env.into(),
        in_environment: environment(spec.key_env).is_some(),
    });
    ProviderKeys { providers: providers.collect(), unreachable }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_only_a_key_is_refused_where_it_was_typed() {
        for wrong in ["", "  \n", "two words", "a-key\nand a line", "clé"] {
            assert!(checked(&Secret::new(wrong)).is_err(), "{wrong:?}");
        }
        // Copied from a page, with the line break after it.
        assert_eq!(checked(&Secret::new(" abc-123\n")).unwrap().reveal(), "abc-123");
    }

    #[derive(Debug)]
    struct Holds(Option<&'static str>);

    impl KeyStore for Holds {
        fn kept(&self) -> Result<BTreeMap<String, String>> {
            Err(Error::Other("locked away".into()))
        }
        fn read(&self, _: &str) -> Result<Option<Secret>> {
            match self.0 {
                Some(key) => Ok(Some(Secret::new(key))),
                None => Err(Error::Other("not unlocked".into())),
            }
        }
        fn keep(&self, _: &ProviderSpec, _: &Secret) -> Result<()> {
            Ok(())
        }
        fn forget(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    fn credential(variable: &'static str, holds: Option<&'static str>) -> Credential {
        Credential { provider: "anthropic", variable, store: Some(Arc::new(Holds(holds))) }
    }

    #[test]
    fn the_kept_key_wins_and_the_environment_stands_in_for_it() {
        // `PATH` is the one variable that is certain to be set.
        let read = |holds| credential("PATH", holds).read().unwrap().unwrap();
        assert_eq!(read(Some("kept")).reveal(), "kept");
        assert_eq!(read(None).reveal(), std::env::var("PATH").unwrap());
        // With neither, why the keyring said no is the answer.
        let error = credential("BINMAP_NOT_SET", None).read().unwrap_err();
        assert!(error.to_string().contains("not unlocked"));
    }

    #[test]
    fn a_local_runner_never_asks_for_the_keyring() {
        let local = crate::provider::provider("local").unwrap();
        assert!(Credential::new(local, Arc::new(Holds(None))).store.is_none());
    }

    #[test]
    fn a_keyring_out_of_reach_is_said_and_hides_no_provider() {
        let about = about(&Holds(None));
        assert!(about.unreachable.unwrap().contains("locked away"));
        assert_eq!(about.providers.len(), PROVIDERS.iter().filter(|spec| spec.cloud).count());
    }
}
