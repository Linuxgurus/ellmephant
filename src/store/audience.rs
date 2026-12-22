use std::collections::HashSet;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension as _};
use serde::Serialize;

use crate::names::{Audience, Pen};

pub const PUBLIC: &str = "public";

pub const PEN: &str = "pen:";

pub const SUBTREE: &str = "subtree:";

pub const MAX_TARGETS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Pen,
    Subtree,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: Kind,
    pub name: Pen,
}

impl Target {
    pub fn token(&self) -> String {
        match self.kind {
            Kind::Pen => format!("{PEN}{}", self.name),
            Kind::Subtree => format!("{SUBTREE}{}", self.name),
        }
    }
}

pub fn parse(value: &str) -> Option<Vec<Target>> {
    let value = value.trim();
    if value == PUBLIC {
        return Some(Vec::new());
    }
    let mut out: Vec<Target> = Vec::new();
    for raw in value.split(',') {
        let token = raw.trim().to_ascii_lowercase();
        let (kind, name) = token
            .strip_prefix(PEN)
            .map(|n| (Kind::Pen, n))
            .or_else(|| token.strip_prefix(SUBTREE).map(|n| (Kind::Subtree, n)))?;
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty()
            || name.contains(char::is_whitespace)
            || name == crate::identity::ANONYMOUS
        {
            return None;
        }
        let t = Target {
            kind,
            name: Pen::new(&name).ok()?,
        };
        if out.iter().any(|x| x.token() == t.token()) {
            return None;
        }
        out.push(t);
    }
    if out.is_empty() || out.len() > MAX_TARGETS {
        return None;
    }
    Some(out)
}

pub fn normalise(value: &str) -> crate::error::Result<String> {
    parse(value)
        .map(|targets| {
            if targets.is_empty() {
                PUBLIC.to_string()
            } else {
                targets.iter().map(Target::token).collect::<Vec<_>>().join(",")
            }
        })
        .ok_or_else(|| {
            crate::error::Error::Invalid(format!(
                "`{value}` is not an audience: use `public`, or up to {MAX_TARGETS} `pen:<name>` /                  `subtree:<name>` addresses, comma-separated, each naming a pen that exists"
            ))
        })
}

/// Whether two audience specs name the same set of addresses, regardless of
/// token order or spelling. This is the one canonical comparison: the write
/// rules and the `was_trapped` prose both ask it rather than each sorting a
/// token vector by hand.
pub fn same(stored: Option<&str>, next: &str) -> bool {
    if stored == Some(next) {
        return true;
    }
    match (parse(stored.unwrap_or_default()), parse(next)) {
        (Some(old), Some(new)) => {
            let mut a: Vec<String> = new.iter().map(|t| t.token()).collect();
            let mut b: Vec<String> = old.iter().map(|t| t.token()).collect();
            a.sort();
            b.sort();
            a == b
        }
        _ => false,
    }
}

pub fn pen(name: &str) -> String {
    format!("{PEN}{}", name.trim().to_ascii_lowercase())
}

pub fn effective(value: &str) -> &str {
    if value.trim().is_empty() {
        PUBLIC
    } else {
        value
    }
}

pub fn default_audience() -> Audience {
    Audience::public()
}

pub fn is_valid(value: &str) -> bool {
    parse(value).is_some()
}

pub fn for_write(private: bool, who: Option<&Pen>) -> crate::error::Result<Audience> {
    Audience::for_write(private, who)
}

