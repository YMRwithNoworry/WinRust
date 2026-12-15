//! topbar: lang (split out of main.rs; shares its items through `super::*`).
use super::*;

/// Next keyboard layout for the app window. The request goes to the focused control and its top-level window;
/// timer 7 checks it took and then activates the layout through the target thread's attached input queue.
/// The installed keyboard layouts and the one the app in front uses.
pub(crate) unsafe fn layouts() -> (Vec<HKL>, HKL) {
    let mut l: [HKL; 32] = [null_mut(); 32];
    let n = GetKeyboardLayoutList(32, l.as_mut_ptr()).clamp(0, 32) as usize;
    (l[..n].to_vec(), GetKeyboardLayout(GetWindowThreadProcessId(app_window(), null_mut())))
}

/// How an HKL points at a KLID: a direct 16-bit id (`%08X`), or a `Layout Id` to look up under Keyboard Layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KlidHint {
    Direct(u16),
    LayoutId(u16),
}

/// The KLID lookup key for an HKL's low 32 bits (no registry, no activation).
pub(crate) fn klid_hint(hkl: u32) -> KlidHint {
    let device = ((hkl >> 16) & 0xffff) as u16;
    let lang = (hkl & 0xffff) as u16;
    if device & 0xf000 == 0xf000 {
        KlidHint::LayoutId(device & 0x0fff)
    } else if device != 0 {
        KlidHint::Direct(device)
    } else {
        KlidHint::Direct(lang)
    }
}

fn klid_path(klid: &str) -> String {
    format!(r"HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{klid}")
}

/// KLID whose `Layout Id` matches `layout_id` (the 0xFxxx HKL form).
fn klid_by_layout_id(layout_id: u16) -> Option<String> {
    use windows_sys::Win32::System::Registry::*;
    unsafe {
        let mut k = null_mut();
        let path = wide(r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts");
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut k) != 0 {
            return None;
        }
        let mut name = [0u16; 256];
        let mut i = 0u32;
        let found = loop {
            let mut nl = name.len() as u32;
            if RegEnumKeyExW(k, i, name.as_mut_ptr(), &mut nl, null_mut(), null_mut(), null_mut(), null_mut()) != 0 {
                break None;
            }
            let sub = String::from_utf16_lossy(&name[..nl as usize]);
            let lid = winrust_common::reg::get_text(&klid_path(&sub), "Layout Id").and_then(|s| u16::from_str_radix(s.trim(), 16).ok());
            if lid == Some(layout_id) {
                break Some(sub.to_ascii_uppercase());
            }
            i += 1;
        };
        RegCloseKey(k);
        found
    }
}

fn klid_of(hkl: u32) -> Option<String> {
    match klid_hint(hkl) {
        KlidHint::Direct(id) => Some(format!("{id:08X}")),
        KlidHint::LayoutId(id) => klid_by_layout_id(id),
    }
}

/// Localized keyboard name: `Layout Display Name` via SHLoadIndirectString, else English `Layout Text`.
fn layout_label(klid: &str) -> Option<String> {
    let path = klid_path(klid);
    if let Some(indirect) = winrust_common::reg::get_text(&path, "Layout Display Name").filter(|s| !s.is_empty()) {
        let mut buf = [0u16; 256];
        let src = wide(&indirect);
        if unsafe { SHLoadIndirectString(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, null()) } >= 0 {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..n]);
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    winrust_common::reg::get_text(&path, "Layout Text").filter(|s| !s.is_empty())
}

/// Short tag for the menu/bar: language abbrev for the default layout, else from the layout DLL
/// (`KBDROPR` → `ROP` for Romanian Programmers; language `ROM` alone was wrong).
pub(crate) fn layout_short(klid: &str, lang_short: &str) -> String {
    let variant = u16::from_str_radix(klid.get(..4).unwrap_or("0"), 16).unwrap_or(0);
    if variant == 0 {
        return lang_short.to_string();
    }
    let file = winrust_common::reg::get_text(&klid_path(klid), "Layout File").unwrap_or_default();
    let stem = file.rsplit(['\\', '/']).next().unwrap_or(&file);
    let stem = stem.strip_suffix(".dll").or_else(|| stem.strip_suffix(".DLL")).unwrap_or(stem);
    let body = stem.strip_prefix("KBD").or_else(|| stem.strip_prefix("kbd")).unwrap_or(stem);
    let tag: String = body.chars().take(3).collect::<String>().to_uppercase();
    if tag.len() >= 2 { tag } else { lang_short.to_string() }
}

