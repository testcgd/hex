//! Optional game detection for the Windows dictation listener. Construct and poll
//! on the listener thread. The power notification itself only updates an atomic.
//!
//! The preview build can switch monitoring on or off while listening. Other
//! builds opt in at launch with `HEX_QWEN_GAME_PAUSE=1`. An absent
//! `HEX_QWEN_GAME_EXES` uses the Black Myth: Wukong shipping executable; a
//! semicolon-separated value replaces that list and an empty list uses only
//! Windows Game Mode. Poll during listener timeouts as well as input events so
//! the grace period expires even when no dictation shortcuts are pressed.

#[cfg(not(hex_qwen_preview))]
use std::ffi::OsStr;
use std::ffi::c_void;
use std::mem::{ManuallyDrop, size_of, transmute};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HMODULE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_core::Owned;
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Power::{
    EFFECTIVE_POWER_MODE, EFFECTIVE_POWER_MODE_CALLBACK, EFFECTIVE_POWER_MODE_V2,
    EffectivePowerModeGameMode,
};

const ENTER_AFTER: Duration = Duration::from_secs(2);
const RESUME_AFTER: Duration = Duration::from_secs(8);
const SCAN_INTERVAL: Duration = Duration::from_secs(2);
const DEFAULT_EXE: &str = "b1-Win64-Shipping.exe";

pub(super) struct Monitor(Option<Enabled>);

struct Enabled {
    power: Option<Registration>,
    names: ExeNames,
    activity: Activity,
}

impl Monitor {
    pub(super) fn new() -> Self {
        #[cfg(hex_qwen_preview)]
        let enabled = crate::app_settings::game_pause_enabled();
        #[cfg(not(hex_qwen_preview))]
        let enabled = std::env::var_os("HEX_QWEN_GAME_PAUSE").as_deref() == Some(OsStr::new("1"));
        Self(enabled.then(Enabled::new))
    }

    #[cfg(hex_qwen_preview)]
    pub(super) fn set_enabled(&mut self, enabled: bool) -> bool {
        self.switch(enabled, Enabled::new)
    }

    #[cfg(any(hex_qwen_preview, test))]
    fn switch(&mut self, enabled: bool, open: impl FnOnce() -> Enabled) -> bool {
        if enabled == self.0.is_some() {
            return false;
        }
        // Disabling drops the power notification and its entire activity
        // history. Enabling begins with fresh evidence from both sources.
        self.0 = enabled.then(open);
        true
    }

    pub(super) fn active(&mut self) -> bool {
        let Some(enabled) = &mut self.0 else {
            return false;
        };
        let power = enabled
            .power
            .as_ref()
            .map_or(0, |r| r.resources.signal.get());
        enabled
            .activity
            .update(Instant::now(), power, || enabled.names.running())
    }

    #[cfg(test)]
    pub(super) fn simulated(game: bool) -> Self {
        let mut activity = Activity::default();
        activity.update(Instant::now(), 0, || Some(game));
        Self(Some(Enabled {
            power: None,
            names: ExeNames::parse(""),
            activity,
        }))
    }
}

impl Enabled {
    fn new() -> Self {
        let configured = std::env::var_os("HEX_QWEN_GAME_EXES");
        let names = match configured {
            None => DEFAULT_EXE.to_owned(),
            Some(value) => value.into_string().unwrap_or_default(),
        };
        Self {
            power: Registration::new(),
            names: ExeNames::parse(&names),
            activity: Activity::default(),
        }
    }
}

// Even values mean ordinary power modes; odd values distinguish successive game
// sessions, including an intervening mode change between two listener polls.
#[derive(Default)]
struct PowerEpoch(AtomicU32);

impl PowerEpoch {
    fn record(&self, mode: EFFECTIVE_POWER_MODE) {
        let bit = u32::from(mode == EffectivePowerModeGameMode);
        let mut epoch = self.get();
        while epoch & 1 != bit {
            match self.0.compare_exchange_weak(
                epoch,
                epoch.wrapping_add(1),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(current) => epoch = current,
            }
        }
    }

