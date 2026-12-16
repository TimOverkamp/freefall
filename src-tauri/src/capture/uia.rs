//! Active window metadata + optional `IUIAutomation` element tree.

use anyhow::Result;
use std::fmt::Write;

/// Desktop px → the coordinates the model clicks in.
pub type PointMap<'a> = dyn Fn(i32, i32) -> (i32, i32) + 'a;

/// One UI Automation element of the foreground window, bounds in physical desktop px.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub depth: usize,
    pub kind: String,
    pub name: String,
    /// x, y, w, h
    pub rect: [i32; 4],
}

/// The foreground window's UI Automation tree (pre-order), or `None` where unsupported.
pub fn snapshot() -> Result<Option<Vec<Node>>> {
    #[cfg(windows)]
    return win::snapshot().map(Some);
    #[cfg(not(windows))]
    Ok(None)
}

/// Text outline for the model, one element per line indented by depth, with bounds mapped
/// through `map` into the coordinates the model answers in: `ControlType "Name" [x,y,w,h]`,
/// or with `box_2d` the Gemma-native `[ymin,xmin,ymax,xmax]` so it can be copied verbatim.
pub fn outline(nodes: &[Node], map: &PointMap<'_>, box_2d: bool) -> String {
    let mut out = String::new();
    for n in nodes {
        let [x, y, w, h] = n.rect;
        let ((x, y), (right, bottom)) = (map(x, y), map(x + w, y + h));
        let bounds = if box_2d {
            format!("[{y},{x},{bottom},{right}]")
        } else {
            format!("[{x},{y},{},{}]", right - x, bottom - y)
        };
        // `{:?}` quotes the name and escapes newlines so each element stays on one line.
        let _ = writeln!(out, "{:indent$}{} {:?} {bounds}", "", n.kind, n.name, indent = n.depth * 2);
    }
    out
}

/// Controls a click is meant for. Big surfaces (Document, Pane, Window) are left alone.
const CLICKABLE: &[&str] = &[
    "Button",
    "CheckBox",
    "ComboBox",
    "Hyperlink",
    "ListItem",
    "MenuItem",
    "RadioButton",
    "SplitButton",
    "TabItem",
    "TreeItem",
    "DataItem",
    "Edit",
];
/// How far (desktop px) a click may miss a control and still be pulled onto it.
pub const SNAP_PX: i32 = 20;

/// Pulls a click that lands just outside a clickable control onto that control's centre.
/// Clicks that already hit a clickable control, or are far from all of them, stay put.
pub fn snap(nodes: &[Node], x: i32, y: i32) -> Option<(i32, i32)> {
    let clickable = nodes.iter().filter(|n| CLICKABLE.contains(&n.kind.as_str()) && n.rect[2] > 0 && n.rect[3] > 0);
    let gap = |n: &Node| {
        let [rx, ry, w, h] = n.rect;
        let dx = (rx - x).max(x - (rx + w - 1)).max(0);
        let dy = (ry - y).max(y - (ry + h - 1)).max(0);
        dx.max(dy)
    };
    let (best, d) = clickable.map(|n| (n, gap(n))).min_by_key(|&(n, d)| (d, n.rect[2] * n.rect[3]))?;
    (d > 0 && d <= SNAP_PX).then(|| (best.rect[0] + best.rect[2] / 2, best.rect[1] + best.rect[3] / 2))
}

#[cfg(windows)]
mod win {
    use super::Node;
    use anyhow::{Context, Result};
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTreeWalker,
    };

    const MAX_DEPTH: usize = 6;
    const MAX_NODES: usize = 300;

    /// Names for `UIA_*ControlTypeId`, which are contiguous from 50000 (Button) to 50040 (AppBar).
    const CONTROL_TYPES: [&str; 41] = [
        "Button",
        "Calendar",
        "CheckBox",
        "ComboBox",
        "Edit",
        "Hyperlink",
        "Image",
        "ListItem",
        "List",
        "Menu",
        "MenuBar",
        "MenuItem",
        "ProgressBar",
        "RadioButton",
        "ScrollBar",
        "Slider",
        "Spinner",
        "StatusBar",
        "Tab",
        "TabItem",
        "Text",
        "ToolBar",
        "ToolTip",
        "Tree",
        "TreeItem",
        "Custom",
        "Group",
        "Thumb",
        "DataGrid",
        "DataItem",
        "Document",
        "SplitButton",
        "Window",
        "Pane",
        "Header",
        "HeaderItem",
        "Table",
        "TitleBar",
        "Separator",
        "SemanticZoom",
        "AppBar",
    ];

    pub fn snapshot() -> Result<Vec<Node>> {
        // S_FALSE (already MTA) and RPC_E_CHANGED_MODE (caller is STA) both leave COM usable.
        // Never uninitialized: callers reuse this thread and init is refcounted.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr != RPC_E_CHANGED_MODE {
            hr.ok().context("CoInitializeEx")?;
        }
        let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .context("creating CUIAutomation")?;
        // The target app, not Freefall's own Dev window or pill when one of those has focus.
        let hwnd = crate::control::overlay::target_window().context("no app window to inspect")?;
        let root = unsafe { uia.ElementFromHandle(hwnd) }.context("UI Automation root")?;
        let walker = unsafe { uia.ControlViewWalker() }.context("ControlViewWalker")?;
        let mut out = Vec::new();
        walk(&walker, &root, 0, &mut out);
        Ok(out)
    }

    fn walk(walker: &IUIAutomationTreeWalker, el: &IUIAutomationElement, depth: usize, out: &mut Vec<Node>) {
        if out.len() >= MAX_NODES || unsafe { el.CurrentIsOffscreen() }.is_ok_and(|b| b.as_bool()) {
            return;
        }
        let id = unsafe { el.CurrentControlType() }.map_or(0, |t| t.0);
        let kind = id
            .checked_sub(50000)
            .and_then(|i| CONTROL_TYPES.get(usize::try_from(i).ok()?))
            .map_or_else(|| format!("Control{id}"), |s| s.to_string());
        let name = unsafe { el.CurrentName() }.map(|n| n.to_string()).unwrap_or_default();
        let r = unsafe { el.CurrentBoundingRectangle() }.unwrap_or_default();
        out.push(Node { depth, kind, name, rect: [r.left, r.top, r.right - r.left, r.bottom - r.top] });
        if depth == MAX_DEPTH {
            return;
        }
        // Err here means "no more children/siblings" (windows-rs maps a null out-pointer to Err).
        let mut child = unsafe { walker.GetFirstChildElement(el) }.ok();
        while let Some(c) = child {
            if out.len() >= MAX_NODES {
                break;
            }
            walk(walker, &c, depth + 1, out);
            child = unsafe { walker.GetNextSiblingElement(&c) }.ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: &str, rect: [i32; 4]) -> Node {
        Node { depth: 1, kind: kind.into(), name: String::new(), rect }
    }

    #[test]
    fn snaps_near_misses_onto_clickable_controls() {
        let nodes = [node("Pane", [0, 0, 1000, 800]), node("Button", [100, 100, 80, 30])];
        assert_eq!(snap(&nodes, 120, 110), None); // already on the button
        assert_eq!(snap(&nodes, 95, 140), Some((140, 115))); // 5 px left, 11 px below
        assert_eq!(snap(&nodes, 300, 300), None); // nothing close
        assert_eq!(outline(&nodes[1..], &|x, y| (x / 2, y / 2), false), "  Button \"\" [50,50,40,15]\n");
        assert_eq!(outline(&nodes[1..], &|x, y| (x / 2, y / 2), true), "  Button \"\" [50,50,65,90]\n");
    }
}
