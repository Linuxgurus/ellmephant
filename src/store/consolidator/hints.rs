use rusqlite::Connection;

use crate::error::Result;
use crate::search;
use crate::store::audience::Reader;
use crate::store::visibility::AudienceResolver;

use super::{Item, Neighbour};

pub(super) fn append_affects_hints(
    conn: &Connection,
    reader: &Reader,
    item: &Item,
    neighbours: &mut Vec<Neighbour>,
    now: &str,
) -> Result<()> {
    let resolver = AudienceResolver::new(reader);
    for key in &item.affects {
        if neighbours.iter().any(|n| &n.key == key) {
            continue;
        }
        let Some(memory) = crate::store::get(conn, key)? else {
            continue;
        };
        if !resolver.allows_at(conn, key, now)? {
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
