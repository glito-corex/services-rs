//! Accès natif au gestionnaire de contrôle des services (SCM) de Windows.

use crate::i18n::{tr, trf};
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
    /// Le fichier qui fait tourner le service (exe, ou DLL pour les services svchost) existe sur le disque.
    pub exists: bool,
    /// Service du système Windows (fichier dans C:\\Windows, hors pilotes tiers) et non d'un éditeur tiers.
    pub system: bool,
}

impl ServiceInfo {
    pub fn start_label(&self) -> &'static str {
        match (self.start_type, self.delayed, self.trigger) {
            (2, true, true) => tr("start.auto_delayed_trigger"),
            (2, true, false) => tr("start.auto_delayed"),
            (2, false, true) => tr("start.auto_trigger"),
            (2, false, false) => tr("start.auto"),
            (3, _, true) => tr("start.manual_trigger"),
            (3, _, false) => tr("start.manual"),
            (4, _, _) => tr("start.disabled"),
            (0, _, _) => tr("start.boot"),
            (1, _, _) => tr("start.system"),
            _ => "?",
        }
    }
}

pub fn state_label(state: u32) -> &'static str {
    match state {
        4 => tr("state.running"),
        7 => tr("state.paused"),
        2 => tr("state.starting"),
        3 => tr("state.stopping"),
        5 => tr("state.resuming"),
        6 => tr("state.pausing"),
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
            StartKind::Auto => tr("start.auto"),
            StartKind::AutoDelayed => tr("start.auto_delayed"),
            StartKind::Manual => tr("start.manual"),
            StartKind::Disabled => tr("start.disabled"),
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
        tr("account.local_system").into()
    } else if l == "nt authority\\localservice" {
        tr("account.local_service").into()
    } else if l == "nt authority\\networkservice" {
        tr("account.network_service").into()
    } else {
        a.to_owned()
    }
}

pub fn err_msg(code: u32) -> String {
    match code {
        5 => tr("err.access_denied").into(),
        1051 => tr("err.dependents").into(),
        1053 => tr("err.timeout").into(),
        1056 => tr("err.already_running").into(),
        1058 => tr("err.disabled").into(),
        1060 => tr("err.not_found").into(),
        1062 => tr("err.not_started").into(),
        c => trf("err.generic", &[("code", &c.to_string())]),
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
        exists: true,
        ..Default::default()
    };
    if let Some(scm) = scm {
        if let Ok(h) = open_service(scm, &r.name, SERVICE_QUERY_CONFIG) {
            unsafe { fill_config(&h, &mut info) };
            if !info.path.is_empty() {
                let target = target_path(&info.name, &info.path);
                info.exists = target.is_empty() || std::path::Path::new(&target).exists();
                info.system = is_windows_file(&target);
            }
        }
    }
    localize(&r.name, &mut info.display, &mut info.description);
    info.display_lc = info.display.to_lowercase();
    info.key = format!("{} {} {}", info.display_lc, info.name.to_lowercase(), info.description.to_lowercase());
    info
}

