use axum::http::HeaderMap;

use crate::config::Paths;

pub const FROM: &str = "x-stet-from";
pub const AUTH: &str = "x-stet-auth";
pub const ANONYMOUS: &str = "anonymous";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    Forged(String),
    Unavailable(String),
}

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Denied::Forged(claimed) => write!(
                f,
                "`{FROM}: {claimed}` was refused: the `{AUTH}` proof is missing or wrong. A write is \
                 stamped with the connection's proven identity, so an unproven name would be a lie \
                 with a signature. Send the pair, or omit `{FROM}` and write as `{ANONYMOUS}`."
            ),
            Denied::Unavailable(why) => {
                write!(f, "authentication is unavailable: {why}")
            }
        }
    }
}

impl std::error::Error for Denied {}

pub fn proof(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

pub fn resolve(paths: &Paths, headers: &HeaderMap) -> Result<Option<String>, Denied> {
    let Some(raw) = headers.get(FROM) else {
        return Ok(None);
    };
    let claimed = raw.to_str().map(str::trim).unwrap_or_default();
    if claimed.is_empty() {
        return Ok(None);
    }
    let proof = proof(headers).unwrap_or_default();
    let conn = crate::db::open_read_only(paths).map_err(|e| Denied::Unavailable(e.to_string()))?;
    let claimed_pen =
        crate::names::Pen::new(claimed).map_err(|_| Denied::Forged(claimed.to_string()))?;
    match crate::store::credential::verify(&conn, &claimed_pen, proof) {
        Ok(Some(name)) => Ok(Some(name.to_string())),
        Ok(None) => Err(Denied::Forged(claimed.to_string())),
        Err(e) => Err(Denied::Unavailable(e.to_string())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Denied(Denied),
    Missing(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Denied(d) => d.fmt(f),
            Refusal::Missing(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Refusal {}

/// One connection's authority, resolved once at the door.
///
/// The four states are mutually exclusive, so precedence is structural rather than an implicit
/// rule over independent flags:
///
/// * `Proven` — the request presented a name and proof that verified against the credential store.
/// * `Declared` — a transport that IS a pen (stdio), with no request-level credentials. Never
///   layered onto headers: a headerless HTTP request stays `Anonymous` even when the server was
///   built `with_identity` (soma/ellmephant#248).
/// * `Denied` — a name was claimed and its proof was missing/wrong, or authentication was
///   unavailable. A denied claim never falls back to a declared name or anonymous.
/// * `Anonymous` — no identity was presented.
#[derive(Debug, Clone, Default)]
pub enum Caller {
    Proven(crate::names::Pen),
    Declared(crate::names::Pen),
    Denied(Denied),
    #[default]
    Anonymous,
}

impl Caller {
    pub fn from_headers(paths: &Paths, headers: &HeaderMap) -> Self {
        match resolve(paths, headers) {
            Ok(Some(name)) => match crate::names::Pen::new(&name) {
                Ok(pen) => Caller::Proven(pen),
                Err(_) => Caller::Anonymous,
            },
            Ok(None) => Caller::Anonymous,
            Err(denied) => Caller::Denied(denied),
        }
    }

    /// A transport that IS a pen, with no request-level credentials of its own: stdio. There is no
    /// `declare` on top of `from_headers`, because that would let a headerless HTTP request inherit
    /// the server's declared name and write as it — the defect in soma/ellmephant#248.
    pub fn transport(declared: Option<&str>) -> Self {
        declared
            .and_then(|p| crate::names::Pen::new(p).ok())
            .map(Caller::Declared)
            .unwrap_or(Caller::Anonymous)
    }

    /// The pen this connection writes as, when one is available. `Denied` and `Anonymous` have
    /// none; the single total rule is the match below.
    pub fn proven(&self) -> Option<&crate::names::Pen> {
        match self {
            Caller::Proven(pen) | Caller::Declared(pen) => Some(pen),
            Caller::Denied(_) | Caller::Anonymous => None,
        }
    }

    pub fn denied(&self) -> Option<&Denied> {
        match self {
            Caller::Denied(denied) => Some(denied),
            Caller::Proven(_) | Caller::Declared(_) | Caller::Anonymous => None,
        }
    }

    pub fn pen(&self) -> Result<&crate::names::Pen, Refusal> {
        self.pen_or(
            "refused: a write requires a proven identity — send `X-Stet-From` and `X-Stet-Auth` \
             (reads need neither). `whoami` reports what this connection is.",
        )
    }

    pub fn pen_or(&self, missing: &str) -> Result<&crate::names::Pen, Refusal> {
        match self {
            Caller::Proven(pen) | Caller::Declared(pen) => Ok(pen),
            Caller::Denied(denied) => Err(Refusal::Denied(denied.clone())),
            Caller::Anonymous => Err(Refusal::Missing(missing.to_string())),
        }
    }

    pub fn reader(&self) -> crate::store::audience::Reader {
        match self.proven() {
            Some(name) => crate::store::audience::Reader::pen(name),
            None => crate::store::audience::Reader::anonymous(),
        }
    }

    /// Lease policy for this caller under the process's `ELLMEPHANT_LEASERS`.
    pub fn may_lease(&self) -> Result<(), String> {
        self.may_lease_with(&LeasePolicy::from_env())
    }

    /// Lease policy for this caller under an injected policy (used by tests and embedders).
    pub fn may_lease_with(&self, policy: &LeasePolicy) -> Result<(), String> {
        policy.check(self.proven().map(crate::names::Pen::as_str))
    }
}

/// Which pens may take a lease. Empty means everyone. Parsed once at the edge, then checked
/// against the caller's resolved identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeasePolicy {
    leasers: Vec<String>,
}

impl LeasePolicy {
    pub fn from_env() -> Self {
        Self::parse(std::env::var("ELLMEPHANT_LEASERS").ok().as_deref())
    }

    pub fn parse(raw: Option<&str>) -> Self {
        let leasers = raw
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .collect();
        Self { leasers }
    }

    pub fn check(&self, name: Option<&str>) -> Result<(), String> {
        if self.leasers.is_empty() {
            return Ok(());
        }
        match name {
            Some(n) if self.leasers.iter().any(|l| l.eq_ignore_ascii_case(n)) => Ok(()),
            Some(n) => Err(format!(
                "`{n}` may not take a lease: `ELLMEPHANT_LEASERS` does not name it."
            )),
            None => Err(
                "a lease needs a PROVEN identity: send `X-Stet-From` and `X-Stet-Auth` together."
                    .to_string(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::Pen;
    use axum::http::{HeaderValue, header::HeaderName};

    fn headers(from: Option<&str>, auth: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(v) = from {
            h.insert(
                HeaderName::from_static(FROM),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        if let Some(v) = auth {
            h.insert(
                HeaderName::from_static(AUTH),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    fn store() -> (tempfile::TempDir, Paths, String) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_root(dir.path());
        let conn = crate::db::open(&paths).unwrap();
        conn.execute(
            "INSERT INTO pen (name, kind, parent_id)
             VALUES ('James', 'self', (SELECT id FROM pen WHERE name = 'estate'))",
            [],
        )
        .unwrap();
        let secret =
            crate::store::credential::issue(&conn, &Pen::new("James").unwrap(), None).unwrap();
        (dir, paths, secret)
    }

    #[test]
    fn no_claim_attributes_nothing() {
        let (_dir, paths, _secret) = store();
        assert_eq!(resolve(&paths, &headers(None, None)), Ok(None));
        assert_eq!(resolve(&paths, &headers(Some("  "), None)), Ok(None));
    }

    #[test]
    fn a_proved_claim_returns_the_stored_spelling() {
        let (_dir, paths, secret) = store();
        assert_eq!(
            resolve(&paths, &headers(Some("james"), Some(&secret))),
            Ok(Some("James".to_string()))
        );
    }

    #[test]
    fn a_forged_claim_is_refused_and_names_itself() {
        let (_dir, paths, secret) = store();
        assert_eq!(
            resolve(&paths, &headers(Some("James"), Some("hunter2"))),
            Err(Denied::Forged("James".into()))
        );
        assert_eq!(
            resolve(&paths, &headers(Some("James"), None)),
            Err(Denied::Forged("James".into()))
        );
        assert_eq!(
            resolve(&paths, &headers(Some("James"), Some(&secret))),
            Ok(Some("James".to_string()))
        );
    }

    #[test]
    fn a_retired_pen_stops_proving_its_old_secret() {
        let (_dir, paths, secret) = store();
        {
            let conn = crate::db::open(&paths).unwrap();
            conn.execute(
                "UPDATE pen SET ceased_at = datetime('now') WHERE name = 'James'",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            resolve(&paths, &headers(Some("James"), Some(&secret))),
            Err(Denied::Forged("James".into()))
        );
    }

    #[test]
    fn pen_refuses_both_a_missing_and_a_forged_claim() {
        let (_dir, paths, secret) = store();

        let absent = Caller::from_headers(&paths, &headers(None, None));
        assert_eq!(absent.proven(), None);
        assert!(matches!(absent.pen(), Err(Refusal::Missing(_))));
        assert_eq!(absent.reader().pen_name(), None);

        let forged = Caller::from_headers(&paths, &headers(Some("James"), Some("wrong")));
        assert!(matches!(
            forged.pen(),
            Err(Refusal::Denied(Denied::Forged(_)))
        ));
        assert_eq!(forged.reader().pen_name(), None);

        let proved = Caller::from_headers(&paths, &headers(Some("James"), Some(&secret)));
        assert_eq!(proved.pen().unwrap().as_str(), "James");
    }

    #[test]
    fn a_declared_transport_still_names_itself() {
        // stdio is the one door where the process was started as a pen: there are no headers, so the
        // declaration is the identity. The HTTP branch must never construct a caller this way.
        let declared = Caller::transport(Some("James"));
        assert_eq!(declared.proven().unwrap().as_str(), "James");
        assert_eq!(declared.pen().unwrap().as_str(), "James");
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum PenOutcome {
        Pen,
        Missing,
        Denied,
    }

    #[test]
    fn the_four_caller_states_have_one_precedence_table() {
        let james = Pen::new("James").unwrap();
        let denied = Denied::Forged("James".into());
        let cases = [
            (
                "proven",
                Caller::Proven(james.clone()),
                Some("James"),
                None,
                PenOutcome::Pen,
                Some("james"),
            ),
            (
                "declared",
                Caller::Declared(james.clone()),
                Some("James"),
                None,
                PenOutcome::Pen,
                Some("james"),
            ),
            (
                "denied",
                Caller::Denied(denied.clone()),
                None,
                Some(&denied),
                PenOutcome::Denied,
                None,
            ),
            (
                "anonymous",
                Caller::Anonymous,
                None,
                None,
                PenOutcome::Missing,
                None,
            ),
        ];
        for (state, caller, proven, expected_denied, pen_outcome, reader_pen) in cases {
            assert_eq!(
                caller.proven().map(Pen::as_str),
                proven,
                "{state}: proven()"
            );
            assert_eq!(caller.denied(), expected_denied, "{state}: denied()");
            match pen_outcome {
                PenOutcome::Pen => assert_eq!(
                    caller.pen().unwrap().as_str(),
                    proven.unwrap(),
                    "{state}: pen()"
                ),
                PenOutcome::Missing => {
                    assert!(matches!(caller.pen(), Err(Refusal::Missing(_))), "{state}")
                }
                PenOutcome::Denied => {
                    assert!(matches!(caller.pen(), Err(Refusal::Denied(_))), "{state}")
                }
            }
            assert_eq!(caller.reader().pen_name(), reader_pen, "{state}: reader()");
        }
    }

    #[test]
    fn denied_never_falls_back_to_anonymous_or_declared() {
        // A forged name on an HTTP request is Denied, not Anonymous — collapsing it was the bug
        // fixed for #231.
        let (_dir, paths, _secret) = store();
        let forged = Caller::from_headers(&paths, &headers(Some("James"), Some("hunter2")));
        assert!(matches!(forged, Caller::Denied(Denied::Forged(_))));
        assert!(matches!(
            forged.pen(),
            Err(Refusal::Denied(Denied::Forged(_)))
        ));
        assert_eq!(forged.proven(), None);
        assert_eq!(forged.reader().pen_name(), None);

        // Empty/blank transport declarations collapse to Anonymous, not a named state.
        assert!(matches!(Caller::transport(None), Caller::Anonymous));
        assert!(matches!(Caller::transport(Some("  ")), Caller::Anonymous));
        assert!(matches!(Caller::default(), Caller::Anonymous));
    }

    #[test]
    fn lease_policy_is_table_driven_over_the_four_states() {
        let james = Pen::new("James").unwrap();
        let denied = Caller::Denied(Denied::Unavailable("db down".into()));
        let policy = LeasePolicy::parse(Some(" james , STET "));
        let open = LeasePolicy::default();
        let cases = [
            (
                "proven permitted",
                Caller::Proven(james.clone()),
                &policy,
                true,
            ),
            (
                "declared permitted",
                Caller::Declared(james.clone()),
                &policy,
                true,
            ),
            ("denied refused", denied, &policy, false),
            ("anonymous refused", Caller::Anonymous, &policy, false),
            (
                "proven not named",
                Caller::Proven(Pen::new("other").unwrap()),
                &policy,
                false,
            ),
            (
                "empty policy allows proven",
                Caller::Proven(james.clone()),
                &open,
                true,
            ),
            (
                "empty policy allows anonymous",
                Caller::Anonymous,
                &open,
                true,
            ),
        ];
        for (label, caller, policy, allowed) in cases {
            assert_eq!(
                caller.may_lease_with(policy).is_ok(),
                allowed,
                "{label}: {:?}",
                caller.may_lease_with(policy)
            );
        }
        assert!(policy.check(Some("james")).is_ok() && policy.check(Some("Stet")).is_ok());
    }
}
