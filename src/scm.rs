//! Accès natif au gestionnaire de contrôle des services (SCM) de Windows.

use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GetLastError, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA};
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::UI::Shell::SHLoadIndirectString;

pub const ST_STOPPED: u32 = 1;
pub const ST_RUNNING: u32 = 4;
pub const ST_PAUSED: u32 = 7;
pub const ACCEPT_STOP: u32 = 0x1;
pub const ACCEPT_PAUSE: u32 = 0x2;
pub const START_DISABLED: u32 = 4;

#[derive(Clone, Debug, Default)]
pub struct ServiceInfo {
    pub name: String,
    pub display: String,
    pub description: String,
    pub state: u32,
    pub controls: u32,
    pub start_type: u32,
    pub delayed: bool,
    pub trigger: bool,
    pub account: String,
    pub path: String,
    /// Versions minuscules pour tri / recherche rapides (sans allocation à chaque frame).
    pub display_lc: String,
    pub key: String,
}

impl ServiceInfo {
    pub fn start_label(&self) -> &'static str {
        match (self.start_type, self.delayed, self.trigger) {
            (2, true, true) => "Automatique (début différé, déclenchement)",
            (2, true, false) => "Automatique (début différé)",
            (2, false, true) => "Automatique (déclenchement)",
            (2, false, false) => "Automatique",
            (3, _, true) => "Manuel (déclenchement)",
            (3, _, false) => "Manuel",
            (4, _, _) => "Désactivé",
            (0, _, _) => "Démarrage",
            (1, _, _) => "Système",
            _ => "?",
        }
    }
}

pub fn state_label(state: u32) -> &'static str {
    match state {
        4 => "En cours d’exécution",
        7 => "Suspendu",
        2 => "Démarrage…",
        3 => "Arrêt…",
        5 => "Reprise…",
        6 => "Suspension…",
        _ => "",
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StartKind {
    Auto,
    AutoDelayed,
    Manual,
    Disabled,
}

impl StartKind {
    pub fn from_info(start_type: u32, delayed: bool) -> Self {
        match start_type {
            2 if delayed => StartKind::AutoDelayed,
            2 | 0 | 1 => StartKind::Auto,
            4 => StartKind::Disabled,
            _ => StartKind::Manual,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            StartKind::Auto => "Automatique",
            StartKind::AutoDelayed => "Automatique (début différé)",
            StartKind::Manual => "Manuel",
            StartKind::Disabled => "Désactivé",
        }
    }
}

// ───────────────────────── utilitaires ─────────────────────────

struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn wstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// Résout les chaînes du type "@%SystemRoot%\system32\xxx.dll,-123".
fn resolve_indirect(s: &str) -> String {
    if !s.starts_with('@') {
        return s.to_owned();
    }
    let src = wide(s);
    let mut out = [0u16; 1024];
    let hr = unsafe { SHLoadIndirectString(src.as_ptr(), out.as_mut_ptr(), out.len() as u32, null_mut()) };
    if hr >= 0 {
        let n = out.iter().position(|&c| c == 0).unwrap_or(out.len());
        String::from_utf16_lossy(&out[..n])
    } else {
        String::new()
    }
}

fn friendly_account(a: &str) -> String {
    let l = a.to_lowercase();
    if l == "localsystem" || l.is_empty() {
        "Système local".into()
    } else if l == "nt authority\\localservice" {
        "Service local".into()
    } else if l == "nt authority\\networkservice" {
        "Service réseau".into()
    } else {
        a.to_owned()
    }
}

pub fn err_msg(code: u32) -> String {
    match code {
        5 => "Accès refusé (lancez l’application en tant qu’administrateur).".into(),
        1051 => "Impossible d’arrêter : d’autres services en dépendent.".into(),
        1053 => "Le service n’a pas répondu à temps.".into(),
        1056 => "Le service est déjà en cours d’exécution.".into(),
        1058 => "Le service est désactivé.".into(),
        1060 => "Le service n’existe pas.".into(),
        1062 => "Le service n’est pas démarré.".into(),
        c => format!("Erreur Windows {c}."),
    }
}

fn open_scm(access: u32) -> Result<Sc, u32> {
    let h = unsafe { OpenSCManagerW(null(), null(), access) };
    if h.is_null() {
        Err(unsafe { GetLastError() })
    } else {
        Ok(Sc(h))
    }
}

fn open_service(scm: &Sc, name: &str, access: u32) -> Result<Sc, u32> {
    let n = wide(name);
    let h = unsafe { OpenServiceW(scm.0, n.as_ptr(), access) };
    if h.is_null() {
        Err(unsafe { GetLastError() })
    } else {
        Ok(Sc(h))
    }
}

// ───────────────────────── énumération ─────────────────────────

struct Raw {
    name: String,
    display: String,
    state: u32,
    controls: u32,
}

fn enum_raw_types(scm: &Sc, types: u32) -> Result<Vec<Raw>, u32> {
    let mut buf = vec![0u64; 32 * 1024]; // 256 Ko, aligné sur 8 octets
    let mut resume = 0u32;
    let mut out = Vec::with_capacity(512);
    loop {
        let mut needed = 0u32;
        let mut returned = 0u32;
        let ok = unsafe {
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                types,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr() as *mut u8,
                (buf.len() * 8) as u32,
                &mut needed,
                &mut returned,
                &mut resume,
                null(),
            )
        };
        let err = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        if ok == 0 && err != ERROR_MORE_DATA {
            return Err(err);
        }
        let items = buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
        for i in 0..returned as usize {
            let e = unsafe { &*items.add(i) };
            out.push(Raw {
                name: unsafe { wstr(e.lpServiceName) },
                display: unsafe { wstr(e.lpDisplayName) },
                state: e.ServiceStatusProcess.dwCurrentState,
                controls: e.ServiceStatusProcess.dwControlsAccepted,
            });
        }
        if ok != 0 {
            break;
        }
    }
    Ok(out)
}

