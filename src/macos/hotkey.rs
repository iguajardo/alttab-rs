use crate::config::{Config, ModifierKey};
use crate::macos::ffi::{
    kCFRunLoopCommonModes, CFMachPortCreateRunLoopSource, CFRelease, CFRunLoopAddSource,
    CFRunLoopGetCurrent, CFRunLoopRun, CGEventGetFlags, CGEventGetIntegerValueField, CGEventRef,
    CGEventTapCreate, CGEventTapEnable, CGEventTapProxy,
};
use crate::macos::permissions::is_accessibility_trusted;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

pub const KEYCODE_TAB: u16 = 48;
pub const KEYCODE_ESCAPE: u16 = 53;
pub const KEYCODE_PERIOD: u16 = 47;
pub const KEYCODE_COMMA: u16 = 43;
pub const KEYCODE_GRAVE: u16 = 50;
pub const KEYCODE_LEFT_ARROW: u16 = 123;
pub const KEYCODE_RIGHT_ARROW: u16 = 124;
pub const KEYCODE_DOWN_ARROW: u16 = 125;
pub const KEYCODE_UP_ARROW: u16 = 126;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawKeyEvent {
    KeyDown {
        keycode: u16,
        cmd: bool,
        opt: bool,
        ctrl: bool,
        shift: bool,
    },
    FlagsChanged {
        cmd: bool,
        opt: bool,
        ctrl: bool,
        shift: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyCommand {
    Trigger { forward: bool },
    Move(isize),
    Commit,
    Cancel,
    ReloadConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyDecision {
    PassThrough,
    Consume(HotkeyCommand),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySettings {
    pub hold_mod: ModifierKey,
    pub trigger_keycode: u16,
    pub reload_keycode: u16,
}

impl HotkeySettings {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            hold_mod: cfg.hold_modifier,
            trigger_keycode: cfg.trigger_keycode(),
            reload_keycode: cfg.reload_keycode(),
        }
    }

    #[inline]
    fn pack(self) -> u64 {
        let m: u64 = match self.hold_mod {
            ModifierKey::Cmd => 0,
            ModifierKey::Opt => 1,
            ModifierKey::Ctrl => 2,
        };
        m | ((self.trigger_keycode as u64) << 8) | ((self.reload_keycode as u64) << 24)
    }

    #[inline]
    fn unpack(raw: u64) -> Self {
        let hold_mod = match (raw & 0xFF) as u8 {
            1 => ModifierKey::Opt,
            2 => ModifierKey::Ctrl,
            _ => ModifierKey::Cmd,
        };
        Self {
            hold_mod,
            trigger_keycode: ((raw >> 8) & 0xFFFF) as u16,
            reload_keycode: ((raw >> 24) & 0xFFFF) as u16,
        }
    }
}

/// Tear-free lock-free hotkey configuration packed into a single `AtomicU64`,
/// read directly inside the `CGEventTap` callback.
pub struct AtomicHotkeyConfig {
    packed: AtomicU64,
}

impl AtomicHotkeyConfig {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            packed: AtomicU64::new(HotkeySettings::from_config(cfg).pack()),
        }
    }

    pub fn update(&self, cfg: &Config) {
        self.packed
            .store(HotkeySettings::from_config(cfg).pack(), Ordering::Release);
    }

    #[inline]
    pub fn snapshot(&self) -> HotkeySettings {
        HotkeySettings::unpack(self.packed.load(Ordering::Acquire))
    }
}

#[inline]
fn mod_held_exclusive(hold_mod: ModifierKey, cmd: bool, opt: bool, ctrl: bool) -> bool {
    match hold_mod {
        ModifierKey::Cmd => cmd && !opt && !ctrl,
        ModifierKey::Opt => opt && !cmd && !ctrl,
        ModifierKey::Ctrl => ctrl && !cmd && !opt,
    }
}

#[inline]
fn mod_held_any(hold_mod: ModifierKey, cmd: bool, opt: bool, ctrl: bool) -> bool {
    match hold_mod {
        ModifierKey::Cmd => cmd,
        ModifierKey::Opt => opt,
        ModifierKey::Ctrl => ctrl,
    }
}

