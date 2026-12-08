// Write the MCP server source embedded in the Veilo Browser executable into a
// user-chosen folder. The app does not run or manage this Node process; the
// user installs dependencies and registers it with an MCP client.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// MCP source files compiled into the Veilo Browser executable.
const EMBEDDED_MCP_FILES: &[(&str, &str)] = &[
    ("index.js", include_str!("../../mcp/index.js")),
    ("package.json", include_str!("../../mcp/package.json")),
    ("README.md", include_str!("../../mcp/README.md")),
];

fn write_embedded_mcp(dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest).context("create MCP destination")?;
    for (name, contents) in EMBEDDED_MCP_FILES {
        std::fs::write(dest.join(name), contents)
            .with_context(|| format!("write embedded MCP file {name}"))?;
    }
    Ok(())
}

/// Download the MCP server into `<dir>/mcp` and return that path.
pub async fn download_mcp(dir: &Path) -> Result<PathBuf> {
    let dest = dir.join("mcp");
    write_embedded_mcp(&dest)?;
    Ok(dest)
}
