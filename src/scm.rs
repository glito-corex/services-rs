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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StartKind {
    Auto,
    AutoDelayed,
    #[default]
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


// ───────────────────────── propriétés détaillées ─────────────────────────

/// Actions de récupération : 0 = rien, 1 = redémarrer le service, 2 = redémarrer l'ordinateur, 3 = exécuter un programme.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recovery {
    pub actions: [u32; 3],
    pub reset_days: u32,
    pub restart_minutes: u32,
    pub on_non_crash: bool,
    pub program: String,
    pub params: String,
    pub append_fail: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Props {
    pub name: String,
    pub display: String,
    pub description: String,
    pub path: String,
    pub start_kind: StartKind,
    pub svc_type: u32,
    pub local_system: bool,
    pub account: String,
    pub interactive: bool,
    pub recovery: Recovery,
}

pub fn split_command(cmd: &str) -> (String, String, bool) {
    let mut c = cmd.trim().to_string();
    let mut append = false;
    if let Some(rest) = c.strip_suffix("/fail=%1%") {
        c = rest.trim_end().to_string();
        append = true;
    }
    if c.starts_with('"') {
        if let Some(e) = c[1..].find('"') {
            return (c[1..1 + e].to_string(), c[e + 2..].trim().to_string(), append);
        }
    }
    match c.split_once(' ') {
        Some((a, b)) => (a.to_string(), b.trim().to_string(), append),
        None => (c, String::new(), append),
    }
}

pub fn join_command(r: &Recovery) -> String {
    if r.program.trim().is_empty() {
        return String::new();
    }
    let mut out = if r.program.contains(' ') { format!("\"{}\"", r.program) } else { r.program.clone() };
    if !r.params.trim().is_empty() {
        out.push(' ');
        out.push_str(r.params.trim());
    }
    if r.append_fail {
        out.push_str(" /fail=%1%");
    }
    out
}

unsafe fn multisz(mut p: *const u16) -> Vec<String> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    loop {
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1;
        }
        if len == 0 {
            break;
        }
        v.push(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
        p = p.add(len + 1);
    }
    v
}

pub fn load_props(name: &str) -> Result<Props, String> {
    let h = open_for(name, SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS)?;
    let mut p = Props { name: name.to_string(), ..Default::default() };
    unsafe {
        let mut needed = 0u32;
        QueryServiceConfigW(h.0, null_mut(), 0, &mut needed);
        if needed == 0 {
            return Err(err_msg(GetLastError()));
        }
        let mut buf = vec![0u64; (needed as usize + 7) / 8];
        if QueryServiceConfigW(
            h.0,
            buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
            (buf.len() * 8) as u32,
            &mut needed,
        ) == 0
        {
            return Err(err_msg(GetLastError()));
        }
        let c = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
        p.svc_type = c.dwServiceType;
        p.interactive = c.dwServiceType & 0x100 != 0;
        p.path = wstr(c.lpBinaryPathName);
        p.display = wstr(c.lpDisplayName);
        let acc = wstr(c.lpServiceStartName);
        p.local_system = acc.is_empty() || acc.eq_ignore_ascii_case("LocalSystem");
        p.account = if p.local_system { String::new() } else { acc };
        let start_type = c.dwStartType;

        if let Some(b) = query2(&h, SERVICE_CONFIG_DESCRIPTION) {
            let d = &*(b.as_ptr() as *const SERVICE_DESCRIPTIONW);
            p.description = resolve_indirect(&wstr(d.lpDescription));
        }
        let mut delayed = false;
        if let Some(b) = query2(&h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO) {
            let d = &*(b.as_ptr() as *const SERVICE_DELAYED_AUTO_START_INFO);
            delayed = d.fDelayedAutostart != 0;
        }
        p.start_kind = StartKind::from_info(start_type, delayed);

        let r = &mut p.recovery;
        r.restart_minutes = 1;
        if let Some(b) = query2(&h, SERVICE_CONFIG_FAILURE_ACTIONS) {
            let f = &*(b.as_ptr() as *const SERVICE_FAILURE_ACTIONSW);
            r.reset_days = if f.dwResetPeriod == u32::MAX { 0 } else { f.dwResetPeriod / 86_400 };
            if !f.lpsaActions.is_null() {
                for i in 0..(f.cActions as usize).min(3) {
                    let a = &*f.lpsaActions.add(i);
                    r.actions[i] = a.Type as u32;
                    if a.Type as u32 == 1 && a.Delay >= 60_000 {
                        r.restart_minutes = a.Delay / 60_000;
                    }
                }
            }
            let (prog, params, app) = split_command(&wstr(f.lpCommand));
            r.program = prog;
            r.params = params;
            r.append_fail = app;
        }
        if let Some(b) = query2(&h, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG) {
            let f = &*(b.as_ptr() as *const SERVICE_FAILURE_ACTIONS_FLAG);
            r.on_non_crash = f.fFailureActionsOnNonCrashFailures != 0;
        }
    }
    Ok(p)
}