fn fill_chunk(chunk: &[Raw]) -> Vec<ServiceInfo> {
    apply_thread_ui_language();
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
    apply_thread_ui_language();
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
        localize(name, &mut p.display, &mut p.description);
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

function Read-Tlv($d, [ref]$p) {
  $tag = $d[$p.Value]; $p.Value++
  $l = [int]$d[$p.Value]; $p.Value++
  if ($l -ge 0x80) {
    $n = $l -band 0x7F; $l = 0
    for ($i = 0; $i -lt $n; $i++) { $l = ($l -shl 8) -bor [int]$d[$p.Value]; $p.Value++ }
  }
  [pscustomobject]@{ Tag = $tag; Start = $p.Value; Len = $l }
}

# Date réelle de l'horodatage (contre-signature classique ou RFC 3161).
function Get-TsFromCms($cms) {
  foreach ($si in $cms.SignerInfos) {
    foreach ($cs in $si.CounterSignerInfos) {
      foreach ($a in $cs.SignedAttributes) {
        if ($a.Oid.Value -eq '1.2.840.113549.1.9.5') {
          $t = New-Object System.Security.Cryptography.Pkcs.Pkcs9SigningTime -ArgumentList @(,$a.Values[0].RawData)
          return $t.SigningTime
        }
      }
    }
    foreach ($ua in $si.UnsignedAttributes) {
      if ($ua.Oid.Value -eq '1.3.6.1.4.1.311.3.3.1') {
        $ts = New-Object System.Security.Cryptography.Pkcs.SignedCms
        $ts.Decode($ua.Values[0].RawData)
        $d = $ts.ContentInfo.Content
        $pos = 0
        $null = Read-Tlv $d ([ref]$pos)
        for ($i = 0; $i -lt 4; $i++) { $c = Read-Tlv $d ([ref]$pos); $pos = $c.Start + $c.Len }
        $g = Read-Tlv $d ([ref]$pos)
        if ($g.Tag -eq 0x18) {
          $str = [Text.Encoding]::ASCII.GetString($d, $g.Start, $g.Len)
          $st = [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal
          $dt = [datetime]::ParseExact($str.Substring(0, 14), 'yyyyMMddHHmmss', [Globalization.CultureInfo]::InvariantCulture, $st)
          return $dt.ToLocalTime()
        }
      }
    }
  }
  return $null
}

function Get-EmbeddedCms($p) {
  $b = [IO.File]::ReadAllBytes($p)
  if ($b.Length -lt 512 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { return $null }
  $pe = [BitConverter]::ToInt32($b, 0x3C)
  $magic = [BitConverter]::ToUInt16($b, $pe + 24)
  $dd = $pe + 24 + $(if ($magic -eq 0x20B) { 112 } else { 96 })
  $off = [int][BitConverter]::ToUInt32($b, $dd + 32)
  $len = [BitConverter]::ToUInt32($b, $dd + 36)
  if ($off -eq 0 -or $len -lt 8) { return $null }
  $wl = [int][BitConverter]::ToUInt32($b, $off)
  $der = New-Object byte[] ($wl - 8)
  [Array]::Copy($b, $off + 8, $der, 0, $wl - 8)
  $cms = New-Object System.Security.Cryptography.Pkcs.SignedCms
  $cms.Decode($der)
  return $cms
}

$catSrc = @'
using System;
using System.Runtime.InteropServices;
public static class CatFinder {
  [DllImport("wintrust.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern bool CryptCATAdminAcquireContext2(out IntPtr h, IntPtr sub, string alg, IntPtr pol, uint flags);
  [DllImport("wintrust.dll", SetLastError=true)] static extern bool CryptCATAdminCalcHashFromFileHandle2(IntPtr adm, IntPtr file, ref uint cb, byte[] hash, uint flags);
  [DllImport("wintrust.dll", SetLastError=true)] static extern IntPtr CryptCATAdminEnumCatalogFromHash(IntPtr adm, byte[] hash, uint cb, uint flags, ref IntPtr prev);
  [DllImport("wintrust.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern bool CryptCATCatalogInfoFromContext(IntPtr cat, ref CATALOG_INFO info, uint flags);
  [DllImport("wintrust.dll")] static extern bool CryptCATAdminReleaseCatalogContext(IntPtr adm, IntPtr cat, uint flags);
  [DllImport("wintrust.dll")] static extern bool CryptCATAdminReleaseContext(IntPtr adm, uint flags);
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
  struct CATALOG_INFO { public uint cbStruct; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=260)] public string file; }
  public static string Find(string path) {
    foreach (string alg in new string[] { "SHA256", null }) {
      IntPtr adm;
      if (!CryptCATAdminAcquireContext2(out adm, IntPtr.Zero, alg, IntPtr.Zero, 0)) continue;
      try {
        using (var fs = new System.IO.FileStream(path, System.IO.FileMode.Open, System.IO.FileAccess.Read, System.IO.FileShare.ReadWrite | System.IO.FileShare.Delete)) {
          IntPtr fh = fs.SafeFileHandle.DangerousGetHandle();
          uint n = 0;
          CryptCATAdminCalcHashFromFileHandle2(adm, fh, ref n, null, 0);
          if (n == 0) continue;
          byte[] h = new byte[n];
          if (!CryptCATAdminCalcHashFromFileHandle2(adm, fh, ref n, h, 0)) continue;
          IntPtr prev = IntPtr.Zero;
          IntPtr ci = CryptCATAdminEnumCatalogFromHash(adm, h, n, 0, ref prev);
          if (ci == IntPtr.Zero) continue;
          CATALOG_INFO info = new CATALOG_INFO();
          info.cbStruct = (uint)Marshal.SizeOf(typeof(CATALOG_INFO));
          string res = null;
          if (CryptCATCatalogInfoFromContext(ci, ref info, 0)) res = info.file;
          CryptCATAdminReleaseCatalogContext(adm, ci, 0);
          if (res != null) return res;
        }
      } finally { CryptCATAdminReleaseContext(adm, 0); }
    }
    return null;
  }
}
'@

# Services hébergés par svchost : le vrai code est dans la DLL déclarée dans Parameters\ServiceDll.
$dll = $null
foreach ($n in @($name, ($name -replace '_[0-9A-Fa-f]{4,8}$', ''))) {
  try {
    $v = (Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$n\Parameters" -Name ServiceDll -ErrorAction Stop).ServiceDll
    if ($v) { $dll = [Environment]::ExpandEnvironmentVariables($v); break }
  } catch {}
}
if ($dll) { $p = $dll; $kind = 'dll' } else { $p = $exe; $kind = 'exe' }
"file`t$p"
"kind`t$kind"
if ($dll) { "host`t$exe" }
if (-not (Test-Path -LiteralPath $p)) { "state`tmissing"; exit }
$s = Get-AuthenticodeSignature -LiteralPath $p
$k = [string]$s.Status
$st = switch ($k) {
  'Valid' { 'valid' }
  'NotSigned' { 'unsigned' }
  'HashMismatch' { 'hash_mismatch' }
  'NotTrusted' { 'untrusted' }
  default { 'unknown' }
}
"state`t$st"
$ty = [string]$s.SignatureType
if ($ty -eq 'Authenticode') { "sigtype`tauthenticode" }
elseif ($ty -eq 'Catalog') { "sigtype`tcatalog" }
$c = $s.SignerCertificate
if ($c) {
  "signer`t$($c.GetNameInfo('SimpleName', $false))"
  "issuer`t$($c.GetNameInfo('SimpleName', $true))"
  "cert_from`t$($c.NotBefore.ToString('dd/MM/yyyy HH:mm'))"
  "cert_to`t$($c.NotAfter.ToString('dd/MM/yyyy HH:mm'))"
  "thumb`t$($c.Thumbprint)"
}
$tsDate = $null
try {
  Add-Type -AssemblyName System.Security
  if ($ty -eq 'Authenticode') {
    $cms = Get-EmbeddedCms $p
    if ($cms) { $tsDate = Get-TsFromCms $cms }
  } elseif ($ty -eq 'Catalog') {
    Add-Type -TypeDefinition $catSrc
    $cat = [CatFinder]::Find($p)
    if ($cat) {
      $cms = New-Object System.Security.Cryptography.Pkcs.SignedCms
      $cms.Decode([IO.File]::ReadAllBytes($cat))
      $tsDate = Get-TsFromCms $cms
    }
  }
} catch {}
if ($tsDate) { "timestamp`t$($tsDate.ToString('dd/MM/yyyy HH:mm:ss'))" }
$t = $s.TimeStamperCertificate
if ($t) { "tsa`t$($t.GetNameInfo('SimpleName', $false))" }
"##;

/// Lit la signature Authenticode de l'exécutable du service (appelé uniquement à la demande).
pub fn signature(name: &str, cmd: &str) -> Result<Vec<(String, String)>, String> {
    use std::os::windows::process::CommandExt;
    let exe = exe_of(cmd);
    if exe.is_empty() {
        return Err(tr("sig.err_no_file").into());
    }
    let file = std::env::temp_dir().join(format!("hyperservices-sig-{}.ps1", std::process::id()));
    let mut data = vec![0xEF, 0xBB, 0xBF];
    data.extend_from_slice(SIG_SCRIPT.as_bytes());
    std::fs::write(&file, data).map_err(|e| trf("err.write", &[("error", &e.to_string())]))?;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&file)
        .env("SVC_EXE", &exe)
        .env("SVC_NAME", name)
        .creation_flags(0x0800_0000)
        .output();
    let _ = std::fs::remove_file(&file);
    let out = out.map_err(|e| trf("sig.err_powershell", &[("error", &e.to_string())]))?;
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
        return Err(tr("sig.err_read").into());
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


// ───────────────────────── langue des noms et descriptions ─────────────────────────

static UI_TAG: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

/// Langue (étiquette Windows, ex. "en-US") dans laquelle résoudre les textes des services quand Windows les fournit.
pub fn set_ui_language(tag: &str) {
    if let Ok(mut g) = UI_TAG.write() {
        *g = tag.to_string();
    }
}

/// Applique la langue choisie au thread courant (puis les langues de l'utilisateur en repli).
fn apply_thread_ui_language() {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, SetThreadPreferredUILanguages};
    let tag = UI_TAG.read().map(|g| g.clone()).unwrap_or_default();
    if tag.is_empty() {
        return;
    }
    let mut buf: Vec<u16> = tag.encode_utf16().collect();
    buf.push(0);
    // Langues d'interface de l'utilisateur, en repli si la langue choisie n'existe pas pour une ressource.
    let (mut n, mut len) = (0u32, 0u32);
    unsafe { GetUserPreferredUILanguages(0x8, &mut n, null_mut(), &mut len) };
    let mut fallback = vec![0u16; len as usize];
    if len > 0 && unsafe { GetUserPreferredUILanguages(0x8, &mut n, fallback.as_mut_ptr(), &mut len) } != 0 {
        buf.extend(fallback);
    } else {
        buf.push(0);
    }
    let mut count = 0u32;
    unsafe { SetThreadPreferredUILanguages(0x8, buf.as_ptr(), &mut count) };
}

/// Nom et description affichés : ressource Windows dans la langue choisie si elle existe, puis fichier de traduction.
fn localize(name: &str, display: &mut String, description: &mut String) {
    if let Some(raw) = reg_value(&format!("SYSTEM\\CurrentControlSet\\Services\\{name}"), "DisplayName") {
        if raw.starts_with('@') {
            let r = resolve_indirect(&raw);
            if !r.is_empty() {
                *display = r;
            }
        }
    }
    if let Some(t) = crate::i18n::service_text(name, "display") {
        *display = t.to_string();
    }
    if let Some(t) = crate::i18n::service_text(name, "description") {
        *description = t.to_string();
    }
}

// ───────────────────────── existence du fichier du service ─────────────────────────

fn expand_env(s: &str) -> String {
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    let src = wide(s);
    let n = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), null_mut(), 0) };
    if n == 0 {
        return s.to_owned();
    }
    let mut buf = vec![0u16; n as usize];
    let n2 = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), n) };
    if n2 == 0 || n2 > n {
        return s.to_owned();
    }
    String::from_utf16_lossy(&buf[..(n2 as usize).saturating_sub(1)])
}

