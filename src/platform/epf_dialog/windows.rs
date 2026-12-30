use super::{classify, Block, Control, Kind, Observer};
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
        UIA_ButtonControlTypeId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
        UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_NamePropertyId,
        UIA_ProcessIdPropertyId, UIA_TextControlTypeId, UIA_WindowControlTypeId,
    },
};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::Duration,
};

pub(super) fn observe(
    observer: &Observer,
    pid: u32,
    stop: &Receiver<()>,
) -> Option<(std::time::Instant, Block)> {
    // SAFETY: dedicated MTA thread. All COM references die before CoUninitialize.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let result = watch(observer, pid as i32, stop);
        CoUninitialize();
        result
    }
}
fn watch(
    observer: &Observer,
    pid: i32,
    stop: &Receiver<()>,
) -> Option<(std::time::Instant, Block)> {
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
        for property in [
            UIA_NamePropertyId,
            UIA_ProcessIdPropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsOffscreenPropertyId,
        ] {
            cache.AddProperty(property).ok()?;
        }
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
                let snapshot = || {
                    if modal.CurrentProcessId().ok()? != pid
                        || modal.CurrentControlType().ok()? != UIA_WindowControlTypeId
                        || modal.CurrentName().ok()? != "1С:Предприятие"
                        || !modal.CurrentIsEnabled().ok()?.as_bool()
                        || modal.CurrentIsOffscreen().ok()?.as_bool()
                    {
                        return None;
                    }
                    let nodes = modal
                        .FindAllBuildCache(TreeScope_Descendants, &own, &cache)
                        .ok()?;
                    let count = nodes.Length().ok()?;
                    if !(1..=64).contains(&count) {
                        return None;
                    }
                    let mut controls = Vec::new();
                    for j in 0..count {
                        let node = nodes.GetElement(j).ok()?;
                        let ty = node.CachedControlType().ok()?;
                        let kind = if ty == UIA_ButtonControlTypeId {
                            Kind::Button
                        } else if ty == UIA_TextControlTypeId {
                            Kind::Text
                        } else {
                            continue;
                        };
                        controls.push(Control {
                            pid: node.CachedProcessId().ok()?,
                            kind,
                            name: node.CachedName().ok()?.to_string(),
                            enabled: node.CachedIsEnabled().ok()?.as_bool(),
                            visible: !node.CachedIsOffscreen().ok()?.as_bool(),
                        });
                    }
                    classify(&controls, pid, &observer.path)
                };
                let Some(first) = snapshot() else { continue };
                if !matches!(
                    stop.recv_timeout(Duration::from_millis(80)),
                    Err(RecvTimeoutError::Timeout)
                ) {
                    return None;
                }
                let Ok(current) = root.FindFirst(TreeScope_Children, &own_dialog) else {
                    continue;
                };
                let checked = std::time::Instant::now();
                if ui
                    .CompareElements(&modal, &current)
                    .is_ok_and(|same| same.as_bool())
                    && snapshot() == Some(first)
                {
                    return Some((checked, first));
                }
            }
        }
    }
    None
}