/// Services dont dépend directement `name` (groupes d'ordre de chargement ignorés).
pub fn config_deps(name: &str) -> Vec<String> {
    let Ok(h) = open_for(name, SERVICE_QUERY_CONFIG) else { return Vec::new() };
    unsafe {
        let mut needed = 0u32;
        QueryServiceConfigW(h.0, null_mut(), 0, &mut needed);
        if needed == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u64; (needed as usize + 7) / 8];
        if QueryServiceConfigW(
            h.0,
            buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
            (buf.len() * 8) as u32,
            &mut needed,
        ) == 0
        {
            return Vec::new();
        }
        let c = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
        multisz(c.lpDependencies).into_iter().collect()
    }
}

/// Services qui dépendent de `name` (directement ou non).
pub fn dependents(name: &str) -> Vec<String> {
    let Ok(scm) = open_scm(SC_MANAGER_CONNECT) else { return Vec::new() };
    let Ok(h) = open_service(&scm, name, SERVICE_ENUMERATE_DEPENDENTS) else { return Vec::new() };
    unsafe {
        let (mut needed, mut returned) = (0u32, 0u32);
        EnumDependentServicesW(h.0, SERVICE_STATE_ALL, null_mut(), 0, &mut needed, &mut returned);
        if needed == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u64; (needed as usize + 7) / 8];
        if EnumDependentServicesW(
            h.0,
            SERVICE_STATE_ALL,
            buf.as_mut_ptr() as *mut ENUM_SERVICE_STATUSW,
            (buf.len() * 8) as u32,
            &mut needed,
            &mut returned,
        ) == 0
        {
            return Vec::new();
        }
        let items = buf.as_ptr() as *const ENUM_SERVICE_STATUSW;
        (0..returned as usize).map(|i| wstr((*items.add(i)).lpServiceName)).collect()
    }
}

/// Démarre le service avec des arguments (champ « Paramètres de démarrage »).
pub fn start_args(name: &str, args: &[String]) -> Result<(), String> {
    let h = open_for(name, SERVICE_START | SERVICE_QUERY_STATUS)?;
    let w: Vec<Vec<u16>> = args.iter().map(|a| wide(a)).collect();
    let ptrs: Vec<*const u16> = w.iter().map(|v| v.as_ptr()).collect();
    let argv = if ptrs.is_empty() { null() } else { ptrs.as_ptr() };
    if unsafe { StartServiceW(h.0, ptrs.len() as u32, argv) } == 0 {
        return Err(err_msg(unsafe { GetLastError() }));
    }
    wait_state(&h, ST_RUNNING, 30_000);
    Ok(())
}