fn enum_raw(scm: &Sc) -> Result<Vec<Raw>, u32> {
    // 0x40 | 0x80 : services utilisateur (modèles + instances), absents des anciennes versions.
    match enum_raw_types(scm, SERVICE_WIN32 | 0x40 | 0x80) {
        Err(e) if e == ERROR_INVALID_PARAMETER => enum_raw_types(scm, SERVICE_WIN32),
        r => r,
    }
}

/// Rafraîchissement léger : uniquement (nom, état, contrôles acceptés), un seul appel système.
pub fn poll_states() -> Result<Vec<(String, u32, u32)>, String> {
    let scm = open_scm(SC_MANAGER_ENUMERATE_SERVICE).map_err(err_msg)?;
    let raws = enum_raw(&scm).map_err(err_msg)?;
    Ok(raws.into_iter().map(|r| (r.name, r.state, r.controls)).collect())
}

unsafe fn query2(h: &Sc, level: u32) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    QueryServiceConfig2W(h.0, level, null_mut(), 0, &mut needed);
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u64; (needed as usize + 7) / 8];
    if QueryServiceConfig2W(h.0, level, buf.as_mut_ptr() as *mut u8, (buf.len() * 8) as u32, &mut needed) != 0 {
        Some(buf)
    } else {
        None
    }
}

unsafe fn fill_config(h: &Sc, info: &mut ServiceInfo) {
    let mut needed = 0u32;
    QueryServiceConfigW(h.0, null_mut(), 0, &mut needed);
    if needed > 0 {
        let mut buf = vec![0u64; (needed as usize + 7) / 8];
        if QueryServiceConfigW(
            h.0,
            buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
            (buf.len() * 8) as u32,
            &mut needed,
        ) != 0
        {
            let c = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
            info.start_type = c.dwStartType;
            info.account = friendly_account(&wstr(c.lpServiceStartName));
            info.path = wstr(c.lpBinaryPathName);
        }
    }
    if let Some(b) = query2(h, SERVICE_CONFIG_DESCRIPTION) {
        let d = &*(b.as_ptr() as *const SERVICE_DESCRIPTIONW);
        info.description = resolve_indirect(&wstr(d.lpDescription));
    }
    if let Some(b) = query2(h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO) {
        let d = &*(b.as_ptr() as *const SERVICE_DELAYED_AUTO_START_INFO);
        info.delayed = d.fDelayedAutostart != 0;
    }
    if let Some(b) = query2(h, SERVICE_CONFIG_TRIGGER_INFO) {
        let d = &*(b.as_ptr() as *const SERVICE_TRIGGER_INFO);
        info.trigger = d.cTriggers > 0;
    }
}

fn build(scm: Option<&Sc>, r: &Raw) -> ServiceInfo {
    let mut info = ServiceInfo {
        name: r.name.clone(),
        display: r.display.clone(),
        state: r.state,
        controls: r.controls,
        start_type: 3,
        ..Default::default()
    };
    if let Some(scm) = scm {
        if let Ok(h) = open_service(scm, &r.name, SERVICE_QUERY_CONFIG) {
            unsafe { fill_config(&h, &mut info) };
        }
    }
    info.display_lc = info.display.to_lowercase();
    info.key = format!("{} {} {}", info.display_lc, info.name.to_lowercase(), info.description.to_lowercase());
    info
}

