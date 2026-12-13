//! Serde helpers shared by the admin API's request bodies.

use serde::Deserialize;

/// Tells an omitted field (`None`) from an explicit `null` (`Some(None)`).
pub(super) fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}
