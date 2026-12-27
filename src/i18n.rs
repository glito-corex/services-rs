//! Internationalisation.
//!
//! Les textes vivent dans `locales/<code>.json` : un fichier JSON plat (clé -> texte), identique pour
//! toutes les langues. `fr.json` et `en.json` sont intégrés à l'exécutable ; tout autre `<code>.json`
//! placé dans un dossier `locales/` à côté de l'exe est chargé au démarrage (sans recompiler).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

struct Lang {
    code: String,
    name: String,
    map: HashMap<String, String>,
}

static LANGS: OnceLock<Vec<Lang>> = OnceLock::new();
static CURRENT: AtomicUsize = AtomicUsize::new(0);

const BUILTIN: [&str; 2] = [include_str!("../locales/fr.json"), include_str!("../locales/en.json")];

fn parse(text: &str) -> Option<Lang> {
    let mut map: HashMap<String, String> = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let code = map.remove("_language_code")?;
    let name = map.remove("_language_name")?;
    Some(Lang { code, name, map })
}

fn system_code() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 1 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..(n as usize) - 1]);
    Some(s.split(['-', '_']).next()?.to_lowercase())
}

/// Charge les langues et choisit la langue courante : celle enregistrée, sinon celle de Windows, sinon l'anglais.
pub fn init(saved: Option<&str>) {
    let mut langs: Vec<Lang> = BUILTIN.iter().filter_map(|t| parse(t)).collect();

    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("locales"))) {
        let mut extra: Vec<Lang> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().map_or(false, |x| x == "json"))
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .filter_map(|t| parse(&t))
            .collect();
        extra.sort_by(|a, b| a.code.cmp(&b.code));
        for l in extra {
            match langs.iter().position(|x| x.code == l.code) {
                Some(i) => langs[i] = l,
                None => langs.push(l),
            }
        }
    }

    let find = |code: &str| langs.iter().position(|l| l.code == code);
    let pick = saved
        .and_then(|c| find(c))
        .or_else(|| system_code().and_then(|c| find(&c)))
        .or_else(|| find("en"))
        .unwrap_or(0);
    CURRENT.store(pick, Ordering::Relaxed);
    let _ = LANGS.set(langs);
}

fn lookup(key: &str) -> Option<&'static str> {
    let langs = LANGS.get()?;
    let cur = langs.get(CURRENT.load(Ordering::Relaxed))?;
    if let Some(v) = cur.map.get(key) {
        return Some(v.as_str());
    }
    // Clé absente d'une traduction incomplète : repli sur l'anglais.
    langs.iter().find(|l| l.code == "en")?.map.get(key).map(|s| s.as_str())
}

/// Texte traduit pour `key` (la clé elle-même si elle est introuvable).
pub fn tr(key: &'static str) -> &'static str {
    lookup(key).unwrap_or(key)
}

/// Comme `tr`, en remplaçant les `{nom}` par les valeurs données.
pub fn trf(key: &'static str, args: &[(&str, &str)]) -> String {
    let mut s = tr(key).to_string();
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

/// Langues disponibles : (code, nom affiché).
pub fn languages() -> Vec<(&'static str, &'static str)> {
    LANGS.get().map_or_else(Vec::new, |l| l.iter().map(|x| (x.code.as_str(), x.name.as_str())).collect())
}

pub fn current_code() -> &'static str {
    LANGS
        .get()
        .and_then(|l| l.get(CURRENT.load(Ordering::Relaxed)))
        .map_or("", |l| l.code.as_str())
}

pub fn set_language(code: &str) -> bool {
    match LANGS.get().and_then(|l| l.iter().position(|x| x.code == code)) {
        Some(i) => {
            CURRENT.store(i, Ordering::Relaxed);
            true
        }
        None => false,
    }
}