/// "CaptureService_1e1aff" -> "CaptureService" (services utilisateur : la config est sur le modèle).
pub fn template_name(name: &str) -> Option<String> {
    let (head, tail) = name.rsplit_once('_')?;
    if (4..=8).contains(&tail.len()) && tail.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(head.to_string())
    } else {
        None
    }
}

/// Valeur texte (REG_SZ / REG_EXPAND_SZ, variables d'environnement développées) de HKLM\<subkey>.
fn reg_value(subkey: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::*;
    let key = wide(subkey);
    let val = wide(value);
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), val.as_ptr(), flags, null_mut(), null_mut(), &mut size) };
    if r != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u16; size as usize / 2 + 2];
    let mut size2 = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            val.as_ptr(),
            flags,
            null_mut(),
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut size2,
        )
    };
    if r != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let out = String::from_utf16_lossy(&buf[..end]);
    if out.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// DLL déclarée par un service hébergé par svchost (Parameters\ServiceDll).
fn reg_service_dll(name: &str) -> Option<String> {
    let mut names = vec![name.to_string()];
    names.extend(template_name(name));
    names
        .iter()
        .find_map(|n| reg_value(&format!("SYSTEM\\CurrentControlSet\\Services\\{n}\\Parameters"), "ServiceDll"))
}

