use crate::mcp::context::{caller_of, pen_name, proof_of, reader_of};
use crate::mcp::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};

#[tool_router(router = pen_tool_router, vis = "pub(crate)")]
impl MemoryServer {
    #[tool(
        name = "whoami",
        description = "Report the identity this connection writes as: `asserted_by` (the `sender`/author a write is stamped with) and `proven` (true when `X-Stet-From` was matched against `X-Stet-Auth`). `proven: false` with `asserted_by: anonymous` means the connection presents no identity, so every write will be REFUSED (reads need no identity). Use this instead of guessing, and never to test credentials — it does not echo them.",
        annotations(
            title = "Who am I",
            read_only_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn whoami(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<String, String> {
        // Ask exactly what every write asks, or `whoami` answers about a different caller than the
        // one that writes. Over HTTP `declared` is ignored, so this stays anonymous without a proof.
        let caller = caller_of(&ctx, self.declared.as_deref(), &self.paths);
        let body = match caller.denied() {
            None => match caller.proven() {
                Some(name) => serde_json::json!({ "asserted_by": name.as_str(), "proven": true }),
                None => serde_json::json!({
                    "asserted_by": crate::identity::ANONYMOUS,
                    "proven": false
                }),
            },
            Some(crate::identity::Denied::Forged(claimed)) => serde_json::json!({
                "asserted_by": crate::identity::ANONYMOUS,
                "proven": false,
                "claimed": claimed,
                "problem": "the X-Stet-Auth proof is missing or wrong",
            }),
            Some(crate::identity::Denied::Unavailable(why)) => serde_json::json!({
                "asserted_by": crate::identity::ANONYMOUS,
                "proven": false,
                "problem": format!("the credential store is unavailable: {why}"),
            }),
        };
        Ok(json_ok(body))
    }

    #[tool(
        name = "whois",
        description = "Look up one pen and its relationship to the pen asking. Returns `name`, `kind` (`self`/`finger`), `parent`, `created`, `ceased` (the tombstone of a retired pen), `frozen_at`/`frozen_by`, `owns` (how many rows it answers for) and `relation` — a walk in single letters from YOU to it: `ME` for yourself, `P` parent, `PP` grandparent, `C` child, `S` sibling, `PS` uncle, `SC` nephew, `PSC` cousin, with an English word in quotes only where English is exact. `relation: null` means no common root. A name is an address, never a permission; this is what the address is attached to.",
        annotations(
            title = "Who is this pen",
            read_only_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn whois(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<WhoisParams>,
    ) -> std::result::Result<String, String> {
        let viewer = pen_name(&ctx, self.declared.as_deref(), &self.paths).unwrap_or_else(|_| {
            crate::names::Pen::new(crate::identity::ANONYMOUS).expect("anonymous is a valid name")
        });
        let pen = p.pen;
        let lookup = crate::names::Pen::new(&pen).map_err(|e| e.to_string())?;
        let reader = reader_of(&ctx, self.declared.as_deref(), &self.paths);
        let facts = self
            .with_read("whois", reader, move |s| s.whois(&viewer, &lookup))
            .await?;
        Ok(json_ok(
            serde_json::to_value(&facts).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "pen_freeze",
        description = "Freeze a pen: it can no longer write, while its rows still answer every reader they did before. The caller may freeze itself or a descendant. Freezing is distinct from retirement: the credential and the rows remain, an ancestor can unfreeze it, and reads are unaffected. It is a reversible write-block, not containment: the pen itself or an ancestor can unfreeze it.",
        annotations(
            title = "Freeze a pen",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn pen_freeze(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<FreezeParams>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let target = crate::names::Pen::new(&p.pen).map_err(|e| e.to_string())?;
        let frozen = self
            .with_store("pen_freeze", move |s| s.freeze(&caller, &target))
            .await?;
        Ok(json_ok(
            serde_json::to_value(&frozen).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "pen_unfreeze",
        description = "Unfreeze a frozen pen: it may write again. The caller may unfreeze itself or a descendant. Refused for a retired pen, which is terminal.",
        annotations(
            title = "Unfreeze a pen",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn pen_unfreeze(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<FreezeParams>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let target = crate::names::Pen::new(&p.pen).map_err(|e| e.to_string())?;
        let for_store = target.clone();
        self.with_store("pen_unfreeze", move |s| s.unfreeze(&caller, &for_store))
            .await?;
        Ok(json_ok(
            serde_json::json!({ "pen": target, "status": "unfrozen" }),
        ))
    }

    #[tool(
        name = "pen_mint",
        description = "Create a pen under the CALLER. The parent is the pen that calls, never an argument: you may create downward, never sideways and never upward, because parentage is the grant. A hand mints a finger; `estate`'s children come from provisioning, which is a different door. Returns the new pen's name, kind, parent, and its SECRET — shown once, because the store keeps only its hash. Hand the secret to the child; the minter can impersonate the child until it rotates with `pen_rotate`. `kind` is `self` or `finger` and is never inferred from the name. ★ A NAME IS SPENT: a retired pen keeps its row and its name, so minting over a dead name is refused with the retirement time — generate a unique name (e.g. `finger-9f3a1c`).",
        annotations(
            title = "Mint a pen",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn pen_mint(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<MintParams>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let name = crate::names::Pen::new(&p.name).map_err(|e| e.to_string())?;
        let kind = p.kind;
        let minted = self
            .with_store("pen_mint", move |s| s.mint(&caller, &name, &kind))
            .await?;
        tracing::info!(tool = "pen_mint", pen = %minted.name, kind = %minted.kind, parent = %minted.parent, "pen minted");
        Ok(json_ok(
            serde_json::to_value(&minted).map_err(|e| e.to_string())?,
        ))
    }

    #[tool(
        name = "pen_rotate",
        description = "Begin a credential rotation and return the PENDING new secret, once. Omitted `pen` rotates YOURS; naming a pen rotates a DESCENDANT. A pen may rotate itself or a descendant — never a peer and never an ancestor, because authority is granted downward. The previous secret stays valid until the holder of the pending secret calls `pen_confirm`; then it dies on the very next call. Authentication reads the row and caches nothing. Use this after minting (the minter knows the child's secret until the child rotates) and after a leak. There is no read-back verb; a lost secret is recovered by rotating again.",
        annotations(
            title = "Rotate a credential",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn pen_rotate(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
        Parameters(p): Parameters<RotateParams>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let target = match p.pen {
            Some(name) => crate::names::Pen::new(&name).map_err(|e| e.to_string())?,
            None => caller.clone(),
        };
        let for_store = target.clone();
        let secret = self
            .with_store("pen_rotate", move |s| {
                s.rotate_credential(&caller, &for_store)
            })
            .await?;
        tracing::info!(tool = "pen_rotate", pen = %target, "credential rotated pending confirmation");
        Ok(json_ok(
            serde_json::json!({ "pen": target, "secret": secret, "status": "pending" }),
        ))
    }

    #[tool(
        name = "pen_confirm",
        description = "Confirm a pending credential rotation by presenting the NEW secret in `X-Stet-Auth`; the previous secret stops working on the very next call. Idempotent when the presented secret is already the active credential and no rotation is pending.",
        annotations(
            title = "Confirm a credential rotation",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn pen_confirm(
        &self,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> std::result::Result<String, String> {
        let caller = pen_name(&ctx, self.declared.as_deref(), &self.paths)?;
        let proof = proof_of(&ctx)?;
        let for_store = caller.clone();
        let was_pending = self
            .with_store("pen_confirm", move |s| {
                s.confirm_credential(&for_store, &proof)
            })
            .await?;
        tracing::info!(tool = "pen_confirm", pen = %caller, was_pending, "credential rotation confirmed");
        Ok(json_ok(serde_json::json!({
            "pen": caller,
            "status": "confirmed",
            "was_pending": was_pending
        })))
    }
}