    fn get(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

unsafe extern "system" fn power_changed(mode: EFFECTIVE_POWER_MODE, context: *const c_void) {
    // SAFETY: Registration owns this initialized, stable address before even
    // the initial callback; unregister waits for outstanding callbacks.
    unsafe { &*context.cast::<PowerEpoch>() }.record(mode);
}

type Register = unsafe extern "system" fn(
    u32,
    EFFECTIVE_POWER_MODE_CALLBACK,
    *const c_void,
    *mut *mut c_void,
) -> i32;
type Unregister = unsafe extern "system" fn(*const c_void) -> i32;

struct CallbackResources {
    signal: Arc<PowerEpoch>,
    _library: Owned<HMODULE>,
}

struct Registration {
    handle: *mut c_void,
    unregister: Unregister,
    resources: ManuallyDrop<CallbackResources>,
}

impl Registration {
    fn new() -> Option<Self> {
        // Resolve lazily, so older Windows installations can still start Hex
        // and use process detection when these exports or V2 are unavailable.
        // SAFETY: Load only the system copy of PowrProf. Both exports below
        // use the signatures in powersetting.h; the module outlives the calls.
        unsafe {
            let handle = LoadLibraryExW(
                windows_sys::core::w!("powrprof.dll"),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if handle.is_null() {
                return None;
            }
            let library = Owned::new(HMODULE(handle));
            let register = GetProcAddress(
                handle,
                c"PowerRegisterForEffectivePowerModeNotifications"
                    .as_ptr()
                    .cast(),
            )?;
            let unregister = GetProcAddress(
                handle,
                c"PowerUnregisterFromEffectivePowerModeNotifications"
                    .as_ptr()
                    .cast(),
            )?;
            let register = transmute::<unsafe extern "system" fn() -> isize, Register>(register);
            let unregister =
                transmute::<unsafe extern "system" fn() -> isize, Unregister>(unregister);
            Self::register(library, register, unregister)
        }
    }

    // The functions must implement the Win32 registration/lifetime contract.
    unsafe fn register(
        library: Owned<HMODULE>,
        register: Register,
        unregister: Unregister,
    ) -> Option<Self> {
        let resources = CallbackResources {
            signal: Arc::default(),
            _library: library,
        };
        let mut handle = ptr::null_mut();
        // SAFETY: The initialized Arc allocation stays live across registration,
        // returning this owner, and any final callback made during Drop.
        let status = unsafe {
            register(
                EFFECTIVE_POWER_MODE_V2,
                Some(power_changed),
                Arc::as_ptr(&resources.signal).cast(),
                &mut handle,
            )
        };
        if status != 0 {
            return None;
        }
        Some(Self {
            handle,
            unregister,
            resources: ManuallyDrop::new(resources),
        })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: Called exactly once on the listener, outside the callback.
        // S_OK means all callbacks have returned. On a cleanup failure retain
        // the tiny callback state and library reference for process lifetime:
        // Windows may still notify, and must never see a dangling pointer.
        unsafe {
            if (self.unregister)(self.handle) == 0 {
                ManuallyDrop::drop(&mut self.resources);
            }
        }
    }
}

struct ExeNames(Vec<Vec<u16>>);

impl ExeNames {
    // The optional list replaces the default. Empty means power mode alone.
    fn parse(list: &str) -> Self {
        let names = list
            .split(';')
            .map(str::trim)
            .filter(|name| {
                name.len() > 4
                    && name
                        .get(name.len() - 4..)
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(".exe"))
                    && !name.eq_ignore_ascii_case("b1.exe")
                    && !name
                        .chars()
                        .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
                    && name.encode_utf16().count() < 260
            })
            .map(|name| name.encode_utf16().collect())
            .collect();
        Self(names)
    }

    fn matches(&self, name: &[u16]) -> bool {
        self.0.iter().any(|candidate| {
            // SAFETY: Both slices have explicit bounded lengths. Compare the
            // whole basename using Windows ordinal, case-insensitive semantics.
            candidate.len() == name.len()
                && unsafe {
                    CompareStringOrdinal(
                        name.as_ptr(),
                        name.len() as i32,
                        candidate.as_ptr(),
                        candidate.len() as i32,
                        1,
                    ) == CSTR_EQUAL
                }
        })
    }

    fn running(&self) -> Option<bool> {
        if self.0.is_empty() {
            return Some(false);
        }
        // SAFETY: The owned handle closes on every exit. Only the current
        // snapshot entry's basename is inspected; no process is opened.
        unsafe {
            let snapshot = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?);
            let mut entry = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut result = Process32FirstW(*snapshot, &mut entry);
            while result.is_ok() {
                let name = &entry.szExeFile;
                let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                if self.matches(&name[..end]) {
                    return Some(true);
                }
                result = Process32NextW(*snapshot, &mut entry);
            }
            result
                .err()
                .filter(|e| e.code() == ERROR_NO_MORE_FILES.to_hresult())
                .map(|_| false)
        }
    }
}

#[derive(Default)]
struct Activity {
    power_candidate: Option<(u32, Instant)>,
    next_scan: Option<Instant>,
    last_game: Option<Instant>,
}

impl Activity {
    fn update(&mut self, now: Instant, epoch: u32, scan: impl FnOnce() -> Option<bool>) -> bool {
        let power_active = if epoch & 1 == 0 {
            self.power_candidate = None;
            false
        } else if let Some((candidate, since)) = self.power_candidate
            && candidate == epoch
        {
            now.duration_since(since) >= ENTER_AFTER
        } else {
            self.power_candidate = Some((epoch, now));
            false
        };
        if power_active {
            self.last_game = Some(now);
        } else if self.next_scan.is_none_or(|at| now >= at) {
            self.next_scan = Some(now + SCAN_INTERVAL);
            // Only fresh positive evidence extends the grace period. Repeated
            // failures (or a cached process sighting) cannot keep Hex paused.
            if scan() == Some(true) {
                self.last_game = Some(now);
            }
        }
        self.last_game
            .is_some_and(|seen| now.duration_since(seen) < RESUME_AFTER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Power::{
        EffectivePowerModeBalanced, EffectivePowerModeMaxPerformance,
    };

    #[test]
    #[ignore = "checks Windows effective power registration and the test program's own name"]
    fn real_monitor_can_see_the_current_test_process() {
        let reg = Registration::new().expect("Windows 10 1903 or later");
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_str().unwrap();
        let mut probe = Monitor(Some(Enabled {
            power: Some(reg),
            names: ExeNames::parse(name),
            activity: Activity::default(),
        }));
        assert!(probe.active());
    }

    #[test]
    fn registration_owns_the_context_from_first_to_last_callback() {
        unsafe extern "system" fn register(
            version: u32,
            callback: EFFECTIVE_POWER_MODE_CALLBACK,
            context: *const c_void,
            out: *mut *mut c_void,
        ) -> i32 {
            let Some(callback) = callback else { return -1 };
            if version != EFFECTIVE_POWER_MODE_V2 || context.is_null() || out.is_null() {
                return -1;
            }
            unsafe {
                callback(EffectivePowerModeGameMode, context);
                out.write(context.cast_mut());
            }
            0
        }
        unsafe extern "system" fn unregister(context: *const c_void) -> i32 {
            unsafe { power_changed(EffectivePowerModeBalanced, context) };
            0
        }
        // The synthetic API retains the same context through unregister and
        // owns no native handles. No real games, process scans or OS changes.
        let registration =
            unsafe { Registration::register(Owned::default(), register, unregister) }.unwrap();
        let signal = Arc::clone(&registration.resources.signal);
        assert_eq!(signal.get(), 1);
        drop(registration);
        assert_eq!(signal.get(), 2);
        assert_eq!(Arc::strong_count(&signal), 1);
    }

    #[test]
    fn initial_callback_and_flicker_require_one_continuous_game_mode() {
        let start = Instant::now();
        let mut activity = Activity::default();
        let signal = Box::<PowerEpoch>::default();
        let context = ptr::from_ref(signal.as_ref()).cast();
        // Same callback as registration, using only a synthetic mode and context.
        unsafe { power_changed(EffectivePowerModeGameMode, context) };
        let mut check = |ms, expected| {
            let actual = activity.update(start + Duration::from_millis(ms), signal.get(), || None);
            assert_eq!(actual, expected);
        };
        check(0, false);
        check(1500, false);
        signal.record(EffectivePowerModeMaxPerformance);
        signal.record(EffectivePowerModeGameMode);
        check(2100, false);
        signal.record(EffectivePowerModeGameMode); // duplicate notification
        check(4099, false);
        check(4100, true);
        signal.record(EffectivePowerModeBalanced);
        check(12099, true);
        check(12100, false);
    }

    #[test]
    fn exact_process_works_without_power_and_scan_failures_expire() {
        let start = Instant::now();
        let mut activity = Activity::default();
        let mut polls = 0;
        for second in 0..=12 {
            let result = activity.update(start + Duration::from_secs(second), 0, || {
                polls += 1;
                match second {
                    0 | 2 => Some(true),
                    4 => Some(false),
                    _ => None,
                }
            });
            assert_eq!(result, second < 10);
        }
        assert_eq!(polls, 7);
    }

    #[test]
    fn exact_process_bridges_alt_tab_and_power_skips_redundant_scans() {
        let start = Instant::now();
        let mut activity = Activity::default();
        let at = |s| start + Duration::from_secs(s);
        assert!(!activity.update(at(0), 1, || Some(false)));
        assert!(activity.update(at(2), 1, || panic!("confirmed power needs no scan")));
        assert!(activity.update(at(3), 2, || Some(true)));
        assert!(activity.update(at(11), 2, || Some(true)));
        assert!(activity.update(at(18), 2, || Some(false)));
        assert!(!activity.update(at(19), 2, || panic!("scans are rate limited")));
        assert!(activity.update(at(20), 2, || Some(true)));
    }

    #[test]
    fn accepts_only_whole_configured_executable_basenames() {
        let names = ExeNames::parse(
            r"b1-Win64-Shipping.exe;  测试.ExE ; b1.exe;C:\Path.exe;*.exe;helper; .exe",
        );
        let matches = |s: &str| names.matches(&s.encode_utf16().collect::<Vec<_>>());
        assert!(matches("B1-wIn64-sHipPing.exe"));
        assert!(matches("测试.exe"));
        for rejected in [
            "b1.exe",
            "prefix-b1-Win64-Shipping.exe",
            "测试.exe.bak",
            "Path.exe",
            "helper.exe",
            ".exe",
        ] {
            assert!(!matches(rejected), "{rejected}");
        }
        assert_eq!(ExeNames::parse("").running(), Some(false));
    }

    #[test]
    fn switching_off_removes_the_grace_period_and_reopening_needs_new_evidence() {
        let mut monitor = Monitor::simulated(true);
        assert!(monitor.active());
        assert!(monitor.switch(false, || panic!("turning off must not register")));
        assert!(!monitor.active());
        assert!(!monitor.switch(false, || panic!("disabled polling must not register")));
        assert!(monitor.switch(true, || Monitor::simulated(false).0.unwrap()));
        assert!(!monitor.active());
        assert!(!monitor.switch(true, || panic!(
            "enabled polling must retain its registration"
        )));
        let now = Instant::now();
        let enabled = monitor.0.as_mut().unwrap();
        assert!(!enabled.activity.update(now, 1, || Some(false)));
        assert!(
            enabled
                .activity
                .update(now + ENTER_AFTER, 1, || Some(false))
        );
    }
}
