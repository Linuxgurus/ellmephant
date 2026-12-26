use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Error, Result};

macro_rules! string_newtype {
    ($name:ident) => {
        impl Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }

        impl PartialEq<String> for $name {
            fn eq(&self, other: &String) -> bool {
                self.0 == *other
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(ToSqlOutput::from(self.0.as_str()))
            }
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pen(String);

impl Pen {
    pub fn new(name: &str) -> Result<Self> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::Invalid("a pen needs a name".into()));
        }
        Ok(Pen(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn key(&self) -> String {
        self.0.to_ascii_lowercase()
    }

    pub fn is(&self, name: &str) -> bool {
        self.0.eq_ignore_ascii_case(name.trim())
    }

    pub fn ensure_ascii(&self) -> Result<()> {
        if !self.0.is_ascii() {
            return Err(Error::Invalid(format!(
                "`{self}` cannot be a pen name: pen names are ASCII-only, because the store folds \
                 case with ASCII rules; non-ASCII letters are refused"
            )));
        }
        Ok(())
    }
}

string_newtype!(Pen);

impl TryFrom<&str> for Pen {
    type Error = Error;

    fn try_from(value: &str) -> Result<Self> {
        Pen::new(value)
    }
}

impl TryFrom<String> for Pen {
    type Error = Error;

    fn try_from(value: String) -> Result<Self> {
        Pen::new(&value)
    }
}

impl FromStr for Pen {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Pen::new(s)
    }
}

impl<'de> Deserialize<'de> for Pen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Pen::new(&raw).map_err(serde::de::Error::custom)
    }
}

impl FromSql for Pen {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let raw = value.as_str()?;
        Pen::new(raw).map_err(|e| FromSqlError::Other(Box::new(e)))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(String);

impl Key {
    pub fn new(key: &str) -> Result<Self> {
        let key = key.trim();
        if key.is_empty() {
            return Err(Error::Invalid("a key needs a name".into()));
        }
        if !key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(Error::Invalid(format!(
                "`{key}` is not a key: keys are `[a-z0-9-]+` (use the title text and let the store \
                 slug it, or send the exact key a read returned)"
            )));
        }
        Ok(Key(key.to_string()))
    }

    pub fn slug(text: &str) -> Self {
        Key(crate::store::slug::slugify(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_newtype!(Key);

impl TryFrom<&str> for Key {
    type Error = Error;

    fn try_from(value: &str) -> Result<Self> {
        Key::new(value)
    }
}

impl TryFrom<String> for Key {
    type Error = Error;

    fn try_from(value: String) -> Result<Self> {
        Key::new(&value)
    }
}

impl FromStr for Key {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Key::new(s)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Key::new(&raw).map_err(serde::de::Error::custom)
    }
}

impl FromSql for Key {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let raw = value.as_str()?;
        Key::new(raw).map_err(|e| FromSqlError::Other(Box::new(e)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChannelKey(String);

impl ChannelKey {
    pub const MAX_LEN: usize = 48;

    pub fn new(key: &str) -> Result<Self> {
        let key = key.trim().to_ascii_lowercase();
        let ok = !key.is_empty()
            && key.len() <= Self::MAX_LEN
            && key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
            && key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        if !ok {
            return Err(Error::Invalid(format!(
                "{key:?} is not a channel key: lowercase letters, digits, `_` and `-`, starting with a letter or digit"
            )));
        }
        Ok(ChannelKey(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_newtype!(ChannelKey);

impl TryFrom<&str> for ChannelKey {
    type Error = Error;

    fn try_from(value: &str) -> Result<Self> {
        ChannelKey::new(value)
    }
}

impl TryFrom<String> for ChannelKey {
    type Error = Error;

    fn try_from(value: String) -> Result<Self> {
        ChannelKey::new(&value)
    }
}

impl FromStr for ChannelKey {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        ChannelKey::new(s)
    }
}

impl<'de> Deserialize<'de> for ChannelKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        ChannelKey::new(&raw).map_err(serde::de::Error::custom)
    }
}

impl FromSql for ChannelKey {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let raw = value.as_str()?;
        ChannelKey::new(raw).map_err(|e| FromSqlError::Other(Box::new(e)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pen_keeps_its_spelling_and_compares_across_case() {
        let pen = Pen::new("  James ").unwrap();
        assert_eq!(pen.as_str(), "James", "the stored spelling wins");
        assert_eq!(pen.key(), "james");
        assert!(pen.is("james") && pen.is("JAMES"));
        assert!(!pen.is("stet"));
    }

    #[test]
    fn a_pen_needs_a_name() {
        assert!(Pen::new("   ").is_err());
        assert!(Pen::new("a,b").is_ok());
    }

    #[test]
    fn a_key_refuses_text_and_slugs_when_asked() {
        assert!(Key::new("Some Thing").is_err());
        assert!(Key::new("UPPER").is_err());
        assert_eq!(Key::new("some-thing-2").unwrap().as_str(), "some-thing-2");
        assert_eq!(Key::slug("Some Thing").as_str(), "some-thing");
    }

    #[test]
    fn a_channel_key_normalises_like_the_store_always_did() {
        assert_eq!(ChannelKey::new(" Ops_Team ").unwrap().as_str(), "ops_team");
        assert!(ChannelKey::new("").is_err());
        assert!(ChannelKey::new("1 bad").is_err());
        assert!(ChannelKey::new("-leading").is_err());
        assert!(ChannelKey::new("a-b_c9").is_ok());
        assert!(ChannelKey::new(&"a".repeat(49)).is_err());
    }
}
