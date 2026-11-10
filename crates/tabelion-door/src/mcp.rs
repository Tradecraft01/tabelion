//! MCP adapter (rmcp, the official Rust SDK): one [`DoorServer`] per connected client, carrying
//! that client's [`Identity`]. Tools are listed from `docs/door/tools.v1.json`.

use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, ServiceExt};
use tabelion_core::{KeyStore, Store};

use crate::config::Identity;
use crate::door::{Door, ToolResponse};
use crate::schema::NAMESPACE;

const INSTRUCTIONS: &str = "Tabelion is the door to the user's context and the record of what \
agents do with it. Everything is default-deny: call request_grant to ask for access to labels, \
directly when a call is refused (the owner decides on their device). Every call, including refused ones, is written to the user's signed ledger.";

/// MCP server for one client.
pub struct DoorServer<S: Store + KeyStore> {
    door: Arc<Door<S>>,
    identity: Identity,
    session: Option<uuid::Uuid>,
}

impl<S: Store + KeyStore> DoorServer<S> {
    /// Serve `door` to a client identified as `identity`.
    pub fn new(door: Arc<Door<S>>, identity: Identity) -> Self {
        Self {
            door,
            identity,
            session: None,
        }
    }

    /// Serve one daemon connection, identified by `session` (ADR-0012).
    pub fn with_session(door: Arc<Door<S>>, identity: Identity, session: uuid::Uuid) -> Self {
        Self {
            door,
            identity,
            session: Some(session),
        }
    }
}

/// Convert a door response to an MCP tool result (structured + text for older clients).
pub fn to_mcp_result(r: ToolResponse) -> CallToolResult {
    let text = ContentBlock::text(r.body.to_string());
    let mut out = if r.is_error {
        CallToolResult::error(vec![text])
    } else {
        CallToolResult::success(vec![text])
    };
    out.structured_content = Some(r.body);
    out
}

impl<S> ServerHandler for DoorServer<S>
where
    S: Store + KeyStore + Clone + Send + Sync + 'static,
{
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(NAMESPACE, env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(
            self.door.tools().iter().map(|t| t.to_mcp()).collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let r = self
            .door
            .call_session(
                &self.identity,
                self.session,
                &request.name,
                request.arguments,
            )
            .await;
        Ok(to_mcp_result(r).into())
    }
}

/// Serve over stdio until the client disconnects, then flush the ledger.
pub async fn serve_stdio<S>(door: Arc<Door<S>>, identity: Identity) -> Result<(), crate::DoorError>
where
    S: Store + KeyStore + Clone + Send + Sync + 'static,
{
    let running = DoorServer::new(Arc::clone(&door), identity)
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| crate::DoorError::Config(format!("mcp init: {e}")))?;
    let _ = running.waiting().await;
    door.flush().await?;
    Ok(())
}