pub fn classify_key_event(
    ev: RawKeyEvent,
    settings: HotkeySettings,
    hud_active: bool,
) -> HotkeyDecision {
    match ev {
        RawKeyEvent::KeyDown {
            keycode,
            cmd,
            opt,
            ctrl,
            shift,
        } => {
            let mod_held = mod_held_exclusive(settings.hold_mod, cmd, opt, ctrl);

            // Global reload: hold_modifier + Shift + reload_key (e.g. ⌘+⇧+.)
            // While HUD is open: hold_modifier + reload_key (e.g. ⌘+.) also works.
            if keycode == settings.reload_keycode && mod_held && (shift || hud_active) {
                return HotkeyDecision::Consume(HotkeyCommand::ReloadConfig);
            }

            if keycode == settings.trigger_keycode && mod_held {
                return HotkeyDecision::Consume(HotkeyCommand::Trigger { forward: !shift });
            }

            if hud_active {
                if keycode == settings.trigger_keycode {
                    return HotkeyDecision::Consume(HotkeyCommand::Trigger { forward: !shift });
                }
                match keycode {
                    KEYCODE_ESCAPE => return HotkeyDecision::Consume(HotkeyCommand::Cancel),
                    KEYCODE_RIGHT_ARROW | KEYCODE_DOWN_ARROW => {
                        return HotkeyDecision::Consume(HotkeyCommand::Move(1));
                    }
                    KEYCODE_LEFT_ARROW | KEYCODE_UP_ARROW => {
                        return HotkeyDecision::Consume(HotkeyCommand::Move(-1));
                    }
                    _ => {}
                }
            }
            HotkeyDecision::PassThrough
        }
        RawKeyEvent::FlagsChanged {
            cmd, opt, ctrl, ..
        } => {
            if hud_active && !mod_held_any(settings.hold_mod, cmd, opt, ctrl) {
                HotkeyDecision::Consume(HotkeyCommand::Commit)
            } else {
                HotkeyDecision::PassThrough
            }
        }
    }
}

const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;
const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 1 << 17;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 1 << 18;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 1 << 19;
const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 1 << 20;

struct TapContext {
    hotkey_cfg: Arc<AtomicHotkeyConfig>,
    hud_active: Arc<AtomicBool>,
    tx: Sender<HotkeyCommand>,
    wake_main: Arc<dyn Fn() + Send + Sync>,
    tap_port: *mut c_void,
}

