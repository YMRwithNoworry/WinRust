//! topbar: run (split out of main.rs; shares its items through `super::*`).
use super::*;

static TILE_KEY_DOWN: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0); // LWin 1, RWin 2, from every event the hook sees
pub(crate) static MOD_DOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0); // Win, Shift, Ctrl and Alt from hook events
pub(crate) static WIN_TASK_SWITCHING: AtomicBool = AtomicBool::new(false); // Win+Tab owns the switcher until Win is released

const MOD_LWIN: u32 = 1;
const MOD_RWIN: u32 = 2;
const MOD_LSHIFT: u32 = 4;
const MOD_RSHIFT: u32 = 8;
const MOD_LCTRL: u32 = 16;
const MOD_RCTRL: u32 = 32;
const MOD_LALT: u32 = 64;
const MOD_RALT: u32 = 128;

fn modifier_bits(vk: u32) -> u32 {
    match vk as u16 {
        VK_LWIN => MOD_LWIN,
        VK_RWIN => MOD_RWIN,
        0x10 => MOD_LSHIFT | MOD_RSHIFT,
        0xA0 => MOD_LSHIFT,
        0xA1 => MOD_RSHIFT,
        0x11 => MOD_LCTRL | MOD_RCTRL,
        0xA2 => MOD_LCTRL,
        0xA3 => MOD_RCTRL,
        0x12 => MOD_LALT | MOD_RALT,
        0xA4 => MOD_LALT,
        0xA5 => MOD_RALT,
        _ => 0,
    }
}

fn update_modifiers(vk: u32, down: bool) {
    let bits = modifier_bits(vk);
    if bits == 0 {
        return;
    }
    if down {
        MOD_DOWN.fetch_or(bits, Relaxed);
    } else {
        MOD_DOWN.fetch_and(!bits, Relaxed);
    }
}

fn held_modifier(vk: u16) -> bool {
    let m = MOD_DOWN.load(Relaxed);
    match vk {
        VK_LWIN | VK_RWIN => m & (MOD_LWIN | MOD_RWIN) != 0,
        0x10 | 0xA0 | 0xA1 => m & (MOD_LSHIFT | MOD_RSHIFT) != 0,
        0x11 | 0xA2 | 0xA3 => m & (MOD_LCTRL | MOD_RCTRL) != 0,
        0x12 | 0xA4 | 0xA5 => m & (MOD_LALT | MOD_RALT) != 0,
        _ => false,
    }
}

fn win_pressed_alone(modifiers: u32) -> bool {
    modifiers & (MOD_LSHIFT | MOD_RSHIFT | MOD_LCTRL | MOD_RCTRL | MOD_LALT | MOD_RALT) == 0
}

fn is_win_space(vk: u32, modifiers: u32) -> bool {
    vk == VK_SPACE as u32 && modifiers & (MOD_LWIN | MOD_RWIN) != 0
}

/// The Win keys Windows still holds down although their release already went by.
fn stuck_win(seen: u8, system: u8) -> u8 {
    system & !seen
}

/// The Windows "Run" box. `rundll32 shell32.dll,#61` cannot do it: ordinal 61 is RunFileDlg(hwnd, icon, dir, title,
/// prompt, flags) and rundll32 passes other arguments. Its own thread: the box runs a modal loop until closed.
pub(crate) fn run_dialog() {
    std::thread::spawn(|| unsafe {
        let sh = LoadLibraryW(wide("shell32.dll").as_ptr());
        if let Some(f) = GetProcAddress(sh, 61 as *const u8) {
            type RunFileDlg = unsafe extern "system" fn(HWND, HICON, *const u16, *const u16, *const u16, u32);
            std::mem::transmute::<_, RunFileDlg>(f)(null_mut(), null_mut(), null(), null(), null(), 0);
        }
    });
}