fn lang_short_of(lang: u32) -> String {
    let mut b = [0u16; 16];
    let n = unsafe { GetLocaleInfoW(lang, 3, b.as_mut_ptr(), 16) }.max(1) as usize - 1; // LOCALE_SABBREVLANGNAME
    let s = String::from_utf16_lossy(&b[..n]).to_uppercase();
    if s == "ENU" { "ENG".into() } else { s }
}

/// Returns the installed IME's own display name when the active layout is an IME.
fn ime_name(k: HKL) -> Option<String> {
    unsafe {
        if windows_sys::Win32::UI::Input::Ime::ImmIsIME(k) == 0 {
            return None;
        }
        let mut buf = [0u16; 256];
        let n = windows_sys::Win32::UI::Input::Ime::ImmGetDescriptionW(k, buf.as_mut_ptr(), buf.len() as u32) as usize;
        let n = n.min(buf.len());
        let n = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n]))
    }
}

fn guid_key(guid: &windows::core::GUID) -> String {
    let d = guid.data4;
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        guid.data1, guid.data2, guid.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
    )
}

/// The registered resource for the active Text Services Framework input method.
unsafe fn registered_profile_icon(hkl: HKL) -> Option<(String, i32)> {
    use windows::Win32::UI::TextServices::{
        CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfInputProcessorProfileMgr,
        TF_INPUTPROCESSORPROFILE, TF_PROFILETYPE_INPUTPROCESSOR,
    };

    let profiles: ITfInputProcessorProfileMgr =
        CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER).ok()?;
    let mut profile = TF_INPUTPROCESSORPROFILE::default();
    profiles.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut profile).ok()?;
    if profile.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR
        || profile.langid != (hkl as usize as u32 & 0xffff) as u16
    {
        return None;
    }

    let clsid = guid_key(&profile.clsid);
    let profile_id = guid_key(&profile.guidProfile);
    let language = format!("0x{:08X}", profile.langid);
    for root in [
        "HKLM\\SOFTWARE\\Microsoft\\CTF\\TIP",
        "HKCU\\Software\\Microsoft\\CTF\\TIP",
    ] {
        let key = format!("{root}\\{clsid}\\LanguageProfile\\{language}\\{profile_id}");
        if let Some(file) = winrust_common::reg::get_text(&key, "IconFile").filter(|s| !s.is_empty()) {
            let index = winrust_common::reg::get_dword(&key, "IconIndex").unwrap_or(0) as i32;
            return Some((file.trim_matches('"').to_string(), index));
        }
    }
    None
}

unsafe fn extract_input_icon(file: &str, index: i32) -> HICON {
    let mut large = null_mut();
    let mut small = null_mut();
    if ExtractIconExW(wide(file).as_ptr(), index, &mut large, &mut small, 1) == 0 {
        return null_mut();
    }
    if !large.is_null() {
        if !small.is_null() {
            DestroyIcon(small);
        }
        large
    } else {
        small
    }
}

/// Windows has no per-layout icon for a plain keyboard layout, so use its built-in keyboard symbol.
unsafe fn windows_keyboard_icon() -> HICON {
    let mut directory = [0u16; 260];
    let length = GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) as usize;
    if length == 0 || length >= directory.len() {
        return null_mut();
    }
    let mut file = String::from_utf16_lossy(&directory[..length]);
    file.push_str("\\input.dll");
    extract_input_icon(&file, 1)
}

struct InputIconCache {
    checked_at: u64,
    source: Option<(String, i32)>,
    icon: HICON,
}

thread_local! {
    static INPUT_ICON: RefCell<InputIconCache> = const {
        RefCell::new(InputIconCache { checked_at: 0, source: None, icon: null_mut() })
    };
}