/// Fichier qui fait réellement tourner le service (DLL pour svchost, sinon l'exécutable), variables d'environnement résolues.
fn target_path(name: &str, cmd: &str) -> String {
    let target = reg_service_dll(name).unwrap_or_else(|| exe_of(cmd));
    expand_env(target.trim())
}

/// Heuristique « service Windows » : le fichier est dans le dossier Windows (hors DriverStore, où vivent
/// les services des pilotes tiers) ou dans un dossier Program Files propre à Windows (Defender…).
fn is_windows_file(path: &str) -> bool {
    let t = path.replace('/', "\\").to_lowercase();
    if t.is_empty() {
        return false;
    }
    let root = expand_env("%SystemRoot%").to_lowercase();
    let root = format!("{}\\", root.trim_end_matches('\\'));
    if t.starts_with(&root) {
        return !(t.contains("\\driverstore\\") || t.contains("\\temp\\"));
    }
    if t.contains("\\program files") {
        return [
            "\\windows defender\\",
            "\\windows defender advanced threat protection\\",
            "\\windows security\\",
            "\\windows media player\\",
            "\\windows nt\\",
            "\\windowspowershell\\",
            "\\microsoft update health tools\\",
        ]
        .iter()
        .any(|d| t.contains(d));
    }
    false
}