/// Win+R and the Start menu's "Run": rs-launcher's own Run mode when it runs (history, folder completion, the WinRust
/// look), else the Windows box.
pub(crate) unsafe fn run_box() {
    let mut h: HWND = null_mut();
    EnumWindows(Some(find_launcher), &mut h as *mut _ as LPARAM);
    if h.is_null() {
        return run_dialog();
    }
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    AllowSetForegroundWindow(pid); // the card must take the keyboard, or the typing goes to the window below
    PostMessageW(h, WM_HOTKEY, 2, 0); // id 2: Run mode (1 is its Alt+Space)
}

/// Win key on its own opens our Start. Runs on its own thread so a busy bar can never stall the system keyboard.
pub(crate) unsafe extern "system" fn kb_hook(n: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if n >= 0 {
        let k = &*(l as *const KBDLLHOOKSTRUCT);
        let down0 = w == WM_KEYDOWN as usize || w == WM_SYSKEYDOWN as usize;
        update_modifiers(k.vkCode, down0);
        // without explorer nobody handles the volume keys, and Surface's power + volume-up arrives as an injected Win+PrtSc
        // (the injected events are skipped below, so these two are taken before that check)
        if !EXPLORER_UP.load(Relaxed) {
            let vol = [(VK_VOLUME_UP, 0), (VK_VOLUME_DOWN, 1), (VK_VOLUME_MUTE, 2)].into_iter().find(|&(vk, _)| k.vkCode == vk as u32);
            if let Some((_, v)) = vol {
                if down0 {
                    PostMessageW(BAR.load(Relaxed) as HWND, VOLKEY, v, 0);
                }
                return 1;
            }
            if k.vkCode == VK_SNAPSHOT as u32 && k.flags & LLKHF_INJECTED != 0 {
                if down0 {
                    PostMessageW(BAR.load(Relaxed) as HWND, SNIP, 1, 0);
                }
                return 1;
            }
        }
        // 0xE8 means "Win was used": reshell swallows Win+E before this hook sees E (#452)
        if k.vkCode == 0xE8 && down0 {
            WIN_ALONE.store(false, Relaxed);
        }
        let win_bit = match k.vkCode as u16 { VK_LWIN => 1, VK_RWIN => 2, _ => 0 };
        if win_bit != 0 {
            if down0 { WIN_DOWN.fetch_or(win_bit, Relaxed) } else { WIN_DOWN.fetch_and(!win_bit, Relaxed) };
        } else if down0 && k.flags & LLKHF_INJECTED == 0 {
            // a lost release leaves Win held: typing G then opened the Game Bar (#308)
            let sys = (GetAsyncKeyState(VK_LWIN as i32) < 0) as u8 | ((GetAsyncKeyState(VK_RWIN as i32) < 0) as u8) << 1;
            let stuck = stuck_win(WIN_DOWN.load(Relaxed), sys);
            for (bit, vk) in [(1, VK_LWIN), (2, VK_RWIN)] {
                if stuck & bit != 0 {
                    win_release(vk);
                }
            }
        }
        if k.flags & LLKHF_INJECTED == 0 {
            // Win+Shift+S is our own region clipper (also under Explorer); without explorer nobody opens the screen
            // capture either: PrtSc (when Windows is set to snip with it; otherwise it copies the screen by itself) does it here
            let held = |vk: u16| held_modifier(vk);
            // Ctrl+Alt+T runs the same tiling action as the bar settings window, once per key press.
            if k.vkCode == b'T' as u32 {
                if !down0 {
                    if TILE_KEY_DOWN.swap(false, Relaxed) { return 1; }
                } else if held(VK_CONTROL) && held(VK_MENU) && !held(VK_SHIFT) && !held(VK_LWIN) && !held(VK_RWIN) {
                    if !TILE_KEY_DOWN.swap(true, Relaxed) {
                        PostMessageW(BAR.load(Relaxed) as HWND, TILE_WINDOWS, 0, 0);
                    }
                    return 1;
                }
            }
            let snip_key = !EXPLORER_UP.load(Relaxed) && k.vkCode == VK_SNAPSHOT as u32;
            let win_shift_s = k.vkCode == b'S' as u32 && down0 && (held(VK_LWIN) || held(VK_RWIN)) && held(VK_SHIFT);
            if snip_key || win_shift_s {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    if win_shift_s {
                        // a key between Win down and up, so Windows does not open its Start menu on the release
                        keybd_event(0xE8, 0, 0, 0);
                        keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    }
                    PostMessageW(BAR.load(Relaxed) as HWND, SNIP, snip_key as usize, 0); // wp 1: PrtSc, 0: Win+Shift+S
                }
                return 1;
            }
            // Win+1..9: the n-th app button of the bar (Windows 11 taskbar behaviour)
            if (0x31..=0x39).contains(&k.vkCode) && (held(VK_LWIN) || held(VK_RWIN)) && !held(VK_CONTROL) && !held(VK_MENU) && !held(VK_SHIFT) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_NUM, k.vkCode as usize - 0x31, 0);
                }
                return 1;
            }
            // Forward the complete shortcut unchanged so Windows can show its native input picker.
            if is_win_space(k.vkCode, MOD_DOWN.load(Relaxed)) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    // The native picker is owned by Explorer and may not open while one of our flyouts owns focus.
                    // Restore the app that was typing before forwarding the shortcut to the shell.
                    if own_foreground() {
                        let target = app_window();
                        if !target.is_null() {
                            force_fg(target);
                        }
                    }
                }
                return CallNextHookEx(null_mut(), n, w, l);
            }
            // Common shell shortcuts that otherwise depend on Explorer's taskbar. They are posted to the bar so the same
            // action works with the Rust shell and with Explorer's taskbar hidden by topbar.
            let win_only = held(VK_LWIN) && !held(VK_CONTROL) && !held(VK_MENU);
            if win_only && [b'A', b'N', b'K', b'P', b'U', b'L'].into_iter().map(u32::from).any(|vk| vk == k.vkCode)
                && !held(VK_SHIFT)
            {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0);
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    let message = match k.vkCode {
                        x if x == b'A' as u32 => WIN_QUICK,
                        x if x == b'N' as u32 => WIN_CAL,
                        x if x == b'K' as u32 => WIN_CONNECT,
                        x if x == b'P' as u32 => WIN_PROJECT,
                        x if x == b'U' as u32 => WIN_ACCESS,
                        _ => WIN_LOCK,
                    };
                    PostMessageW(BAR.load(Relaxed) as HWND, message, 0, 0);
                }
                return 1;
            }
            if win_only && k.vkCode == VK_TAB as u32 && !held(VK_SHIFT) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0);
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    if WIN_TASK_SWITCHING.swap(true, Relaxed) {
                        PostMessageW(BAR.load(Relaxed) as HWND, ALT_TAB, 0, 0);
                    } else {
                        PostMessageW(BAR.load(Relaxed) as HWND, WIN_TASK, 0, 0);
                    }
                }
                return 1;
            }
            if win_only && k.vkCode == b'M' as u32 {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0);
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, if held(VK_SHIFT) { WIN_RESTORE_ALL } else { WIN_MIN_ALL }, 0, 0);
                }
                return 1;
            }
            if win_only && k.vkCode == VK_HOME as u32 && !held(VK_SHIFT) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0);
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_MIN_EXCEPT, 0, 0);
                }
                return 1;
            }
            if held(VK_LWIN) && !held(VK_CONTROL) && !held(VK_MENU) && matches!(k.vkCode as u16, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0);
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    if held(VK_SHIFT) && matches!(k.vkCode as u16, VK_LEFT | VK_RIGHT) {
                        PostMessageW(BAR.load(Relaxed) as HWND, WIN_MOVE_MONITOR, (k.vkCode == VK_RIGHT as u32) as usize, 0);
                    } else if !held(VK_SHIFT) {
                        PostMessageW(BAR.load(Relaxed) as HWND, WIN_SNAP, k.vkCode as usize, 0);
                    }
                }
                return 1;
            }
            // Win+R: always our Run box, also while Explorer runs (lent to Settings, or not replaced): its own box is the plain one
            if k.vkCode == b'R' as u32 && (held(VK_LWIN) || held(VK_RWIN)) && !held(VK_CONTROL) && !held(VK_MENU) && !held(VK_SHIFT) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    run_box();
                }
                return 1;
            }
            // Win+S: our search card when it runs (rust-search switches Windows' own search off, so Win+S opened nothing)
            if k.vkCode == b'S' as u32 && (held(VK_LWIN) || held(VK_RWIN)) && !held(VK_CONTROL) && !held(VK_MENU) && !held(VK_SHIFT) {
                let h = FindWindowW(wide("rs_launcher").as_ptr(), null());
                if !h.is_null() {
                    if down0 {
                        WIN_ALONE.store(false, Relaxed);
                        keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                        keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                        let mut pid = 0;
                        GetWindowThreadProcessId(h, &mut pid);
                        AllowSetForegroundWindow(pid);
                        PostMessageW(h, WM_HOTKEY, 1, 0); // id 1: search mode, like its Alt+Space
                    }
                    return 1;
                }
            }
            // Win+V: clipboard history is Explorer's; without it, ours (#171)
            if !EXPLORER_UP.load(Relaxed) && k.vkCode == b'V' as u32 && (held(VK_LWIN) || held(VK_RWIN)) && !held(VK_CONTROL) && !held(VK_MENU) && !held(VK_SHIFT) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_V, 0, 0);
                }
                return 1;
            }
            // Win+X: our power-user menu (the one Start's right click opens); Explorer's needs its own taskbar, which is hidden
            if k.vkCode == b'X' as u32 && (held(VK_LWIN) || held(VK_RWIN)) && !held(VK_CONTROL) && !held(VK_MENU) && !held(VK_SHIFT) {
                if down0 {
                    WIN_ALONE.store(false, Relaxed);
                    keybd_event(0xE8, 0, 0, 0); // a key between Win down and up: no Start menu on release
                    keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_X, 0, 0);
                }
                return 1;
            }
            let down = w == WM_KEYDOWN as usize || w == WM_SYSKEYDOWN as usize;
            let bar = BAR.load(Relaxed) as HWND;
            // Alt+Tab: our own switcher. Without explorer Windows only flips to the next window blindly, and a fullscreen
            // game often takes the focus straight back.
            if k.vkCode == VK_TAB as u32 && k.flags & LLKHF_ALTDOWN != 0 && GetAsyncKeyState(VK_CONTROL as i32) >= 0 {
                if down {
                    SWITCHING.store(true, Relaxed);
                    PostMessageW(bar, ALT_TAB, (GetAsyncKeyState(VK_SHIFT as i32) < 0) as usize, 0);
                }
                return 1;
            }
            if SWITCHING.load(Relaxed) {
                if WIN_TASK_SWITCHING.load(Relaxed) && k.vkCode == VK_TAB as u32 {
                    return 1;
                }
                if k.vkCode == VK_ESCAPE as u32 && down {
                    WIN_TASK_SWITCHING.store(false, Relaxed);
                    SWITCHING.store(false, Relaxed);
                    PostMessageW(bar, ALT_UP, 1, 0);
                    return 1;
                }
                // the switcher owns these keys while open (they must not reach the app behind it, #92)
                if matches!(k.vkCode as u16, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_DELETE | VK_RETURN) {
                    if down {
                        match k.vkCode as u16 {
                            VK_LEFT | VK_UP => { PostMessageW(bar, ALT_TAB, 1, 0); }
                            VK_RIGHT | VK_DOWN => { PostMessageW(bar, ALT_TAB, 0, 0); }
                            VK_DELETE => { PostMessageW(bar, ALT_UP, 2, 0); }
                            _ => {
                                // Enter: switch now; the Alt release afterwards must not open the menu bar
                                WIN_TASK_SWITCHING.store(false, Relaxed);
                                SWITCHING.store(false, Relaxed);
                                PostMessageW(bar, ALT_UP, 0, 0);
                                keys(&[0xE8]);
                            }
                        }
                    }
                    return 1;
                }
                if matches!(k.vkCode as u16, VK_LMENU | VK_RMENU | VK_MENU) && !down {
                    SWITCHING.store(false, Relaxed);
                    keys(&[0xE8]); // the target app must not take the lone Alt release as "open the menu bar"
                    PostMessageW(bar, ALT_UP, 0, 0);
                }
            }
            if k.vkCode == VK_LWIN as u32 || k.vkCode == VK_RWIN as u32 {
                if down {
                    // Ctrl+Win, Alt+Win, and Shift+Win must not open our Start page when Win is released.
                    WIN_ALONE.store(win_pressed_alone(MOD_DOWN.load(Relaxed)), Relaxed);
                } else if WIN_ALONE.swap(false, Relaxed) {
                    // A lone Win *release* is what opens Windows' own Start. An E8 sent from here used to be queued behind
                    // the release already being dispatched, so the shell sometimes saw no other key in time and opened its
                    // Start on top of ours. Swallow the real release and hand the shell an E8 and then a synthetic Win-up:
                    // it sees a key between down and up (so no Start), and the synthetic up still clears the Win key for
                    // everything else (our own hook skips it: injected). A Win+key chord never reaches here: the key down
                    // clears WIN_ALONE before the release.
                    let sent = win_release(k.vkCode as u16);
                    PostMessageW(BAR.load(Relaxed) as HWND, WIN_START, 0, 0);
                    if sent {
                        return 1; // not sent (UIPI, secure desktop): the real release must get through
                    }
                } else if WIN_TASK_SWITCHING.swap(false, Relaxed) {
                    SWITCHING.store(false, Relaxed);
                    PostMessageW(BAR.load(Relaxed) as HWND, ALT_UP, 0, 0);
                }
            } else if down {
                WIN_ALONE.store(false, Relaxed); // Win+something else: a shortcut, not a Start press
            }
        }
    }
    CallNextHookEx(null_mut(), n, w, l)
}

