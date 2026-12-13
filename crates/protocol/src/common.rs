//! Building blocks shared by every protocol module.
//!
//! Gateway types follow two rules that client SDKs usually do not:
//!
//! 1. **Unknown fields survive.** Every object carries an [`Extra`] map via
//!    `#[serde(flatten)]`, so fields we do not model (vendor extensions, newly
//!    released parameters) are forwarded upstream unchanged.
//! 2. **Unknown enum values survive.** String enums are declared with
//!    [`open_enum!`](crate::open_enum), which adds an `Other(String)` variant instead of
//!    rejecting values it has not seen.
//! 3. **Numbers keep their form.** Sampling parameters and timestamps are
//!    `serde_json::Number`, not `f64`: an `f64` would rewrite `"temperature":
//!    1` as `1.0`, which changes the payload and is rejected by some strict
//!    upstreams. Use [`Number::as_f64`](serde_json::Number::as_f64) to read.
//! 4. **`null` vs. absent.** Response objects and conversation messages use
//!    [`Nullable`] so an explicit `null` is reproduced exactly; clients and
//!    upstreams do depend on the difference there. Top-level request
//!    parameters (`temperature`, `tools`, …) use `Option` and normalize an
//!    explicit `null` to absent: the API defines both as "use the default",
//!    and several compatible upstreams reject explicit nulls.

use serde_json::{Map, Value};

/// Fields not modelled explicitly, preserved verbatim for pass-through.
pub type Extra = Map<String, Value>;

/// Declares a string enum that accepts unknown values.
///
/// Known values map to dedicated variants; anything else is kept in
/// `Other(String)` and serialized back exactly as received.
///
/// ```
/// fastllm_protocol::open_enum! {
///     /// Example.
///     pub enum Color {
///         Red = "red",
///         Blue = "blue",
///     }
/// }
/// let c: Color = serde_json::from_str("\"green\"").unwrap();
/// assert_eq!(c, Color::Other("green".into()));
/// assert_eq!(serde_json::to_string(&c).unwrap(), "\"green\"");
/// ```
#[macro_export]
macro_rules! open_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $value:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        $vis enum $name {
            $( $(#[$vmeta])* $variant, )+
            /// A value not known to this version of the gateway.
            Other(::std::string::String),
        }

        impl $name {
            /// Returns the wire representation.
            pub fn as_str(&self) -> &str {
                match self {
                    $( Self::$variant => $value, )+
                    Self::Other(s) => s.as_str(),
                }
            }
        }

        impl ::std::convert::From<&str> for $name {
            fn from(s: &str) -> Self {
                match s {
                    $( $value => Self::$variant, )+
                    other => Self::Other(other.to_owned()),
                }
            }
        }

        impl ::std::convert::From<::std::string::String> for $name {
            fn from(s: ::std::string::String) -> Self {
                match s.as_str() {
                    $( $value => Self::$variant, )+
                    _ => Self::Other(s),
                }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, s: S) -> ::std::result::Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> ::std::result::Result<Self, D::Error> {
                let s = <::std::borrow::Cow<'de, str> as ::serde::Deserialize>::deserialize(d)?;
                Ok(Self::from(s.as_ref()))
            }
        }
    };
}

/// Distinguishes a field that was absent from one explicitly set to `null`.
///
/// Several OpenAI fields (`content` on assistant messages, `logprobs`,
/// `finish_reason` in stream chunks) are sent as `null` by some upstreams and
/// omitted by others; clients occasionally depend on the difference. Use as
/// `#[serde(default, skip_serializing_if = "Nullable::is_absent")]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Nullable<T> {
    /// Field not present in the JSON object.
    #[default]
    Absent,
    /// Field present with value `null`.
    Null,
    /// Field present with a value.
    Value(T),
}

impl<T> Nullable<T> {
    /// True when the field should be omitted on serialization.
    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    /// Returns the contained value, treating absent and `null` alike.
    pub fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Value(v) => Some(v),
            _ => None,
        }
    }

    /// Like [`Option::as_deref`], treating absent and `null` alike.
    pub fn as_deref(&self) -> Option<&T::Target>
    where
        T: std::ops::Deref,
    {
        self.as_ref().map(|v| &**v)
    }

    /// Converts into an `Option`, treating absent and `null` alike.
    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Value(v) => Some(v),
            _ => None,
        }
    }
}

impl<T> From<Option<T>> for Nullable<T> {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Null, Self::Value)
    }
}

impl<T: serde::Serialize> serde::Serialize for Nullable<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(v) => v.serialize(s),
            // `Absent` is skipped by `skip_serializing_if`; if a caller forgets
            // the attribute, `null` is the least surprising output.
            Self::Absent | Self::Null => s.serialize_none(),
        }
    }
}

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for Nullable<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Only reached when the key is present; absence is handled by `default`.
        Ok(Option::<T>::deserialize(d)?.into())
    }
}
