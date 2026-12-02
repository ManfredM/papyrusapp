//! Windows folder chooser and reveal (REQ-PAP-254 / DET-PAP-238, issue #1159).
//!
//! The chooser is `IFileOpenDialog` picking folders, on its own COM apartment
//! thread, owned by the Papyrus window the host names in `PAPYRUS_HOST_WINDOW`.
//! Cancelling returns `None`; an item without a file-system path is refused.
//! Reveal opens Explorer at the item with `SHOpenFolderAndSelectItems`.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, ILFree, SHOpenFolderAndSelectItems, SHParseDisplayName,
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

/// What a chooser is for; it names the dialog and decides whether several
/// folders may be picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    ChatSources,
    ReplaceFolder,
    Downloads,
    Plugin,
}

impl Purpose {
    fn title(self) -> &'static str {
        match self {
            Purpose::ChatSources => "Choose folders for this chat",
            Purpose::ReplaceFolder => "Choose the folder",
            Purpose::Downloads => "Choose where to save",
            Purpose::Plugin => "Choose the plugin folder",
        }
    }
}

/// The window the host passed, if it is still a window.
pub(crate) fn host_window() -> Option<HWND> {
    let value = std::env::var("PAPYRUS_HOST_WINDOW").ok()?;
    let raw = value.trim().parse::<usize>().ok()?;
    let window = HWND(raw as *mut std::ffi::c_void);
    // SAFETY: IsWindow accepts any value and only reports whether it names a window.
    unsafe { IsWindow(Some(window)) }
        .as_bool()
        .then_some(window)
}

/// Show the chooser and wait. `Ok(None)` means the author cancelled.
pub(crate) fn choose(purpose: Purpose) -> Result<Option<Vec<PathBuf>>, String> {
    let owner = host_window().map(|window| window.0 as usize);
    std::thread::Builder::new()
        .name("papyrus-folder-chooser".into())
        .spawn(move || show(purpose, owner.map(|raw| HWND(raw as *mut std::ffi::c_void))))
        .map_err(|error| format!("cannot open the folder chooser: {error}"))?
        .join()
        .map_err(|_| "the folder chooser stopped unexpectedly".to_string())?
}

fn show(purpose: Purpose, owner: Option<HWND>) -> Result<Option<Vec<PathBuf>>, String> {
    // SAFETY: this thread is new and owns its apartment until CoUninitialize.
    let initialised =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    if initialised.is_err() {
        return Err(format!(
            "cannot open the folder chooser: {}",
            initialised.message()
        ));
    }
    let result = (|| {
        // SAFETY: COM is initialised on this thread.
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }
                .map_err(|error| format!("cannot open the folder chooser: {}", error.message()))?;
        // SAFETY: `dialog` is a live COM object for every call below.
        unsafe {
            let mut options = dialog.GetOptions().map_err(|error| error.message())?;
            options |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
            if purpose == Purpose::ChatSources {
                options |= FOS_ALLOWMULTISELECT;
            }
            dialog
                .SetOptions(options)
                .map_err(|error| error.message())?;
            dialog
                .SetTitle(&HSTRING::from(purpose.title()))
                .map_err(|error| error.message())?;
            if let Err(error) = dialog.Show(owner) {
                if error.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(format!("the folder chooser failed: {}", error.message()));
            }
            let items = dialog.GetResults().map_err(|error| error.message())?;
            let count = items.GetCount().map_err(|error| error.message())?;
            let mut chosen = Vec::with_capacity(count as usize);
            for index in 0..count {
                let item = items.GetItemAt(index).map_err(|error| error.message())?;
                let name = item
                    .GetDisplayName(SIGDN_FILESYSPATH)
                    .map_err(|_| "the chosen item is not a folder on this computer".to_string())?;
                let text = name.to_string();
                CoTaskMemFree(Some(name.0 as *const std::ffi::c_void));
                let path = PathBuf::from(
                    text.map_err(|_| "the chosen folder's name cannot be read".to_string())?,
                );
                if !path.is_absolute() {
                    return Err("the chosen item is not a folder on this computer".into());
                }
                chosen.push(path);
            }
            Ok(Some(chosen))
        }
    })();
    // SAFETY: balanced with the successful CoInitializeEx above.
    unsafe { CoUninitialize() };
    result
}

