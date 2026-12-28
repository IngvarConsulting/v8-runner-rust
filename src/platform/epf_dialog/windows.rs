use super::{classify, Block, Observer};
use ::windows::Win32::{
    System::{
        Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        },
        Variant::VARIANT,
    },
    UI::Accessibility::{
        CUIAutomation, IUIAutomation, TreeScope_Children, TreeScope_Descendants,
        UIA_ClassNamePropertyId, UIA_NamePropertyId, UIA_ProcessIdPropertyId,
    },
};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::Duration,
};

pub(super) fn observe(observer: Observer, pid: u32, stop: Receiver<()>) -> Option<Block> {
    // SAFETY: dedicated MTA thread. All COM references die before CoUninitialize.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let result = watch(&observer, pid as i32, stop);
        CoUninitialize();
        result
    }
}
fn watch(observer: &Observer, pid: i32, stop: Receiver<()>) -> Option<Block> {
    // SAFETY: called only after COM initialization on this thread. Only read UIA properties.
    unsafe {
        let ui: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let own = ui
            .CreatePropertyCondition(UIA_ProcessIdPropertyId, &VARIANT::from(pid))
            .ok()?;
        let desktop = ui.GetRootElement().ok()?;
        let dialog = ui
            .CreatePropertyCondition(
                UIA_ClassNamePropertyId,
                &VARIANT::from("V8TopLevelFrameSDIsec"),
            )
            .ok()?;
        let own_dialog = ui.CreateAndCondition(&own, &dialog).ok()?;
        let cache = ui.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_NamePropertyId).ok()?;
        while matches!(
            stop.recv_timeout(Duration::from_millis(400)),
            Err(RecvTimeoutError::Timeout)
        ) {
            let Ok(roots) = desktop.FindAll(TreeScope_Children, &own) else {
                continue;
            };
            for i in 0..roots.Length().unwrap_or(0) {
                let Ok(root) = roots.GetElement(i) else {
                    continue;
                };
                let Ok(modal) = root.FindFirst(TreeScope_Children, &own_dialog) else {
                    continue;
                };
                if modal
                    .CurrentName()
                    .ok()
                    .is_none_or(|s| s.to_string() != "1С:Предприятие")
                {
                    continue;
                }
                let Ok(nodes) = modal.FindAllBuildCache(TreeScope_Descendants, &own, &cache) else {
                    continue;
                };
                let names: Vec<_> = (0..nodes.Length().unwrap_or(0).min(64))
                    .filter_map(|j| {
                        let node = nodes.GetElement(j).ok()?;
                        node.CachedName().ok().map(|name| name.to_string())
                    })
                    .collect();
                if let Some(block) = classify(&names, &observer.path, || {
                    observer.journal.as_ref()?.evidence(&observer.path)
                }) {
                    return Some(block);
                }
            }
        }
    }
    None
}