unsafe fn input_icon(hkl: HKL) -> HICON {
    INPUT_ICON.with_borrow_mut(|cache| {
        let now = GetTickCount64();
        if now.wrapping_sub(cache.checked_at) < 250 && !cache.icon.is_null() {
            return cache.icon;
        }

        let source = registered_profile_icon(hkl);
        if source != cache.source || cache.icon.is_null() {
            let icon = source
                .as_ref()
                .map(|(file, index)| extract_input_icon(file, *index))
                .filter(|icon| !icon.is_null())
                .unwrap_or_else(|| windows_keyboard_icon());
            if !cache.icon.is_null() {
                DestroyIcon(cache.icon);
            }
            cache.source = source;
            cache.icon = icon;
        }
        cache.checked_at = now;
        cache.icon
    })
}

/// The taskbar icon follows the input method used by the foreground application's thread.
pub(crate) unsafe fn lang_icon() -> HICON {
    let tid = GetWindowThreadProcessId(app_window(), null_mut());
    input_icon(GetKeyboardLayout(tid))
}
/// Keyboard layout name and its short tag ("ROP", "ITA", …).
pub(crate) unsafe fn layout_names(k: HKL) -> (String, String) {
    let bits = k as usize as u32;
    let lang = bits & 0xffff;
    let lang_short = lang_short_of(lang);
    let get_lang_name = || {
        let mut b = [0u16; 96];
        let n = GetLocaleInfoW(lang, 2, b.as_mut_ptr(), 96).max(1) as usize - 1; // LOCALE_SLOCALIZEDDISPLAYNAME
        String::from_utf16_lossy(&b[..n])
    };
    match klid_of(bits) {
        Some(id) => {
            let name = ime_name(k).or_else(|| layout_label(&id)).unwrap_or_else(get_lang_name);
            let short = layout_short(&id, &lang_short);
            (name, short)
        }
        None => (ime_name(k).unwrap_or_else(get_lang_name), lang_short),
    }
}

/// The input language picker above the language button.
pub(crate) unsafe fn lang_menu(bar: HWND) {
    let (list, cur) = layouts();
    let mut items: Vec<fly::MItem> = list.iter().map(|&k| {
        let (name, short) = layout_names(k);
        fly::MItem::new(name).on(k == cur).hint(short)
    }).collect();
    items.push(fly::MItem::new(t!("Параметры клавиатуры", "Keyboard settings", ja: "キーボード設定", pt: "Configurações do teclado", zh: "键盘设置")).sep());
    let head = (null_mut(), "\u{E775}", t!("Язык ввода", "Input language", ja: "入力言語", pt: "Idioma de entrada", zh: "输入语言").to_string(), t!("Win+Пробел — следующий", "Win+Space — next one", ja: "Win+Space — 次の言語", pt: "Win+Espaço — o próximo", zh: "Win+Space — 下一个").to_string());
    fly::menu(tip_cx(&bar_layout(bar), LANG), Some(head), items, move |i| match list.get(i) {
        Some(&k) => set_lang(bar, k),
        None if winrust_common::settings::explorer_shell() => open(&wide("ms-settings:keyboard-advanced")),
        // without Explorer the page needs the shell borrowed and could open a file window instead (#328): the classic
        // input languages dialog needs no shell
        None => { let _ = Command::new("rundll32.exe").args(["shell32.dll,Control_RunDLL", "input.dll,,{C07337D3-DB2C-4D0B-9A93-B722A6C106E2}"]).spawn(); }
    });
}

/// The window in front is one of the bar's own (Start, a flyout).
pub(crate) unsafe fn own_foreground() -> bool {
    let mut pid = 0u32;
    GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
    pid == std::process::id()
}

