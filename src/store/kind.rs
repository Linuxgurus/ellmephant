use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Memory,
    Project,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Memory => "memory",
            Kind::Project => "project",
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        if raw == Kind::Project.as_str() {
            Kind::Project
        } else {
            Kind::Memory
        }
    }

    pub fn keyslug(self, key: &str) -> String {
        format!("{}:{}", self.as_str(), key)
    }

    pub fn from_keyslug(slug: &str) -> Option<(Kind, &str)> {
        let (kind, key) = slug.split_once(':')?;
        if key.is_empty() {
            return None;
        }
        let kind = match kind {
            "memory" => Kind::Memory,
            "project" => Kind::Project,
            _ => return None,
        };
        Some((kind, key))
    }

    pub fn is_embeddable(self) -> bool {
        match self {
            Kind::Memory | Kind::Project => true,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "memory" => Some(Kind::Memory),
            "project" => Some(Kind::Project),
            _ => None,
        }
    }
}

pub const PROJECT_MARKER: &str = "prj:";

pub fn parse_target(token: &str) -> (Kind, String) {
    match token.strip_prefix(PROJECT_MARKER) {
        Some(key) => (Kind::Project, key.to_string()),
        None => (Kind::Memory, token.to_string()),
    }
}