fn fill_chunk(chunk: &[Raw]) -> Vec<ServiceInfo> {
    let scm = open_scm(SC_MANAGER_CONNECT).ok();
    chunk.iter().map(|r| build(scm.as_ref(), r)).collect()
}

/// Charge tous les services ; les détails (config, description…) sont lus en parallèle.
pub fn load_all() -> Result<Vec<ServiceInfo>, String> {
    let raws = {
        let scm = open_scm(SC_MANAGER_ENUMERATE_SERVICE).map_err(err_msg)?;
        enum_raw(&scm).map_err(err_msg)?
    };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
    let chunk = ((raws.len() + threads - 1) / threads).max(1);
    let mut out = Vec::with_capacity(raws.len());
    std::thread::scope(|s| {
        let handles: Vec<_> = raws.chunks(chunk).map(|c| s.spawn(move || fill_chunk(c))).collect();
        for h in handles {
            if let Ok(v) = h.join() {
                out.extend(v);
            }
        }
    });
    Ok(out)
}

// ───────────────────────── actions ─────────────────────────

fn current_state(h: &Sc) -> Option<u32> {
    unsafe {
        let mut s: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut n = 0u32;
        if QueryServiceStatusEx(
            h.0,
            SC_STATUS_PROCESS_INFO,
            &mut s as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut n,
        ) != 0
        {
            Some(s.dwCurrentState)
        } else {
            None
        }
    }
}

fn wait_state(h: &Sc, target: u32, timeout_ms: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(timeout_ms) {
        match current_state(h) {
            Some(s) if s == target => return true,
            None => return false,
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    false
}

fn open_for(name: &str, access: u32) -> Result<Sc, String> {
    let scm = open_scm(SC_MANAGER_CONNECT).map_err(err_msg)?;
    open_service(&scm, name, access).map_err(err_msg)
}

fn do_start(h: &Sc) -> Result<(), String> {
    if unsafe { StartServiceW(h.0, 0, null()) } == 0 {
        return Err(err_msg(unsafe { GetLastError() }));
    }
    wait_state(h, ST_RUNNING, 30_000);
    Ok(())
}

fn do_control(h: &Sc, code: u32, target: u32) -> Result<(), String> {
    let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { ControlService(h.0, code, &mut st) } == 0 {
        return Err(err_msg(unsafe { GetLastError() }));
    }
    wait_state(h, target, 30_000);
    Ok(())
}

pub fn start(name: &str) -> Result<(), String> {
    do_start(&open_for(name, SERVICE_START | SERVICE_QUERY_STATUS)?)
}

pub fn stop(name: &str) -> Result<(), String> {
    do_control(&open_for(name, SERVICE_STOP | SERVICE_QUERY_STATUS)?, SERVICE_CONTROL_STOP, ST_STOPPED)
}

pub fn pause(name: &str) -> Result<(), String> {
    do_control(
        &open_for(name, SERVICE_PAUSE_CONTINUE | SERVICE_QUERY_STATUS)?,
        SERVICE_CONTROL_PAUSE,
        ST_PAUSED,
    )
}

pub fn resume(name: &str) -> Result<(), String> {
    do_control(
        &open_for(name, SERVICE_PAUSE_CONTINUE | SERVICE_QUERY_STATUS)?,
        SERVICE_CONTROL_CONTINUE,
        ST_RUNNING,
    )
}

pub fn restart(name: &str) -> Result<(), String> {
    let h = open_for(name, SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    if current_state(&h) != Some(ST_STOPPED) {
        do_control(&h, SERVICE_CONTROL_STOP, ST_STOPPED)?;
    }
    do_start(&h)
}

pub fn set_start_kind(name: &str, kind: StartKind) -> Result<(), String> {
    let h = open_for(name, SERVICE_CHANGE_CONFIG)?;
    let (start, delayed) = match kind {
        StartKind::Auto => (SERVICE_AUTO_START, 0),
        StartKind::AutoDelayed => (SERVICE_AUTO_START, 1),
        StartKind::Manual => (SERVICE_DEMAND_START, 0),
        StartKind::Disabled => (SERVICE_DISABLED, 0),
    };
    unsafe {
        if ChangeServiceConfigW(
            h.0,
            SERVICE_NO_CHANGE,
            start,
            SERVICE_NO_CHANGE,
            null(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        ) == 0
        {
            return Err(err_msg(GetLastError()));
        }
        if start == SERVICE_AUTO_START {
            let mut info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: delayed };
            if ChangeServiceConfig2W(
                h.0,
                SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                &mut info as *mut _ as *mut core::ffi::c_void,
            ) == 0
            {
                return Err(err_msg(GetLastError()));
            }
        }
    }
    Ok(())
}
