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
/// Traductions des noms/descriptions de services : code de langue -> ("nomdeservice.display|description" -> texte).
static SERVICE_TEXTS: OnceLock<HashMap<String, HashMap<String, String>>> = OnceLock::new();

const BUILTIN: [&str; 3] = [
    include_str!("../locales/fr.json"),
    include_str!("../locales/en.json"),
    include_str!("../locales/de.json"),
];

fn parse(text: &str) -> Option<Lang> {
    let mut map: HashMap<String, String> = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let code = map.remove("_language_code")?;
    let name = map.remove("_language_name")?;
    Some(Lang { code, name, map })
}

/// Lit `locales/services.<code>.json` (à côté de l'exe) : clés plates `"nomduservice.display"` / `"nomduservice.description"`.
fn load_service_texts() -> HashMap<String, HashMap<String, String>> {
    let mut all = HashMap::new();
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("locales"))) else {
        return all;
    };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        let Some(stem) = path.file_stem().and_then(|x| x.to_str()) else { continue };
        let Some(code) = stem.strip_prefix("services.") else { continue };
        if path.extension().map_or(true, |x| x != "json") {
            continue;
        }
        let Some(text) = std::fs::read_to_string(&path).ok() else { continue };
        let Ok(map) = serde_json::from_str::<HashMap<String, String>>(text.trim_start_matches('\u{feff}')) else { continue };
        let map = map
            .into_iter()
            .filter(|(k, _)| !k.starts_with('_'))
            .map(|(k, v)| (k.to_lowercase(), v))
            .collect();
        all.insert(code.to_lowercase(), map);
    }
    all
}

/// Texte traduit (fichier `services.<langue>.json`) pour le nom ou la description d'un service.
pub fn service_text(name: &str, field: &str) -> Option<&'static str> {
    let map = SERVICE_TEXTS.get()?.get(current_code())?;
    let lname = name.to_lowercase();
    let mut v = map.get(&format!("{lname}.{field}"));
    if v.is_none() {
        // Services utilisateur : "CaptureService_1e1aff" -> modèle "captureservice".
        if let Some(t) = crate::scm::template_name(&lname) {
            v = map.get(&format!("{t}.{field}"));
        }
    }
    v.map(|s| s.as_str())
}

/// Étiquette de langue Windows (BCP 47) correspondant à la langue de l'application.
pub fn windows_tag() -> String {
    match current_code() {
        "en" => "en-US",
        "fr" => "fr-FR",
        "de" => "de-DE",
        "es" => "es-ES",
        "it" => "it-IT",
        "pt" => "pt-PT",
        "nl" => "nl-NL",
        "pl" => "pl-PL",
        "ru" => "ru-RU",
        "tr" => "tr-TR",
        "ja" => "ja-JP",
        "ko" => "ko-KR",
        "zh" => "zh-CN",
        "ar" => "ar-SA",
        "sv" => "sv-SE",
        "cs" => "cs-CZ",
        "uk" => "uk-UA",
        other => other,
    }
    .to_string()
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

/// Langue « Auto » : celle demandée (RustyFiles), sinon celle de Windows, sinon l'anglais.
fn auto_pick(langs: &[Lang], auto: Option<&str>) -> usize {
    let find = |code: &str| langs.iter().position(|l| l.code == code);
    auto.and_then(|c| find(c))
        .or_else(|| system_code().and_then(|c| find(&c)))
        .or_else(|| find("en"))
        .unwrap_or(0)
}

/// Repasse en mode « Auto » sans redémarrer.
pub fn use_auto(auto: Option<&str>) {
    if let Some(l) = LANGS.get() {
        CURRENT.store(auto_pick(l, auto), Ordering::Relaxed);
    }
}

/// Charge les langues et choisit la langue courante : celle enregistrée, sinon « Auto ».
pub fn init(saved: Option<&str>, auto: Option<&str>) {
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

    SERVICE_TEXTS.get_or_init(load_service_texts);

    let pick = saved
        .and_then(|c| langs.iter().position(|l| l.code == c))
        .unwrap_or_else(|| auto_pick(&langs, auto));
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