/// The next layout (or the previous one with `back`, Win+Shift+Space) for the app in front.
pub(crate) unsafe fn next_lang(bar: HWND, back: bool) {
    let own = own_foreground(); // our Start in front: switch this thread (app_window() is the app behind it)
    let (l, cur) = if own { (layouts().0, GetKeyboardLayout(0)) } else { layouts() };
    if l.len() < 2 {
        return; // one layout: nothing to switch to
    }
    let i = l.iter().position(|&k| k == cur);
    let n = l.len();
    let next = l[match (i, back) { (Some(i), false) => (i + 1) % n, (Some(i), true) => (i + n - 1) % n, (None, _) => 0 }];
    if own {
        ActivateKeyboardLayout(next, 0);
        InvalidateRect(bar, null(), 0);
    } else {
        set_lang(bar, next);
    }
}

/// Activates a layout for another GUI thread when its window does not process WM_INPUTLANGCHANGEREQUEST itself.
/// AttachThreadInput temporarily shares the input queue, which also covers console and borderless full-screen windows.
pub(crate) unsafe fn activate_thread_layout(tid: u32, next: HKL) -> bool {
    let current = windows_sys::Win32::System::Threading::GetCurrentThreadId();
    if tid == 0 {
        return false;
    }
    if tid == current {
        return !ActivateKeyboardLayout(next, 0).is_null();
    }
    if windows_sys::Win32::System::Threading::AttachThreadInput(current, tid, 1) == 0 {
        return false;
    }
    let ok = !ActivateKeyboardLayout(next, 0).is_null();
    windows_sys::Win32::System::Threading::AttachThreadInput(current, tid, 0);
    ok
}

/// Asks the app in front to switch to layout `next` (the bar's own thread cannot change another app's language).
pub(crate) unsafe fn set_lang(bar: HWND, next: HKL) {
    let w = app_window();
    if w.is_null() {
        return;
    }
    let tid = GetWindowThreadProcessId(w, null_mut());
    if tid == 0 {
        return;
    }
    let cur = GetKeyboardLayout(tid);
    let mut gi: GUITHREADINFO = zeroed();
    gi.cbSize = size_of::<GUITHREADINFO>() as u32;
    let target = if GetGUIThreadInfo(tid, &mut gi) != 0 && !gi.hwndFocus.is_null() { gi.hwndFocus } else { w };
    PostMessageW(target, WM_INPUTLANGCHANGEREQUEST, 0, next as isize);
    if target != w {
        PostMessageW(w, WM_INPUTLANGCHANGEREQUEST, 0, next as isize);
    }
    LANG_TRY.set((tid, cur as usize, next as usize));
    SetTimer(bar, 7, 250, None);
}

pub(crate) unsafe fn lang_name() -> String {
    let tid = GetWindowThreadProcessId(app_window(), null_mut());
    layout_names(GetKeyboardLayout(tid)).1
}

thread_local! {
    pub(crate) static SIG: Cell<(u64, u32)> = const { Cell::new((0, 0)) }; // (hash of the last painted state, ticks since the last repaint)
}

#[cfg(test)]
mod tests {
    use super::{KlidHint, klid_hint, layout_short};

    #[test]
    fn klid_hint_uses_layout_half_not_only_language() {
        assert_eq!(klid_hint(0x0409_0409), KlidHint::Direct(0x0409));
        assert_eq!(klid_hint(0x0000_0410), KlidHint::Direct(0x0410));
        // US-International style: device id in the high word carries a Layout Id
        assert_eq!(klid_hint(0xf001_0409), KlidHint::LayoutId(0x0001));
        assert_eq!(klid_hint(0xf00a_0410), KlidHint::LayoutId(0x000a));
        // substituted layout id in HIWORD (e.g. another keyboard under Italian)
        assert_eq!(klid_hint(0x0418_0410), KlidHint::Direct(0x0418));
    }

    #[test]
    fn layout_short_uses_rop_for_romanian_programmers() {
        // primary layout keeps the language tag; variant layouts use the KBD* DLL stem (KBDROPR → ROP)
        assert_eq!(layout_short("00000418", "ROM"), "ROM");
        assert_eq!(layout_short("00020418", "ROM"), "ROP");
        assert_eq!(layout_short("00010418", "ROM"), "ROS");
        assert_eq!(layout_short("00000410", "ITA"), "ITA");
    }
}
