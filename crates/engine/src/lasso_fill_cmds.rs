//! The lasso fill command: a freehand loop filled with the brush's colour or material in one undo step

use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad};
use crate::tool_cmds::{points_param, viewport_of};
use crate::{Result, Session, cmd};

const CMD: &str = "tool.lassoFill";

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "tool.lassoFill",
        "Lasso fill",
        ["Tools"],
        None,
        "{points?: [[x,y],...] viewport pixels on the visible surface | uvPoints?: [[u,v],...] texture coordinates of the 2D view, viewport?: [w,h]} — fills the inside of the loop (closed back to its first point, at least three points) with the current brush's colour or material on the selected layer or mask, antialiased and respecting masks and selection, as one undo step; the selected tool stays as it is; unavailable during a brush stroke or while editing the Quick Mask",
        always,
        lasso_fill
    )]
}

fn lasso_fill(s: &mut Session, p: &Value) -> Result<Value> {
    let viewport = viewport_of(s, p);
    let (points, uv) = match (points_param(CMD, p, "points")?, points_param(CMD, p, "uvPoints")?) {
        (Some(pixels), _) => (pixels, false),
        (None, Some(uvs)) => (uvs, true),
        (None, None) => return Err(bad(CMD, "needs `points` (viewport pixels) or `uvPoints` (texture coordinates)")),
    };

    let filled_tiles = s.lasso_fill_loop(points, uv, viewport)?;
    Ok(json!({ "filledTiles": filled_tiles }))
}
