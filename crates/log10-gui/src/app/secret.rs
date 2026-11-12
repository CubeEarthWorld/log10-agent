//! A secret the page submitted once (D-G21): the API key. One allocation (an `Arc`: it crosses to the Host thread) shared by the handles that
//! carry it from the page's submit to the Host call; it is zeroed when the last handle is dropped,
//! never printed, never compared and never kept in the store, a view model or a log. Process memory
//! beyond this allocation (the transport's frame text, the WebView) is not scrubbed here.
use std::sync::Arc;
use zeroize::Zeroizing;

#[derive(Clone)]
pub(crate) struct Secret(Arc<Zeroizing<String>>);
impl Secret {
    pub(crate) fn new(text: String) -> Self {
        Self(Arc::new(Zeroizing::new(text)))
    }
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
    /// Hand the value to the Host: no copy when this is the last handle.
    pub(crate) fn into_zeroizing(self) -> Zeroizing<String> {
        Arc::try_unwrap(self.0).unwrap_or_else(|shared| Zeroizing::new(shared.as_str().to_owned()))
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}
/// Two secrets are equal only when they are the same allocation: a value is never compared.
impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl<'de> serde::Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_secret_is_never_printed_or_compared_and_leaves_without_a_copy() {
        let secret = Secret::new("nonsecret fixture value".into());
        assert!(
            !format!("{secret:?}").contains("fixture")
                && !format!("{:?}", Some(&secret)).contains("fixture")
        );
        assert_ne!(
            secret,
            Secret::new("nonsecret fixture value".into()),
            "equal text is a different secret"
        );
        let again = secret.clone();
        assert_eq!(again, secret);
        let value: Result<Secret, _> = serde_json::from_str("\"abc\"");
        assert_eq!(value.unwrap().len(), 3);
        let pointer = again.0.as_ptr();
        drop(secret);
        assert_eq!(
            again.into_zeroizing().as_ptr(),
            pointer,
            "the last handle gives its allocation away"
        );
    }
}
