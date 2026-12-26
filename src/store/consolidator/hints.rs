use rusqlite::Connection;

use crate::error::Result;
use crate::search;

use super::{Item, Neighbour};

pub(super) fn append_affects_hints(
    conn: &Connection,
    item: &Item,
    neighbours: &mut Vec<Neighbour>,
    now: &str,
) -> Result<()> {
    for key in &item.affects {
        if neighbours.iter().any(|n| &n.key == key) {
            continue;
        }
        let Some(memory) = crate::store::get(conn, key)? else {
            continue;
        };
        if !crate::store::clock::live(memory.keep_until.as_deref(), now) {
            continue;
        }
        neighbours.push(Neighbour {
            key: key.clone(),
            title: memory.title.clone(),
            tags: memory.tags.clone(),
            chars: memory.body.chars().count(),
            snippet: search::snippet(&memory.body, search::SNIPPET_CHARS),
            via: "affects".to_string(),
            distance: None,
            score: None,
        });
    }
    Ok(())
}
