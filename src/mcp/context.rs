use super::*;

pub(super) fn caller_of(
    ctx: &rmcp::service::RequestContext<rmcp::RoleServer>,
    declared: Option<&str>,
    paths: &Paths,
) -> crate::identity::Caller {
    match ctx.extensions.get::<axum::http::request::Parts>() {
        // ★ HTTP: the headers decide, alone. `declared` is the server's transport identity and must
        // not be layered over a request that sent none — doing so made a headerless MCP-over-HTTP
        // write succeed where the REST door returned 401 (soma/ellmephant#248).
        Some(parts) => crate::identity::Caller::from_headers(paths, &parts.headers),
        None => crate::identity::Caller::transport(declared),
    }
}

pub(super) fn reader_of(
    ctx: &rmcp::service::RequestContext<rmcp::RoleServer>,
    declared: Option<&str>,
    paths: &Paths,
) -> crate::store::audience::Reader {
    caller_of(ctx, declared, paths).reader()
}

pub(super) fn pen_name(
    ctx: &rmcp::service::RequestContext<rmcp::RoleServer>,
    declared: Option<&str>,
    paths: &Paths,
) -> std::result::Result<crate::names::Pen, String> {
    caller_of(ctx, declared, paths)
        .pen_or(
            "refused: a write requires a proven identity — send `X-Stet-From` and `X-Stet-Auth` (reads need neither). `whoami` reports what this connection is.",
        )
        .cloned()
        .map_err(|r| r.to_string())
}

pub(super) fn proof_of(
    ctx: &rmcp::service::RequestContext<rmcp::RoleServer>,
) -> std::result::Result<String, String> {
    match ctx.extensions.get::<axum::http::request::Parts>() {
        Some(parts) => crate::identity::proof(&parts.headers)
            .map(str::to_string)
            .ok_or_else(|| {
                "refused: confirming a rotation needs the pending secret in `X-Stet-Auth`".into()
            }),
        None => {
            Err("refused: confirming a rotation needs the pending secret in `X-Stet-Auth`".into())
        }
    }
}