pub fn validated(conn: &rusqlite::Connection, spec: &str) -> crate::error::Result<Audience> {
    Audience::validated(conn, spec)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reader {
    pen: Option<String>,
    extra: Vec<String>,
    own_subtree: Vec<String>,
    borrowed_pens: Vec<String>,
    root: bool,
    down: Vec<String>,
    borrowed: Vec<String>,
    all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportScope {
    pub reader: String,
    pub sees_all: bool,
    pub rows: i64,
    pub statement: String,
}

impl ReportScope {
    pub fn of(conn: &Connection, reader: &Reader) -> crate::error::Result<Self> {
        let rows = reader.scope().count(conn, "memory", "")?;
        Ok(Self::with_rows(reader, rows))
    }

    pub fn with_rows(reader: &Reader, rows: i64) -> Self {
        let label = match reader.pen_name() {
            Some(name) => name.to_string(),
            None if reader.is_maintenance() => "maintenance".to_string(),
            None => crate::identity::ANONYMOUS.to_string(),
        };
        Self {
            reader: label,
            sees_all: reader.is_maintenance(),
            rows,
            statement: format!("over the {rows} rows you can see"),
        }
    }
}

impl Reader {
    pub fn pen(name: &Pen) -> Self {
        Reader {
            pen: Some(pen(name.as_str())),
            extra: Vec::new(),
            own_subtree: Vec::new(),
            borrowed_pens: Vec::new(),
            root: false,
            down: Vec::new(),
            borrowed: Vec::new(),
            all: false,
        }
    }

    pub fn in_tree(mut self, conn: &rusqlite::Connection) -> Self {
        let Some(p) = self.pen.clone() else {
            return self;
        };
        let name = p.strip_prefix(PEN).unwrap_or(&p);
        let Ok(name) = Pen::new(name) else {
            return self;
        };
        let Ok(Some(row)) = crate::store::pen::find(conn, &name) else {
            return self;
        };
        let Ok(ancestors) = crate::store::pen::PenTree::new(conn).ancestors(&row) else {
            return self;
        };
        for row in std::iter::once(row).chain(ancestors) {
            let token = format!("{SUBTREE}{}", row.name.to_ascii_lowercase());
            if !self.extra.contains(&token) {
                self.own_subtree.push(token.clone());
                self.extra.push(token);
            }
        }
        self
    }

    pub fn with_borrowed(mut self, conn: &rusqlite::Connection) -> Self {
        let Some(p) = self.pen.clone() else {
            return self;
        };
        let me = p.strip_prefix(PEN).unwrap_or(&p);
        let Ok(me) = Pen::new(me) else {
            return self;
        };
        let Ok(held) = crate::store::sudo::reachable(conn, &me) else {
            return self;
        };
        for (pid, name, _source) in held {
            let bare = name.key();
            let token = format!("{PEN}{bare}");
            if !self.extra.contains(&token) {
                self.extra.push(token.clone());
            }
            if !self.borrowed_pens.contains(&bare) {
                self.borrowed_pens.push(bare.clone());
                self.borrowed.push(token);
            }
            let Ok(row) = crate::store::pen::by_id(conn, pid) else {
                continue;
            };
            if row.parent.is_none() {
                self.root = true;
            }
            let Ok(ancestors) = crate::store::pen::PenTree::new(conn).ancestors(&row) else {
                continue;
            };
            for row in std::iter::once(row).chain(ancestors) {
                let t = format!("{SUBTREE}{}", row.name.to_ascii_lowercase());
                if !self.extra.contains(&t) {
                    self.extra.push(t.clone());
                    if !self.borrowed.contains(&t) {
                        self.borrowed.push(t);
                    }
                }
            }
        }
        self
    }

    pub fn is_borrowed(&self, audience: &Audience) -> bool {
        if self.exact(audience) {
            return false;
        }
        if Self::matches(audience, &self.own_subtree) {
            return false;
        }
        self.root || Self::matches(audience, &self.borrowed)
    }

    pub fn as_root(mut self) -> Self {
        self.root = true;
        self
    }

    pub fn down(&self) -> usize {
        self.down.len()
    }

    pub fn pen_name(&self) -> Option<&str> {
        self.pen.as_deref().and_then(|p| p.strip_prefix(PEN))
    }

    pub fn is_root(&self) -> bool {
        self.root
    }

    /// The maintenance reader: the owner's forensic view (`root`) or the store's own rebuild
    /// readers (`all`). The only reader shown the `withheld` class of the link audit; every other
    /// reader sees those edges as absent, exactly as it sees the rows themselves.
    pub fn is_maintenance(&self) -> bool {
        self.all || self.root
    }

    pub fn anonymous() -> Self {
        Reader::default()
    }

    /// The maintenance view (root, every row, no pen identity). CLI diagnostics and evaluation
    /// only — doors and store queries take a reader from the caller, never this.
    #[doc(hidden)]
    pub(crate) fn maintenance() -> Self {
        Reader {
            pen: None,
            extra: Vec::new(),
            own_subtree: Vec::new(),
            borrowed_pens: Vec::new(),
            root: true,
            borrowed: Vec::new(),
            down: Vec::new(),
            all: true,
        }
    }

    /// Test-only alias for the maintenance reader. Compiled out of release builds so a door or
    /// store path cannot accidentally construct it; `tests/architecture.rs` also forbids it there.
    #[cfg(any(test, debug_assertions))]
    pub fn everything() -> Self {
        Self::maintenance()
    }

    pub fn as_audience(&self) -> Option<&str> {
        self.pen.as_deref()
    }

    pub fn crossed_keys(
        conn: &rusqlite::Connection,
        reader: &Reader,
        keys: &[&str],
    ) -> crate::error::Result<Vec<String>> {
        if keys.is_empty() || reader.all || reader.down.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut stmt = conn.prepare("SELECT audience FROM memory WHERE key = ?1")?;
        for key in keys {
            let audience: Option<Audience> = stmt
                .query_row(rusqlite::params![key], |r| r.get(0))
                .optional()?;
            if audience.is_some_and(|a| reader.crosses(&a)) {
                out.push((*key).to_string());
            }
        }
        Ok(out)
    }

    pub fn crosses(&self, audience: &Audience) -> bool {
        !self.all && !audience.is_public() && self.sees(audience) && !self.exact(audience)
    }

    pub fn exact(&self, audience: &Audience) -> bool {
        let Some(p) = &self.pen else {
            return false;
        };
        audience.parse().iter().any(|x| x.token() == *p)
    }

    pub fn sees(&self, audience: &Audience) -> bool {
        if self.all || self.root || audience.is_public() {
            return true;
        }
        self.permits(&audience.parse())
    }

    /// The row-level gate: the audience AND a deadline not yet reached. `now` is
    /// the store's clock, fetched once by the caller so a listing compares every
    /// row against the same instant.
    pub fn sees_live(&self, audience: &Audience, keep_until: Option<&str>, now: &str) -> bool {
        self.sees(audience) && crate::store::clock::live(keep_until, now)
    }

    fn permits(&self, targets: &[Target]) -> bool {
        let Some(me) = &self.pen else {
            return false;
        };
        targets.iter().any(|t| {
            let token = t.token();
            token == *me || self.extra.contains(&token)
        })
    }

    fn matches(audience: &Audience, tokens: &[String]) -> bool {
        audience
            .parse()
            .iter()
            .any(|t| tokens.iter().any(|x| *x == t.token()))
    }

    pub fn scope(&self) -> Scope {
        let (sql, binds) = self.sql();
        Scope { sql, binds }
    }

    pub fn sql(&self) -> (String, Vec<String>) {
        if self.all || self.root {
            return (LIVE.to_string(), Vec::new());
        }
        let Some(me) = &self.pen else {
            return (format!("audience = 'public' AND {LIVE}"), Vec::new());
        };
        let mut tokens = vec![me.clone()];
        tokens.extend(self.extra.iter().cloned());
        let mut binds = Vec::new();
        let mut clauses = Vec::new();
        for t in tokens {
            binds.push(format!(",{t},"));
            clauses.push("instr(',' || lower(audience) || ',', ?) > 0".to_string());
        }
        (
            format!(
                "(audience = 'public' OR {}) AND {LIVE}",
                clauses.join(" OR ")
            ),
            binds,
        )
    }
}

/// The read filter, in the one place every scoped read passes through. A row past
/// its deadline is absent at the instant, before the sweep has reclaimed it.
const LIVE: &str = "(keep_until IS NULL OR keep_until > datetime('now'))";

#[derive(Debug, Clone)]
pub struct Scope {
    sql: String,
    binds: Vec<String>,
}

impl Scope {
    pub fn all_live() -> Self {
        Scope {
            sql: LIVE.to_string(),
            binds: Vec::new(),
        }
    }

    pub fn parts(&self) -> (&str, &[String]) {
        (&self.sql, &self.binds)
    }

    fn where_clause(clause: &str) -> String {
        if clause.trim().is_empty() {
            " WHERE {pred}".to_string()
        } else {
            format!(" WHERE ({{pred}}) AND ({clause})")
        }
    }

    /// Replace every `{pred}` with this scope's predicate, expanding its binds in place, and
    /// interleave `extra` bindings with the `?` each part of the template already holds. The
    /// predicate and its bind vector never travel apart, so an occurrence cannot lose its binds.
    fn merged(&self, template: &str, extra: &[Value]) -> (String, Vec<Value>) {
        let mut sql = String::with_capacity(template.len() + self.sql.len());
        let mut binds: Vec<Value> = Vec::new();
        let mut extra = extra.iter();
        for (i, part) in template.split("{pred}").enumerate() {
            if i > 0 {
                sql.push_str(&self.sql);
                binds.extend(self.binds.iter().cloned().map(Value::from));
            }
            sql.push_str(part);
            for _ in 0..part.matches('?').count() {
                binds.push(extra.next().cloned().expect("a bind for every `?`"));
            }
        }
        debug_assert!(extra.next().is_none(), "a `?` for every bind");
        debug_assert_eq!(binds.len(), sql.matches('?').count());
        (sql, binds)
    }

    pub fn query_row<T>(
        &self,
        conn: &Connection,
        template: &str,
        extra: &[Value],
        map: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<T> {
        let (sql, binds) = self.merged(template, extra);
        Ok(conn.query_row(&sql, rusqlite::params_from_iter(binds), map)?)
    }

    pub fn query<T>(
        &self,
        conn: &Connection,
        template: &str,
        extra: &[Value],
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<Vec<T>> {
        let (sql, binds) = self.merged(template, extra);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(binds), map)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn row<T>(
        &self,
        conn: &Connection,
        template: &str,
        map: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<T> {
        self.query_row(conn, template, &[], map)
    }

    pub fn rows<T>(
        &self,
        conn: &Connection,
        template: &str,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> crate::error::Result<Vec<T>> {
        self.query(conn, template, &[], map)
    }

    pub fn count(&self, conn: &Connection, table: &str, clause: &str) -> crate::error::Result<i64> {
        self.row(
            conn,
            &format!("SELECT count(*) FROM {table}{}", Self::where_clause(clause)),
            |r| r.get(0),
        )
    }

    pub fn sum(
        &self,
        conn: &Connection,
        table: &str,
        expr: &str,
        clause: &str,
    ) -> crate::error::Result<i64> {
        self.row(
            conn,
            &format!(
                "SELECT coalesce(sum({expr}), 0) FROM {table}{}",
                Self::where_clause(clause)
            ),
            |r| r.get(0),
        )
    }

    pub fn ids(
        &self,
        conn: &Connection,
        table: &str,
        clause: &str,
    ) -> crate::error::Result<HashSet<i64>> {
        let ids = self.rows(
            conn,
            &format!("SELECT id FROM {table}{}", Self::where_clause(clause)),
            |r| r.get(0),
        )?;
        Ok(ids.into_iter().collect())
    }
}

#[derive(Debug, Clone)]
pub struct Forensic<'a> {
    pub pen: &'a str,
    pub reason: &'a str,
}

impl Reader {
    pub fn visible_ids(
        &self,
        conn: &rusqlite::Connection,
    ) -> crate::error::Result<Option<HashSet<i64>>> {
        let total: i64 = conn.query_row("SELECT count(*) FROM memory", [], |r| r.get(0))?;
        let scope = self.scope();
        if scope.count(conn, "memory", "")? == total {
            return Ok(None);
        }
        Ok(Some(scope.ids(conn, "memory", "")?))
    }

    /// The keys of the rows this reader may see, or `None` when it may see every row.
    pub fn visible_keys(
        &self,
        conn: &rusqlite::Connection,
    ) -> crate::error::Result<Option<HashSet<String>>> {
        let Some(ids) = self.visible_ids(conn)? else {
            return Ok(None);
        };
        let mut stmt = conn.prepare("SELECT key FROM memory WHERE id = ?1")?;
        let mut keys = HashSet::new();
        for id in ids {
            if let Ok(key) = stmt.query_row([id], |r| r.get::<_, String>(0)) {
                keys.insert(key);
            }
        }
        Ok(Some(keys))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::Key;

    #[test]
    fn public_is_everyones_and_a_pen_is_one_pen() {
        assert!(Reader::anonymous().sees(&Audience::public()));
        assert!(Reader::pen(&Pen::new("stet").unwrap()).sees(&Audience::public()));
        assert!(Reader::pen(&Pen::new("stet").unwrap()).sees(&Audience::new("pen:stet").unwrap()));
        assert!(
            !Reader::pen(&Pen::new("stet").unwrap()).sees(&Audience::new("pen:james").unwrap())
        );
        assert!(
            !Reader::anonymous().sees(&Audience::new("pen:stet").unwrap()),
            "a penless reader is not a pen: it sees public rows only"
        );
    }

    #[test]
    fn audience_values_are_one_spelling() {
        assert_eq!(pen("Stet"), "pen:stet");
        assert_eq!(pen(" STET "), "pen:stet");
        assert!(is_valid("public"));
        assert!(is_valid("pen:stet"));
        assert!(!is_valid("private"));
        assert!(!is_valid("pen:"));
        assert!(!is_valid("pen:a,b"));
    }

    #[test]
    fn a_private_write_needs_a_proven_pen() {
        assert_eq!(for_write(false, None).unwrap(), PUBLIC);
        assert_eq!(
            for_write(true, Some(&Pen::new("Stet").unwrap())).unwrap(),
            "pen:stet"
        );
        assert!(
            for_write(true, None).is_err(),
            "private to nobody is not a tier"
        );
        assert!(
            for_write(true, Some(&Pen::new(crate::identity::ANONYMOUS).unwrap())).is_err(),
            "anonymous is a truth, not a pen"
        );
    }

    #[test]
    fn the_sql_predicate_says_the_same_thing_as_sees() {
        let (sql, binds) = Reader::anonymous().sql();
        assert_eq!(sql, format!("audience = 'public' AND {LIVE}"));
        assert!(binds.is_empty());
        assert!(
            LIVE.contains("keep_until"),
            "every scoped read honours a deadline"
        );
        assert_eq!(
            Reader::everything().sql().0,
            LIVE,
            "even the maintenance reader"
        );
        let (sql, binds) = Reader::pen(&Pen::new("stet").unwrap()).sql();
        assert!(sql.contains("instr"), "{sql}");
        assert_eq!(binds, vec![",pen:stet,".to_string()]);
        assert_eq!(Reader::pen(&Pen::new("stet").unwrap()).down(), 0);

        assert_eq!(sql.matches('?').count(), binds.len());
    }

    #[test]
    fn a_predicate_above_and_below_a_third_clause_keeps_its_binds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::config::Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).expect("store");
        for name in ["stet", "james"] {
            conn.execute(
                "INSERT INTO pen (name, kind, parent_id) \
                 VALUES (?1, 'self', (SELECT id FROM pen WHERE name = 'estate'))",
                [name],
            )
            .expect("pen");
        }
        for (key, audience) in [
            ("mine", "pen:stet"),
            ("pub", "public"),
            ("theirs", "pen:james,pen:stet"),
        ] {
            crate::store::add(
                &conn,
                &crate::store::Memory {
                    key: Key::new(key).unwrap(),
                    title: key.into(),
                    body: format!("body of {key}"),
                    audience: Audience::new(audience).unwrap(),
                    asserted_by: Some(Pen::new("stet").unwrap()),
                    ..Default::default()
                },
            )
            .expect("add");
        }

        let mut reader = Reader::pen(&Pen::new("stet").unwrap());
        reader.extra.push("pen:james".into());
        let scope = reader.scope();
        let rows = scope
            .query(
                &conn,
                "SELECT key FROM memory WHERE ({pred}) AND key <> ? AND ({pred}) ORDER BY key",
                &[Value::Text("theirs".into())],
                |r| r.get::<_, String>(0),
            )
            .expect("the predicate above and below the third clause binds in order");
        assert_eq!(rows, vec!["mine".to_string(), "pub".to_string()]);
        assert_eq!(
            scope
                .ids(&conn, "memory", "key <> 'pub'")
                .expect("ids")
                .len(),
            2
        );
    }

    #[test]
    fn an_audience_is_a_list_of_exact_or_subtree_addresses() {
        assert!(is_valid("public"));
        assert!(is_valid("pen:stet"));
        assert!(is_valid("pen:james,pen:cline"));
        assert!(is_valid("subtree:james"));
        assert!(is_valid("pen:james,subtree:stet"));
        assert!(
            !is_valid("private"),
            "a word we do not know is not an audience"
        );
        assert!(!is_valid("pen:"), "an empty name names nobody");
        assert!(
            !is_valid("pen:a,pen:a"),
            "a duplicate is a typo, not a second grant"
        );
        assert!(
            is_valid("pen:james , pen:cline"),
            "whitespace AROUND a token is tolerated"
        );
        assert!(!is_valid("pen:ja mes"), "whitespace INSIDE a name is not");
        assert!(
            !is_valid("pen:anonymous"),
            "anonymous is a truth, not a pen"
        );
        let too_many: String = (0..9)
            .map(|i| format!("pen:p{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(
            !is_valid(&too_many),
            "more than MAX_TARGETS is a mailing list"
        );
        assert_eq!(normalise("PEN:Stet").unwrap(), "pen:stet");
        assert_eq!(
            normalise("pen:stet,subtree:james").unwrap(),
            "pen:stet,subtree:james"
        );
        assert_eq!(normalise("public").unwrap(), "public");
    }

    #[test]
    fn a_named_pen_is_exact_and_subtree_reaches_down() {
        let stet = Reader::pen(&Pen::new("stet").unwrap());
        assert!(stet.sees(&Audience::new("pen:stet").unwrap()));
        assert!(
            stet.sees(&Audience::new("pen:james,pen:stet").unwrap()),
            "a list matches if any address is mine"
        );
        assert!(!stet.sees(&Audience::new("pen:james").unwrap()));
        assert!(
            !stet.sees(&Audience::new("subtree:james").unwrap()),
            "a pen with no tree reaches nothing above it"
        );

        let mut stet = Reader::pen(&Pen::new("stet").unwrap());
        stet.extra.push("subtree:estate".to_string());
        stet.extra.push("subtree:james".to_string());
        assert!(
            stet.sees(&Audience::new("subtree:james").unwrap()),
            "a share aimed at my branch"
        );
        assert!(
            stet.sees(&Audience::new("pen:stet,subtree:estate").unwrap()),
            "any address on the row is enough"
        );
        assert!(
            !stet.sees(&Audience::new("subtree:someoneelse").unwrap()),
            "and only the tokens are real"
        );

        let mut root = Reader::pen(&Pen::new("estate").unwrap());
        root.root = true;
        assert!(root.sees(&Audience::new("pen:stet").unwrap()));
        assert!(root.sees(&Audience::new("subtree:james,pen:hands").unwrap()));

        assert!(
            Audience::new("everyone-i-like").is_err(),
            "an unknown tier is not an audience at all"
        );
        assert!(!Reader::anonymous().sees(&Audience::new("pen:stet").unwrap()));
    }
}