/// Applique les différences entre `old` et `new` (type de démarrage, compte, récupération).
pub fn apply(old: &Props, new: &Props, password: &str) -> Result<(), String> {
    if old.start_kind != new.start_kind {
        set_start_kind(&new.name, new.start_kind)?;
    }

    let eff_interactive = new.interactive && new.local_system;
    let account_changed = old.local_system != new.local_system || old.account != new.account || !password.is_empty();
    let type_changed = (old.interactive) != eff_interactive;

    if account_changed || type_changed {
        let h = open_for(&new.name, SERVICE_CHANGE_CONFIG)?;
        let svc_type = if type_changed {
            let base = old.svc_type & !0x100;
            if eff_interactive { base | 0x100 } else { base }
        } else {
            SERVICE_NO_CHANGE
        };
        let mut acc_w: Vec<u16> = Vec::new();
        let mut pw_w: Vec<u16> = Vec::new();
        let (acc_p, pw_p) = if account_changed {
            acc_w = wide(if new.local_system { "LocalSystem" } else { &new.account });
            pw_w = wide(password);
            (acc_w.as_ptr(), if new.local_system { null() } else { pw_w.as_ptr() })
        } else {
            (null(), null())
        };
        let ok = unsafe {
            ChangeServiceConfigW(
                h.0,
                svc_type,
                SERVICE_NO_CHANGE,
                SERVICE_NO_CHANGE,
                null(),
                null(),
                null_mut(),
                null(),
                acc_p,
                pw_p,
                null(),
            )
        };
        let _ = (&acc_w, &pw_w);
        if ok == 0 {
            return Err(err_msg(unsafe { GetLastError() }));
        }
    }

    if old.recovery != new.recovery {
        let h = open_for(&new.name, SERVICE_CHANGE_CONFIG | SERVICE_START)?;
        let r = &new.recovery;
        let mut acts: Vec<SC_ACTION> = r
            .actions
            .iter()
            .map(|&t| SC_ACTION {
                Type: t as _,
                Delay: match t {
                    0 => 0,
                    1 => r.restart_minutes * 60_000,
                    _ => 60_000,
                },
            })
            .collect();
        let mut cmd = wide(&join_command(r));
        unsafe {
            let mut fa = SERVICE_FAILURE_ACTIONSW {
                dwResetPeriod: r.reset_days * 86_400,
                lpRebootMsg: null_mut(),
                lpCommand: cmd.as_mut_ptr(),
                cActions: acts.len() as u32,
                lpsaActions: acts.as_mut_ptr(),
            };
            if ChangeServiceConfig2W(
                h.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                &mut fa as *mut _ as *mut core::ffi::c_void,
            ) == 0
            {
                return Err(err_msg(GetLastError()));
            }
            let mut flag = SERVICE_FAILURE_ACTIONS_FLAG { fFailureActionsOnNonCrashFailures: r.on_non_crash as i32 };
            if ChangeServiceConfig2W(
                h.0,
                SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
                &mut flag as *mut _ as *mut core::ffi::c_void,
            ) == 0
            {
                return Err(err_msg(GetLastError()));
            }
        }
    }
    Ok(())
}


// ───────────────────────── signature numérique ─────────────────────────

/// Extrait le chemin de l'exécutable d'une ligne de commande de service.
pub fn exe_of(cmd: &str) -> String {
    let c = cmd.trim();
    if let Some(rest) = c.strip_prefix('"') {
        if let Some(e) = rest.find('"') {
            return rest[..e].to_string();
        }
    }
    let lc = c.to_ascii_lowercase();
    if let Some(i) = lc.find(".exe") {
        return c[..i + 4].to_string();
    }
    c.split(' ').next().unwrap_or("").to_string()
}

