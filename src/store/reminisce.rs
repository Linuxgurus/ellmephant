use serde::Serialize;

use crate::search::Hit;

#[derive(Debug, Clone, Serialize)]
pub struct LongTermLeg {
    pub hits: Vec<Hit>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reply {
    pub long_term: LongTermLeg,
}