#[cfg(test)]
mod tests {
    use super::{
        is_win_space, modifier_bits, stuck_win, win_pressed_alone, MOD_LCTRL, MOD_LSHIFT,
        MOD_LWIN, MOD_RALT, MOD_RCTRL, MOD_RWIN, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU,
        VK_SPACE,
    };

    #[test]
    fn hook_modifier_bits_cover_each_side() {
        assert_eq!(modifier_bits(VK_LWIN as u32), MOD_LWIN);
        assert_eq!(modifier_bits(VK_LSHIFT as u32), MOD_LSHIFT);
        assert_eq!(modifier_bits(VK_RCONTROL as u32), MOD_RCTRL);
        assert_eq!(modifier_bits(VK_RMENU as u32), MOD_RALT);
    }

    #[test]
    fn only_a_released_win_key_is_stuck() {
        assert_eq!(stuck_win(0, 1), 1);
        assert_eq!(stuck_win(1, 1), 0); // really held
        assert_eq!(stuck_win(2, 3), 1);
        assert_eq!(stuck_win(1, 0), 0); // Windows cannot say (an elevated app in front)
    }

    #[test]
    fn win_with_an_existing_modifier_does_not_open_start() {
        assert!(win_pressed_alone(MOD_LWIN));
        assert!(!win_pressed_alone(MOD_LWIN | MOD_LCTRL));
        assert!(!win_pressed_alone(MOD_LWIN | MOD_RCTRL));
        assert!(!win_pressed_alone(MOD_LWIN | MOD_LSHIFT));
        assert!(!win_pressed_alone(MOD_LWIN | MOD_RALT));
    }

    #[test]
    fn win_space_is_forwarded_for_both_windows_keys() {
        assert!(is_win_space(VK_SPACE as u32, MOD_LWIN));
        assert!(is_win_space(VK_SPACE as u32, MOD_RWIN));
        assert!(is_win_space(VK_SPACE as u32, MOD_LWIN | MOD_LSHIFT));
        assert!(!is_win_space(VK_SPACE as u32, 0));
        assert!(!is_win_space(b'A' as u32, MOD_LWIN));
    }
}

// ---------- drawing ----------