const SIG_SCRIPT: &str = r##"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$exe = [Environment]::ExpandEnvironmentVariables($env:SVC_EXE)
$name = $env:SVC_NAME
# Services hébergés par svchost : le vrai code est dans la DLL déclarée dans Parameters\ServiceDll.
$dll = $null
foreach ($n in @($name, ($name -replace '_[0-9A-Fa-f]{4,8}$', ''))) {
  try {
    $v = (Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$n\Parameters" -Name ServiceDll -ErrorAction Stop).ServiceDll
    if ($v) { $dll = [Environment]::ExpandEnvironmentVariables($v); break }
  } catch {}
}
if ($dll) { $p = $dll; $kind = 'Bibliothèque (DLL) du service' } else { $p = $exe; $kind = 'Exécutable du service' }
"Fichier`t$p"
"Type de fichier`t$kind"
if ($dll) { "Hébergé par`t$exe" }
if (-not (Test-Path -LiteralPath $p)) { "État`tFichier introuvable"; exit }
$s = Get-AuthenticodeSignature -LiteralPath $p
$k = [string]$s.Status
$st = switch ($k) {
  'Valid' { 'Signature valide' }
  'NotSigned' { 'Aucune signature numérique' }
  'HashMismatch' { 'Fichier modifié après la signature (signature invalide)' }
  'NotTrusted' { 'Signature non approuvée' }
  'UnknownError' { 'Signature non vérifiable' }
  default { $k }
}
"État`t$st"
$ty = [string]$s.SignatureType
if ($ty -eq 'Authenticode') { "Type de signature`tAuthenticode (intégrée au fichier)" }
elseif ($ty -eq 'Catalog') { "Type de signature`tCatalogue Windows (signature hors fichier)" }
$c = $s.SignerCertificate
if ($c) {
  "Nom du signataire`t$($c.GetNameInfo('SimpleName', $false))"
  "Émetteur`t$($c.GetNameInfo('SimpleName', $true))"
  "Certificat valide à partir du`t$($c.NotBefore.ToString('dd/MM/yyyy HH:mm'))"
  "Certificat valide jusqu’au`t$($c.NotAfter.ToString('dd/MM/yyyy HH:mm'))"
  "Empreinte`t$($c.Thumbprint)"
}
$t = $s.TimeStamperCertificate
if ($t) { "Horodatage`t$($t.GetNameInfo('SimpleName', $false))" }
"##;

/// Lit la signature Authenticode de l'exécutable du service (appelé uniquement à la demande).
pub fn signature(name: &str, cmd: &str) -> Result<Vec<(String, String)>, String> {
    use std::os::windows::process::CommandExt;
    let exe = exe_of(cmd);
    if exe.is_empty() {
        return Err("Fichier exécutable introuvable.".into());
    }
    let file = std::env::temp_dir().join(format!("services-rs-sig-{}.ps1", std::process::id()));
    let mut data = vec![0xEF, 0xBB, 0xBF];
    data.extend_from_slice(SIG_SCRIPT.as_bytes());
    std::fs::write(&file, data).map_err(|e| format!("Écriture impossible : {e}"))?;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&file)
        .env("SVC_EXE", &exe)
        .env("SVC_NAME", name)
        .creation_flags(0x0800_0000)
        .output();
    let _ = std::fs::remove_file(&file);
    let out = out.map_err(|e| format!("PowerShell indisponible : {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut rows = Vec::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('\t') {
            if k == "ERR" {
                return Err(v.trim().to_string());
            }
            rows.push((k.to_string(), v.trim().to_string()));
        }
    }
    if rows.is_empty() {
        return Err("Impossible de lire la signature numérique.".into());
    }
    Ok(rows)
}


// ───────────────────────── arbre de dépendances ─────────────────────────

#[derive(Clone, Debug, Default)]
pub struct DepNode {
    pub name: String,
    pub is_group: bool,
    pub children: Vec<DepNode>,
}

const MAX_DEPTH: usize = 8;
const MAX_NODES: usize = 400;

fn build_deps(name: &str, depth: usize, path: &mut Vec<String>, budget: &mut usize) -> Vec<DepNode> {
    if depth >= MAX_DEPTH {
        return Vec::new();
    }
    let mut out = Vec::new();
    for d in config_deps(name) {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        if let Some(g) = d.strip_prefix('+') {
            out.push(DepNode { name: g.to_string(), is_group: true, children: Vec::new() });
            continue;
        }
        let lc = d.to_lowercase();
        let children = if path.contains(&lc) {
            Vec::new()
        } else {
            path.push(lc);
            let c = build_deps(&d, depth + 1, path, budget);
            path.pop();
            c
        };
        out.push(DepNode { name: d, is_group: false, children });
    }
    out
}

/// Arbre des services dont `name` dépend (récursif, groupes d'ordre de chargement en feuilles).
pub fn dep_tree(name: &str) -> Vec<DepNode> {
    let mut budget = MAX_NODES;
    build_deps(name, 0, &mut vec![name.to_lowercase()], &mut budget)
}

fn build_dependents(name: &str, depth: usize, path: &mut Vec<String>, budget: &mut usize) -> Vec<DepNode> {
    if depth >= MAX_DEPTH {
        return Vec::new();
    }
    let mut out = Vec::new();
    for d in dependents(name) {
        if *budget == 0 {
            break;
        }
        // On ne garde que les dépendants directs ; les autres apparaissent plus bas dans l'arbre.
        if !config_deps(&d).iter().any(|x| x.eq_ignore_ascii_case(name)) {
            continue;
        }
        *budget -= 1;
        let lc = d.to_lowercase();
        let children = if path.contains(&lc) {
            Vec::new()
        } else {
            path.push(lc);
            let c = build_dependents(&d, depth + 1, path, budget);
            path.pop();
            c
        };
        out.push(DepNode { name: d, is_group: false, children });
    }
    out
}

/// Arbre des services qui dépendent de `name`.
pub fn dependents_tree(name: &str) -> Vec<DepNode> {
    let mut budget = MAX_NODES;
    build_dependents(name, 0, &mut vec![name.to_lowercase()], &mut budget)
}
