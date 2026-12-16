//! Reserved v2 slot: Agent Client Protocol (JSON-RPC 2.0 over stdio, e.g. `agy acp` or
//! `claude-code-acp`) driving the shared `ToolExecutor` exposed as a local MCP server.
//! Not implemented in the MVP; selecting `brain.provider = "acp"` fails with a clear error.

use super::{BrainProvider, CoordSpace, StepContext, StepOutput};
use anyhow::{Result, bail};

pub struct AcpProvider;

impl BrainProvider for AcpProvider {
    fn coord_space(&self) -> CoordSpace {
        CoordSpace::ImagePixels
    }

    async fn step(&self, _: &StepContext, _: &mut (dyn FnMut(String) + Send)) -> Result<StepOutput> {
        bail!("brain.provider = \"acp\" is reserved for v2; use \"openai_compat\"")
    }
}
