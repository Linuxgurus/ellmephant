use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Rel {
    #[serde(rename = "see")]
    See,
    #[serde(rename = "supersedes")]
    Supersedes,
    #[serde(rename = "part-of")]
    PartOf,
    #[serde(rename = "contradicts")]
    Contradicts,
}

impl Rel {
    pub fn as_str(self) -> &'static str {
        match self {
            Rel::See => "see",
            Rel::Supersedes => "supersedes",
            Rel::PartOf => "part-of",
            Rel::Contradicts => "contradicts",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "see" => Some(Rel::See),
            "supersedes" => Some(Rel::Supersedes),
            "part-of" => Some(Rel::PartOf),
            "contradicts" => Some(Rel::Contradicts),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Rel::parse(raw).unwrap_or(Rel::See)
    }
}
