//! Active window metadata + optional `IUIAutomation` element tree.

use anyhow::Result;

/// Desktop px → the coordinates the model clicks in.
pub type PointMap<'a> = dyn Fn(i32, i32) -> (i32, i32) + 'a;

/// Text outline of the foreground window's UI Automation tree
/// (`ControlType "Name" [x,y,w,h]` per line, indented by depth), or `None` where unsupported.
/// `map` converts desktop px into the coordinates the model clicks in.
pub fn snapshot(map: &PointMap<'_>) -> Result<Option<String>> {
    #[cfg(windows)]
    return win::snapshot(map).map(Some);
    #[cfg(not(windows))]
    {
        let _ = map;
        Ok(None)
    }
}

#[cfg(windows)]
mod win {
    use super::PointMap;
    use anyhow::{Context, Result};
    use std::fmt::Write;
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTreeWalker,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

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

    pub fn snapshot(map: &PointMap<'_>) -> Result<String> {
        // S_FALSE (already MTA) and RPC_E_CHANGED_MODE (caller is STA) both leave COM usable.
        // Never uninitialized: callers reuse this thread and init is refcounted.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr != RPC_E_CHANGED_MODE {
            hr.ok().context("CoInitializeEx")?;
        }
        let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .context("creating CUIAutomation")?;
        let root = unsafe { uia.ElementFromHandle(GetForegroundWindow()) }.context("no foreground window")?;
        let walker = unsafe { uia.ControlViewWalker() }.context("ControlViewWalker")?;
        let (mut out, mut nodes) = (String::new(), 0);
        walk(&walker, &root, 0, map, &mut out, &mut nodes);
        Ok(out)
    }

    fn walk(
        walker: &IUIAutomationTreeWalker,
        el: &IUIAutomationElement,
        depth: usize,
        map: &PointMap<'_>,
        out: &mut String,
        nodes: &mut usize,
    ) {
        if *nodes >= MAX_NODES || unsafe { el.CurrentIsOffscreen() }.is_ok_and(|b| b.as_bool()) {
            return;
        }
        *nodes += 1;
        let id = unsafe { el.CurrentControlType() }.map_or(0, |t| t.0);
        let kind = id
            .checked_sub(50000)
            .and_then(|i| CONTROL_TYPES.get(usize::try_from(i).ok()?))
            .map_or_else(|| format!("Control{id}"), |s| s.to_string());
        let name = unsafe { el.CurrentName() }.map(|n| n.to_string()).unwrap_or_default();
        let r = unsafe { el.CurrentBoundingRectangle() }.unwrap_or_default();
        let ((x, y), (right, bottom)) = (map(r.left, r.top), map(r.right, r.bottom));
        let (w, h) = (right - x, bottom - y);
        // `{:?}` quotes the name and escapes newlines so each element stays on one line.
        let _ = writeln!(out, "{:indent$}{kind} {name:?} [{x},{y},{w},{h}]", "", indent = depth * 2);
        if depth == MAX_DEPTH {
            return;
        }
        // Err here means "no more children/siblings" (windows-rs maps a null out-pointer to Err).
        let mut child = unsafe { walker.GetFirstChildElement(el) }.ok();
        while let Some(c) = child {
            if *nodes >= MAX_NODES {
                break;
            }
            walk(walker, &c, depth + 1, map, out, nodes);
            child = unsafe { walker.GetNextSiblingElement(&c) }.ok();
        }
    }
}
