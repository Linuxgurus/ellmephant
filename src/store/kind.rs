use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Memory,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Memory => "memory",
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        debug_assert_eq!(raw, "memory");
        Kind::Memory
    }

    pub fn keyslug(self, key: &str) -> String {
        format!("{}:{}", self.as_str(), key)
    }

    pub fn from_keyslug(slug: &str) -> Option<(Kind, &str)> {
        let (kind, key) = slug.split_once(':')?;
        if key.is_empty() {
            return None;
        }
        match kind {
            "memory" => Some((Kind::Memory, key)),
            _ => None,
        }
    }

    pub fn is_embeddable(self) -> bool {
        match self {
            Kind::Memory => true,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "memory" => Some(Kind::Memory),
            _ => None,
        }
    }
}