/// Open Explorer with `path` selected.
pub(crate) fn reveal(path: &Path) -> Result<(), String> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    std::thread::Builder::new()
        .name("papyrus-reveal".into())
        .spawn(move || {
            // SAFETY: this thread is new and owns its apartment until CoUninitialize.
            let initialised =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if initialised.is_err() {
                return Err(format!(
                    "Explorer could not show the folder: {}",
                    initialised.message()
                ));
            }
            let mut list = std::ptr::null_mut();
            // SAFETY: `wide` is NUL-terminated; the item list is freed with ILFree.
            let result = unsafe {
                SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut list, 0, None)
                    .and_then(|()| {
                        let shown = SHOpenFolderAndSelectItems(list, None, 0);
                        ILFree(Some(list));
                        shown
                    })
                    .map_err(|error| {
                        format!("Explorer could not show the folder: {}", error.message())
                    })
            };
            // SAFETY: balanced with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
            result
        })
        .map_err(|error| format!("Explorer could not show the folder: {error}"))?
        .join()
        .map_err(|_| "Explorer could not show the folder".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
        WM_CLOSE,
    };

    unsafe extern "system" fn find_dialog(window: HWND, found: LPARAM) -> BOOL {
        let mut process = 0;
        // SAFETY: `window` came from EnumWindows.
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        // SAFETY: plain query.
        if process != unsafe { GetCurrentProcessId() }
            || !unsafe { IsWindowVisible(window) }.as_bool()
        {
            return true.into();
        }
        let mut class = [0u16; 64];
        // SAFETY: the buffer is 64 units long.
        let length = unsafe { GetClassNameW(window, &mut class) } as usize;
        if String::from_utf16_lossy(&class[..length]) == "#32770" {
            // SAFETY: `found` points at the caller's Option<HWND>.
            unsafe { *(found.0 as *mut Option<isize>) = Some(window.0 as isize) };
            return false.into();
        }
        true.into()
    }

    /// UT-PAP-375 (traces to DET-PAP-238, REQ-PAP-254; issue #1159)
    #[test]
    fn ut_pap_375_cancelling_the_real_chooser_chooses_nothing() {
        // CONFORMANCE: REQ-PAP-254 / UT-PAP-375
        // COUNTEREXAMPLE: cancelling the folder chooser attaches the previously chosen folder.
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || sender.send(choose(Purpose::ChatSources)).unwrap());
        let deadline = Instant::now() + Duration::from_secs(60);
        let dialog = loop {
            let mut found: Option<isize> = None;
            // SAFETY: the callback writes only `found`, which outlives the call.
            let _ =
                unsafe { EnumWindows(Some(find_dialog), LPARAM(&mut found as *mut _ as isize)) };
            if let Some(window) = found {
                break window;
            }
            if let Ok(answer) = receiver.try_recv() {
                panic!("the chooser returned without being shown: {answer:?}");
            }
            assert!(
                Instant::now() < deadline,
                "the folder chooser never appeared"
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        // SAFETY: the dialog belongs to this process.
        unsafe { PostMessageW(Some(HWND(dialog as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) }
            .unwrap();
        let answer = receiver
            .recv_timeout(Duration::from_secs(30))
            .expect("the chooser closed");
        assert_eq!(answer, Ok(None), "cancelling chooses nothing");
    }

    #[test]
    fn ut_pap_375_a_missing_item_keeps_its_plain_fact() {
        let missing = std::env::temp_dir()
            .join("papyrus-ut-pap-375-missing")
            .join("nothing-here");
        let error = reveal(&missing).expect_err("a missing item cannot be revealed");
        assert!(
            error.starts_with("Explorer could not show the folder"),
            "{error}"
        );
        assert!(!error.contains("Finder"), "{error}");
    }

    #[test]
    fn ut_pap_375_only_a_live_window_owns_the_chooser() {
        std::env::set_var("PAPYRUS_HOST_WINDOW", "1");
        assert_eq!(host_window(), None, "a stale handle is not used");
        std::env::set_var("PAPYRUS_HOST_WINDOW", "not a window");
        assert_eq!(host_window(), None);
        std::env::remove_var("PAPYRUS_HOST_WINDOW");
        assert_eq!(host_window(), None);
    }
}
