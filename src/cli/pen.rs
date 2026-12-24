use crate::config::{Config, Paths};
use crate::db;
use crate::error::{Error, Result};
use crate::names::Pen;
use crate::store;

pub fn attach(paths: &Paths, cfg: &Config, edges: &[String]) -> Result<()> {
    if edges.is_empty() {
        return Err(Error::Invalid(
            "pen attach wants at least one `child=parent` edge".into(),
        ));
    }
    paths.ensure()?;
    let conn = db::open_with(paths, cfg)?;
    let mut changed = 0;
    let mut already = 0;
    let mut refusals: Vec<String> = Vec::new();
    for edge in edges {
        let Some((child, parent)) = edge.split_once('=') else {
            refusals.push(format!("{edge}: expected `child=parent`"));
            continue;
        };
        let (Ok(child_pen), Ok(parent_pen)) = (Pen::new(child), Pen::new(parent)) else {
            refusals.push(format!("{edge}: malformed pen name"));
            continue;
        };
        let (child, parent) = (child.trim(), parent.trim());
        match store::seed_parent(&conn, &child_pen, &parent_pen) {
            Ok(store::Seeded::Attached) => {
                println!("  attached  {child} → {parent}");
                changed += 1;
            }
            Ok(store::Seeded::Already) => {
                println!("  already   {child} → {parent}");
                already += 1;
            }
            Ok(store::Seeded::Disagrees(current)) => {
                store::set_parent(&conn, &child_pen, &parent_pen)?;
                println!("  moved     {child}: {current} → {parent}");
                changed += 1;
            }
            Err(e) => refusals.push(format!("{child}={parent}: {e}")),
        }
    }
    for r in &refusals {
        eprintln!("  refused   {r}");
    }
    println!(
        "{changed} changed, {already} already stood, {} refused",
        refusals.len()
    );
    if refusals.is_empty() {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "{} edge(s) refused",
            refusals.len()
        )))
    }
}

pub fn mint(paths: &Paths, cfg: &Config, name: &str, parent: &str, kind: &str) -> Result<()> {
    paths.ensure()?;
    let conn = db::open_with(paths, cfg)?;
    let caller = Pen::new(parent)?;
    let name = Pen::new(name)?;
    let minted = store::mint(&conn, &caller, &name, kind)?;
    println!(
        "  minted    {} ({}) under {}",
        minted.name, minted.kind, minted.parent
    );
    println!("  secret    {}", minted.secret);
    println!("            shown ONCE — hand it to the pen, then have it rotate.");
    Ok(())
}

pub fn rotate(paths: &Paths, cfg: &Config, name: &str) -> Result<()> {
    paths.ensure()?;
    let conn = db::open_with(paths, cfg)?;
    let name = Pen::new(name)?;
    let secret = store::credential::rotate(&conn, None, &name)?;
    println!("  pending   {name}");
    println!("  secret    {secret}");
    println!(
        "            shown ONCE — persist it, then run `ellmephant pen confirm {name}` to retire the previous secret."
    );
    Ok(())
}

pub fn confirm(paths: &Paths, cfg: &Config, name: &str) -> Result<()> {
    paths.ensure()?;
    let conn = db::open_with(paths, cfg)?;
    let name = Pen::new(name)?;
    let was_pending = store::credential::confirm_provisioning(&conn, &name)?;
    if was_pending {
        println!("  confirmed {name} — the previous secret is dead on the next call.");
    } else {
        println!("  confirmed {name} — no pending rotation was waiting.");
    }
    Ok(())
}

pub fn tree(paths: &Paths, cfg: &Config) -> Result<()> {
    paths.ensure()?;
    let conn = db::open_with(paths, cfg)?;
    let mut stmt = conn.prepare(
        "SELECT p.name, coalesce(q.name, ''), coalesce(p.ceased_at, ''), coalesce(p.frozen_at, '')
           FROM pen p LEFT JOIN pen q ON q.id = p.parent_id
          ORDER BY p.name COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut roots = 0;
    for row in rows {
        let (name, parent, ceased, frozen) = row?;
        let mut marks = String::new();
        if !ceased.is_empty() {
            marks.push_str("  (retired)");
        } else if !frozen.is_empty() {
            marks.push_str("  (frozen)");
        }
        if parent.is_empty() {
            roots += 1;
            println!("  {name:<12} (root){marks}");
        } else {
            println!("  {name:<12} ← {parent}{marks}");
        }
    }
    println!("{roots} root(s) — one root is the invariant");
    Ok(())
}