unsafe extern "C" fn event_tap_callback(
    _proxy: CGEventTapProxy,
    event_type: u32,
    event: CGEventRef,
    user_info: *mut c_void,
) -> CGEventRef {
    let ctx = &*(user_info as *const TapContext);

    if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
        || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
    {
        if !ctx.tap_port.is_null() {
            CGEventTapEnable(ctx.tap_port, true);
        }
        return event;
    }

    let active = ctx.hud_active.load(Ordering::Acquire);
    let flags = CGEventGetFlags(event);
    let cmd = (flags & K_CG_EVENT_FLAG_MASK_COMMAND) != 0;
    let opt = (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0;
    let ctrl = (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0;
    let shift = (flags & K_CG_EVENT_FLAG_MASK_SHIFT) != 0;

    let settings = ctx.hotkey_cfg.snapshot();
    let raw = match event_type {
        K_CG_EVENT_KEY_DOWN => {
            // Fast exit for normal typing when HUD is closed and hold modifier isn't held.
            if !active && !mod_held_exclusive(settings.hold_mod, cmd, opt, ctrl) {
                return event;
            }
            let keycode = CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) as u16;
            RawKeyEvent::KeyDown {
                keycode,
                cmd,
                opt,
                ctrl,
                shift,
            }
        }
        K_CG_EVENT_FLAGS_CHANGED => {
            if !active {
                return event;
            }
            RawKeyEvent::FlagsChanged {
                cmd,
                opt,
                ctrl,
                shift,
            }
        }
        _ => return event,
    };

    match classify_key_event(raw, settings, active) {
        HotkeyDecision::PassThrough => event,
        HotkeyDecision::Consume(cmd) => {
            let _ = ctx.tx.send(cmd);
            (ctx.wake_main)();
            ptr::null_mut()
        }
    }
}

pub fn spawn_hotkey_tap(
    hotkey_cfg: Arc<AtomicHotkeyConfig>,
    hud_active: Arc<AtomicBool>,
    tx: Sender<HotkeyCommand>,
    wake_main: Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("alttab-rs-event-tap".to_string())
        .spawn(move || unsafe {
            let ctx_ptr = Box::into_raw(Box::new(TapContext {
                hotkey_cfg,
                hud_active,
                tx,
                wake_main,
                tap_port: ptr::null_mut(),
            }));

            let mask = (1u64 << K_CG_EVENT_KEY_DOWN) | (1u64 << K_CG_EVENT_FLAGS_CHANGED);
            let mut logged_missing = false;
            let tap = loop {
                if is_accessibility_trusted() {
                    let candidate = CGEventTapCreate(
                        K_CG_SESSION_EVENT_TAP,
                        K_CG_HEAD_INSERT_EVENT_TAP,
                        K_CG_EVENT_TAP_OPTION_DEFAULT,
                        mask,
                        event_tap_callback,
                        ctx_ptr as *mut c_void,
                    );
                    if !candidate.is_null() {
                        break candidate;
                    }
                }
                if !logged_missing {
                    log::error!(
                        "Failed to create CGEventTap; waiting for control permission (macOS 27+: Privacy & Security -> System & App Protection Override)..."
                    );
                    logged_missing = true;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            };

            (*ctx_ptr).tap_port = tap;
            let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
            let rl = CFRunLoopGetCurrent();
            CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
            CGEventTapEnable(tap, true);
            let initial = (*ctx_ptr).hotkey_cfg.snapshot();
            log::info!(
                "CGEventTap active (hold modifier: {:?}, trigger keycode: {}, reload keycode: {})",
                initial.hold_mod,
                initial.trigger_keycode,
                initial.reload_keycode
            );
            CFRunLoopRun();

            CFRelease(source);
            CFRelease(tap);
            drop(Box::from_raw(ctx_ptr));
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(hold_mod: ModifierKey) -> HotkeySettings {
        HotkeySettings {
            hold_mod,
            trigger_keycode: KEYCODE_TAB,
            reload_keycode: KEYCODE_PERIOD,
        }
    }

    #[test]
    fn cmd_tab_triggers_forward_and_shift_backward() {
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_TAB,
                    cmd: true,
                    opt: false,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Cmd),
                false,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Trigger { forward: true })
        );
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_TAB,
                    cmd: true,
                    opt: false,
                    ctrl: false,
                    shift: true,
                },
                settings(ModifierKey::Cmd),
                false,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Trigger { forward: false })
        );
    }

    #[test]
    fn opt_and_ctrl_tab_match_configured_modifier() {
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_TAB,
                    cmd: false,
                    opt: true,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Cmd),
                false,
            ),
            HotkeyDecision::PassThrough
        );
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_TAB,
                    cmd: false,
                    opt: true,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Opt),
                false,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Trigger { forward: true })
        );
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_TAB,
                    cmd: false,
                    opt: false,
                    ctrl: true,
                    shift: false,
                },
                settings(ModifierKey::Ctrl),
                false,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Trigger { forward: true })
        );
    }

    #[test]
    fn hud_active_handles_arrows_escape_and_release() {
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_RIGHT_ARROW,
                    cmd: true,
                    opt: false,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Cmd),
                true,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Move(1))
        );
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_LEFT_ARROW,
                    cmd: true,
                    opt: false,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Cmd),
                true,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Move(-1))
        );
        assert_eq!(
            classify_key_event(
                RawKeyEvent::KeyDown {
                    keycode: KEYCODE_ESCAPE,
                    cmd: true,
                    opt: false,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Cmd),
                true,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Cancel)
        );
        assert_eq!(
            classify_key_event(
                RawKeyEvent::FlagsChanged {
                    cmd: false,
                    opt: false,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Cmd),
                true,
            ),
            HotkeyDecision::Consume(HotkeyCommand::Commit)
        );
        assert_eq!(
            classify_key_event(
                RawKeyEvent::FlagsChanged {
                    cmd: false,
                    opt: false,
                    ctrl: false,
                    shift: false,
                },
                settings(ModifierKey::Cmd),
                false,
            ),
            HotkeyDecision::PassThrough
        );
    }

    #[test]
    fn reload_shortcut_global_requires_shift_and_hud_allows_without_shift() {
        for hold_mod in [ModifierKey::Cmd, ModifierKey::Opt, ModifierKey::Ctrl] {
            let (cmd, opt, ctrl) = (
                hold_mod == ModifierKey::Cmd,
                hold_mod == ModifierKey::Opt,
                hold_mod == ModifierKey::Ctrl,
            );
            assert_eq!(
                classify_key_event(
                    RawKeyEvent::KeyDown {
                        keycode: KEYCODE_PERIOD,
                        cmd,
                        opt,
                        ctrl,
                        shift: true,
                    },
                    settings(hold_mod),
                    false,
                ),
                HotkeyDecision::Consume(HotkeyCommand::ReloadConfig)
            );
            assert_eq!(
                classify_key_event(
                    RawKeyEvent::KeyDown {
                        keycode: KEYCODE_PERIOD,
                        cmd,
                        opt,
                        ctrl,
                        shift: false,
                    },
                    settings(hold_mod),
                    false,
                ),
                HotkeyDecision::PassThrough
            );
            assert_eq!(
                classify_key_event(
                    RawKeyEvent::KeyDown {
                        keycode: KEYCODE_PERIOD,
                        cmd,
                        opt,
                        ctrl,
                        shift: false,
                    },
                    settings(hold_mod),
                    true,
                ),
                HotkeyDecision::Consume(HotkeyCommand::ReloadConfig)
            );
        }
    }

    #[test]
    fn atomic_hotkey_config_updates_live_and_packs_cleanly() {
        let mut cfg = Config::default();
        let atomic = AtomicHotkeyConfig::from_config(&cfg);
        assert_eq!(atomic.snapshot().hold_mod, ModifierKey::Cmd);

        for (hold_mod, trig, reload, exp_trig, exp_reload) in [
            (ModifierKey::Opt, "grave", ",", KEYCODE_GRAVE, KEYCODE_COMMA),
            (ModifierKey::Ctrl, "65535", "0", 65535, 0),
            (ModifierKey::Cmd, "tab", ".", KEYCODE_TAB, KEYCODE_PERIOD),
        ] {
            cfg.hold_modifier = hold_mod;
            cfg.trigger_key = trig.to_string();
            cfg.reload_key = reload.to_string();
            atomic.update(&cfg);
            let snap = atomic.snapshot();
            assert_eq!(snap.hold_mod, hold_mod);
            assert_eq!(snap.trigger_keycode, exp_trig);
            assert_eq!(snap.reload_keycode, exp_reload);
        }
    }
}
