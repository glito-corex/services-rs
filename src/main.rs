#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("HyperServices ne fonctionne que sous Windows.");

#[cfg(windows)]
mod i18n;
#[cfg(windows)]
mod scm;

#[cfg(windows)]
mod app {
    use crate::i18n::{self, tr, trf};
    use crate::scm::{self, ServiceInfo, StartKind};
    use eframe::egui;
    use egui_extras::{Column, TableBuilder};
    use std::collections::HashMap;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::Duration;

    enum Msg {
        Loaded(Result<Vec<ServiceInfo>, String>),
        States(Vec<(String, u32, u32)>),
        Done { label: String, res: Result<(), String> },
        PropsLoaded(String, Result<(scm::Props, Vec<scm::DepNode>, Vec<scm::DepNode>), String>),
        Applied { res: Result<(), String>, close: bool },
        SigLoaded(String, Result<Vec<(String, String)>, String>),
        Look(Look),
    }

    /// Fenêtre « Propriétés de … » d'un service.
    #[derive(Default)]
    struct PropsDialog {
        name: String,
        orig: scm::Props,
        cur: scm::Props,
        loaded: bool,
        applying: bool,
        tab: usize,
        password: String,
        confirm: String,
        args: String,
        deps: Vec<scm::DepNode>,
        dependents: Vec<scm::DepNode>,
        error: String,
        sig: Option<Result<Vec<(String, String)>, String>>,
        sig_loading: bool,
        tree_h: [f32; 2],
        copied_at: Option<std::time::Instant>,
    }

    fn full_state(state: u32) -> &'static str {
        match state {
            1 => tr("state.stopped"),
            4 => tr("state.running"),
            _ => scm::state_label(state),
        }
    }

    #[derive(Clone, Copy)]
    enum Action {
        Start,
        Stop,
        Pause,
        Resume,
        Restart,
        SetStart(StartKind),
    }

    impl Action {
        fn op_key(self) -> &'static str {
            match self {
                Action::Start => "op.start",
                Action::Stop => "op.stop",
                Action::Pause => "op.pause",
                Action::Resume => "op.resume",
                Action::Restart => "op.restart",
                Action::SetStart(_) => "op.set_start",
            }
        }
    }

    /// Icône de l'application (icon/icon.png), décodée une seule fois.
    pub fn app_icon() -> Option<std::sync::Arc<egui::IconData>> {
        static ICON: std::sync::OnceLock<Option<std::sync::Arc<egui::IconData>>> = std::sync::OnceLock::new();
        ICON.get_or_init(|| {
            let img = image::load_from_memory(include_bytes!("../icon/icon.png")).ok()?.into_rgba8();
            let (width, height) = img.dimensions();
            Some(std::sync::Arc::new(egui::IconData { rgba: img.into_raw(), width, height }))
        })
        .clone()
    }

    fn load_icon(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<egui::TextureHandle> {
        let mut img = image::load_from_memory(bytes).ok()?.into_rgba8();
        // Les grandes images (ex. 1600 px) sont réduites : affichées à 20 px elles seraient crénelées.
        if img.width() > 64 || img.height() > 64 {
            img = image::imageops::resize(&img, 64, 64, image::imageops::FilterType::Lanczos3);
        }
        let (w, h) = img.dimensions();
        let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
        Some(ctx.load_texture(name, ci, egui::TextureOptions::LINEAR))
    }

    /// Icônes de l'interface (dossier icon/), intégrées à l'exécutable.
    struct Icons {
        refresh: Option<egui::TextureHandle>,
        export: Option<egui::TextureHandle>,
        uac: Option<egui::TextureHandle>,
        copy: Option<egui::TextureHandle>,
        more: Option<egui::TextureHandle>,
        settings: Option<egui::TextureHandle>,
        logo: Option<egui::TextureHandle>,
    }

    impl Icons {
        fn load(ctx: &egui::Context) -> Self {
            Icons {
                refresh: load_icon(ctx, "refresh", include_bytes!("../icon/actualise.png")),
                export: load_icon(ctx, "export", include_bytes!("../icon/export.png")),
                uac: load_icon(ctx, "uac", include_bytes!("../icon/uac.png")),
                copy: load_icon(ctx, "copy", include_bytes!("../icon/copy.png")),
                more: load_icon(ctx, "more", include_bytes!("../icon/more-info.png")),
                settings: load_icon(ctx, "settings", include_bytes!("../icon/settings.png")),
                logo: load_icon(ctx, "logo", include_bytes!("../icon/icon.png")),
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Scope {
        All,
        WindowsOnly,
        ThirdPartyOnly,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Page {
        Services,
        Settings,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SettingsTab {
        Language,
        Appearance,
        About,
        Coffee,
    }

    const LICENSE_TEXT: &str = include_str!(concat!(env!("OUT_DIR"), "/license.txt"));
    const REPO_URL: &str = env!("CARGO_PKG_REPOSITORY");
    const CONTACT_MAIL: &str = "corexinstitut@outlook.fr";
    const KOFI_URL: &str = "https://ko-fi.com/glitocorex";

    /// Apparence choisie dans les paramètres.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Appearance {
        Auto,
        Dark,
        Light,
    }

    impl Appearance {
        fn code(self) -> &'static str {
            match self {
                Appearance::Auto => "auto",
                Appearance::Dark => "dark",
                Appearance::Light => "light",
            }
        }

        fn from_code(s: &str) -> Self {
            match s {
                "dark" => Appearance::Dark,
                "light" => Appearance::Light,
                _ => Appearance::Auto,
            }
        }
    }

    /// Instantané de look.json (version 1) écrit par RustyFiles ; les clés inconnues sont ignorées.
    #[derive(Clone, PartialEq)]
    struct Look {
        theme: String,
        language: Option<String>,
        font: Option<String>,
        text_percent: u32,
        colors: HashMap<String, [u8; 4]>,
    }

    fn parse_hex(s: &str) -> Option<[u8; 4]> {
        let h = s.trim().strip_prefix('#')?;
        let v = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        match h.len() {
            6 => Some([v(0)?, v(2)?, v(4)?, 255]),
            8 => Some([v(0)?, v(2)?, v(4)?, v(6)?]),
            _ => None,
        }
    }

    /// Chemin de look.json : `RUSTYFILES_LOOK`, sinon deux dossiers au-dessus du dossier de l'exe.
    fn look_path() -> Option<std::path::PathBuf> {
        if let Some(p) = std::env::var_os("RUSTYFILES_LOOK") {
            return Some(std::path::PathBuf::from(p));
        }
        let exe = std::env::current_exe().ok()?;
        Some(exe.ancestors().nth(3)?.join("look.json"))
    }

    fn read_look() -> Option<Look> {
        let txt = std::fs::read_to_string(look_path()?).ok()?;
        let v: serde_json::Value = serde_json::from_str(txt.trim_start_matches('\u{feff}')).ok()?;
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty());
        let mut colors = HashMap::new();
        if let Some(o) = v.get("colors").and_then(|c| c.as_object()) {
            for (k, c) in o {
                if let Some(rgba) = c.as_str().and_then(parse_hex) {
                    colors.insert(k.clone(), rgba);
                }
            }
        }
        if let Some(a) = s("accent").as_deref().and_then(parse_hex) {
            colors.entry("accent".to_string()).or_insert(a);
        }
        Some(Look {
            theme: s("theme").unwrap_or_else(|| "dark".to_string()),
            language: s("language"),
            font: s("font"),
            text_percent: v.get("text_percent").and_then(|x| x.as_u64()).map_or(100, |n| n.clamp(50, 200) as u32),
            colors,
        })
    }

    fn lang_code(s: &str) -> Option<String> {
        let c = s.trim().split(['-', '_']).next()?.to_lowercase();
        if c.is_empty() {
            None
        } else {
            Some(c)
        }
    }

    /// Langue passée par RustyFiles : `--lang xx` (sauf `system`), sinon la langue de look.json.
    fn auto_code(look: Option<&Look>) -> Option<String> {
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            let v = if let Some(v) = a.strip_prefix("--lang=") {
                Some(v.to_string())
            } else if a == "--lang" {
                args.next()
            } else {
                None
            };
            if let Some(v) = v {
                if let Some(code) = lang_code(&v).filter(|c| c != "system") {
                    return Some(code);
                }
                break;
            }
        }
        look.and_then(|l| l.language.as_deref()).and_then(lang_code)
    }

    /// Thème demandé au lancement par `--theme` (system, light, dark, black), pour quand look.json est absent.
    fn launch_theme() -> egui::ThemePreference {
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            let v = if let Some(v) = a.strip_prefix("--theme=") {
                Some(v.to_string())
            } else if a == "--theme" {
                args.next()
            } else {
                None
            };
            if let Some(v) = v {
                return match v.as_str() {
                    "light" => egui::ThemePreference::Light,
                    "dark" | "black" => egui::ThemePreference::Dark,
                    _ => egui::ThemePreference::System,
                };
            }
        }
        egui::ThemePreference::System
    }

    /// Superpose `top` (avec sa transparence) sur `base` : donne une couleur opaque.
    fn over(base: [u8; 4], top: [u8; 4]) -> [u8; 4] {
        let a = top[3] as f32 / 255.0;
        let m = |b: u8, t: u8| (b as f32 * (1.0 - a) + t as f32 * a).round() as u8;
        [m(base[0], top[0]), m(base[1], top[1]), m(base[2], top[2]), 255]
    }

    fn col(c: [u8; 4]) -> egui::Color32 {
        egui::Color32::from_rgb(c[0], c[1], c[2])
    }

    /// Octets de la police `name`, d'après le registre des polices de Windows.
    fn system_font(name: &str) -> Option<Vec<u8>> {
        let key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";
        let base = name.trim();
        let mut tries = vec![format!("{base} (TrueType)")];
        for suffix in [" Text", " Display", " Small"] {
            if let Some(b) = base.strip_suffix(suffix) {
                tries.push(format!("{b} (TrueType)"));
            }
        }
        let file = tries.iter().find_map(|v| scm::reg_value(key, v))?;
        let path = std::path::Path::new(&file);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::path::PathBuf::from(std::env::var_os("SystemRoot")?).join("Fonts").join(path)
        };
        let bytes = std::fs::read(full).ok()?;
        // egui s'arrête sur une police illisible : on la vérifie d'abord.
        if bytes.len() > 40_000_000 || ab_glyph::FontVec::try_from_vec(bytes.clone()).is_err() {
            return None;
        }
        Some(bytes)
    }

    /// Applique l'apparence : celle de RustyFiles (look.json) en mode Auto, sinon le thème imposé.
    fn apply_look(ctx: &egui::Context, look: Option<&Look>, mode: Appearance, launch: egui::ThemePreference) {
        use egui::{Stroke, Theme, ThemePreference};
        let follow_look = if mode == Appearance::Auto { look } else { None };
        let pref = match (mode, look) {
            (Appearance::Dark, _) => ThemePreference::Dark,
            (Appearance::Light, _) => ThemePreference::Light,
            (Appearance::Auto, Some(l)) if l.theme == "light" => ThemePreference::Light,
            (Appearance::Auto, Some(_)) => ThemePreference::Dark,
            (Appearance::Auto, None) => launch,
        };
        ctx.set_theme(pref);

        // Base : thème egui par défaut, texte non sélectionnable (un clic sur un libellé sélectionne la ligne).
        let defaults = egui::Style::default();
        let pct = follow_look.map_or(100, |l| l.text_percent) as f32 / 100.0;
        for th in [Theme::Dark, Theme::Light] {
            ctx.style_mut_of(th, |s| {
                s.visuals = if th == Theme::Dark { egui::Visuals::dark() } else { egui::Visuals::light() };
                s.interaction.selectable_labels = false;
                for (ts, base) in &defaults.text_styles {
                    if let Some(f) = s.text_styles.get_mut(ts) {
                        f.size = base.size * pct;
                    }
                }
            });
        }

        // Police.
        let mut defs = egui::FontDefinitions::default();
        if let Some(bytes) = follow_look.and_then(|l| l.font.as_deref()).and_then(system_font) {
            defs.font_data.insert("rf-look".to_string(), egui::FontData::from_owned(bytes).into());
            defs.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "rf-look".to_string());
        }
        ctx.set_fonts(defs);

        // Couleurs de RustyFiles (superposées sur un fond uni : le verre n'est pas reproduit).
        let Some(l) = follow_look else { return };
        let th = if l.theme == "light" { Theme::Light } else { Theme::Dark };
        let base = match l.theme.as_str() {
            "light" => [243, 243, 243, 255],
            "black" => [0, 0, 0, 255],
            _ => [28, 28, 28, 255],
        };
        let c = |k: &str| l.colors.get(k).copied();
        let win = c("window").map_or(base, |w| over(base, w));
        let content = c("content").map_or(win, |w| over(win, w));
        let card = c("card").map_or(content, |w| over(content, w));
        let plain = if th == Theme::Light { [0, 0, 0, 255] } else { [255, 255, 255, 255] };
        let text = c("text").map_or(plain, |t| over(content, t));
        let border = c("border").map_or(card, |t| over(content, t));
        let divider = c("divider").map_or(border, |t| over(content, t));
        let accent = c("accent").map_or([41, 128, 255, 255], |t| over(content, t));
        let hover = c("hover").map_or(card, |t| over(card, t));
        let pressed = c("pressed").map_or(card, |t| over(card, t));
        let selection = c("selection").map_or(card, |t| over(content, t));
        let danger = c("danger").map_or([255, 99, 99, 255], |t| over(content, t));
        ctx.style_mut_of(th, |s| {
            let v = &mut s.visuals;
            v.panel_fill = col(content);
            v.window_fill = col(card);
            v.extreme_bg_color = col(card);
            v.faint_bg_color = col(over(content, [text[0], text[1], text[2], 14]));
            v.window_stroke = Stroke::new(1.0_f32, col(border));
            v.hyperlink_color = col(accent);
            v.error_fg_color = col(danger);
            v.selection.bg_fill = col(selection);
            v.selection.stroke = Stroke::new(1.0_f32, col(accent));
            v.widgets.noninteractive.bg_fill = col(content);
            v.widgets.noninteractive.weak_bg_fill = col(content);
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, col(divider));
            v.widgets.noninteractive.fg_stroke.color = col(text);
            for (w, fill, stroke) in [
                (&mut v.widgets.inactive, card, border),
                (&mut v.widgets.hovered, hover, border),
                (&mut v.widgets.active, pressed, accent),
            ] {
                w.bg_fill = col(fill);
                w.weak_bg_fill = col(fill);
                w.bg_stroke = Stroke::new(1.0_f32, col(stroke));
                w.fg_stroke.color = col(text);
            }
        });
    }

    /// Première ligne non vide du fichier LICENSE embarqué (le nom de la licence).
    fn license_name() -> Option<&'static str> {
        LICENSE_TEXT.lines().map(str::trim).find(|l| !l.is_empty())
    }

    /// Entrée du volet de navigation des paramètres (même rendu que les onglets des propriétés).
    fn nav_item(ui: &mut egui::Ui, cur: &mut SettingsTab, tab: SettingsTab, text: &str) {
        let r = ui
            .add_sized([ui.available_width(), 30.0], egui::SelectableLabel::new(*cur == tab, text))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            *cur = tab;
        }
    }

    /// Réglages enregistrés dans %APPDATA%\HyperServices\settings.ini.
    struct Settings {
        confirm_disable: bool,
        language: Option<String>,
        appearance: Appearance,
    }

    impl Settings {
        fn path() -> Option<std::path::PathBuf> {
            let base = std::env::var_os("APPDATA")?;
            Some(std::path::PathBuf::from(base).join("HyperServices").join("settings.ini"))
        }

        fn load() -> Self {
            let mut st = Settings { confirm_disable: true, language: None, appearance: Appearance::Auto };
            if let Some(txt) = Self::path().and_then(|p| std::fs::read_to_string(p).ok()) {
                for line in txt.lines() {
                    match line.trim().split_once('=') {
                        Some(("confirm_disable", v)) => st.confirm_disable = v.trim() != "false",
                        Some(("appearance", v)) => st.appearance = Appearance::from_code(v.trim()),
                        Some(("language", v)) => {
                            let v = v.trim();
                            st.language = if v.is_empty() || v == "auto" { None } else { Some(v.to_string()) };
                        }
                        _ => {}
                    }
                }
            }
            st
        }

        fn save(&self) {
            if let Some(p) = Self::path() {
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let mut txt = format!("confirm_disable={}\r\n", self.confirm_disable);
                txt.push_str(&format!("language={}\r\n", self.language.as_deref().unwrap_or("auto")));
                txt.push_str(&format!("appearance={}\r\n", self.appearance.code()));
                let _ = std::fs::write(p, txt);
            }
        }
    }

    /// Confirmation avant de désactiver un service.
    struct Confirm {
        name: String,
        display: String,
        critical: bool,
        dont_ask: bool,
        from_props: bool,
        close: bool,
    }

    /// Services dont la désactivation peut empêcher Windows de démarrer ou de fonctionner.
    fn is_critical(name: &str) -> bool {
        const LIST: &[&str] = &[
            "rpcss", "rpceptmapper", "dcomlaunch", "lsm", "samss", "eventlog", "plugplay", "power", "profsvc",
            "usermanager", "winmgmt", "brokerinfrastructure", "systemeventsbroker", "gpsvc", "schedule",
            "staterepository", "bfe", "mpssvc", "cryptsvc", "keyiso", "dhcp", "dnscache", "nsi", "nlasvc",
            "lanmanworkstation", "trustedinstaller", "timebrokersvc", "coremessagingregistrar",
            "dispbrokerdesktopsvc", "wcmsvc", "eventsystem", "netprofm", "storsvc", "wscsvc", "securityhealthservice",
        ];
        let n = name.to_lowercase();
        LIST.contains(&n.as_str())
    }

    /// Boîte de dialogue modale (fond assombri). Renvoie Some(true) pour « Oui », Some(false) pour « Non ».
    fn confirm_dialog(ctx: &egui::Context, c: &mut Confirm) -> Option<bool> {
        let mut result = None;
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("confirm_dim"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                ui.painter().rect_filled(rect, 0.0, egui::Color32::from_black_alpha(150));
            });
        egui::Window::new("Confirmation")
            .id(egui::Id::new("confirm_win"))
            .title_bar(false)
            .order(egui::Order::Tooltip)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .fixed_pos(screen.center())
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                ui.add_space(4.0);
                ui.label(egui::RichText::new(trf("confirm.title", &[("name", &c.display)])).strong().size(17.0));
                if c.critical {
                    ui.label(
                        egui::RichText::new(trf("confirm.critical", &[("name", &c.display)]))
                        .color(egui::Color32::from_rgb(235, 110, 90)),
                    );
                } else {
                    ui.label(tr("confirm.body"));
                }
                ui.label(tr("confirm.question"));
                if !c.critical {
                    ui.checkbox(&mut c.dont_ask, tr("confirm.dont_ask"));
                }
                ui.add_space(2.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 30.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().button_padding = egui::vec2(18.0, 5.0);
                        if ui.button(tr("common.no")).clicked() {
                            result = Some(false);
                        }
                        if ui.button(tr("common.yes")).clicked() {
                            result = Some(true);
                        }
                    },
                );
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            result = Some(false);
        }
        result
    }

    pub struct App {
        services: Vec<ServiceInfo>,
        view: Vec<usize>,
        dirty: bool,
        filter: String,
        sort_col: usize,
        sort_asc: bool,
        selected: Option<String>,
        status: String,
        busy: bool,
        loading: bool,
        props: Option<PropsDialog>,
        icons: Icons,
        scope: Scope,
        settings: Settings,
        page: Page,
        settings_tab: SettingsTab,
        look: Option<Look>,
        launch_theme: egui::ThemePreference,
        confirm: Option<Confirm>,
        tx: Sender<Msg>,
        rx: Receiver<Msg>,
        ctx: egui::Context,
    }

    const HEADERS: [&str; 6] = ["col.name", "col.description", "col.state", "col.start_type", "col.logon", "col.file"];

    impl App {
        pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
            let settings = Settings::load();
            let look = read_look();
            i18n::init(settings.language.as_deref(), auto_code(look.as_ref()).as_deref());
            scm::set_ui_language(&i18n::windows_tag());
            // Apparence (RustyFiles ou thème imposé) ; texte non sélectionnable dans la liste.
            let launch_theme = launch_theme();
            apply_look(&cc.egui_ctx, look.as_ref(), settings.appearance, launch_theme.clone());
            let (tx, rx) = channel();
            let mut app = App {
                services: Vec::new(),
                view: Vec::new(),
                dirty: true,
                filter: String::new(),
                sort_col: 0,
                sort_asc: true,
                selected: None,
                status: String::new(),
                busy: false,
                loading: false,
                props: None,
                icons: Icons::load(&cc.egui_ctx),
                scope: Scope::All,
                settings,
                page: Page::Services,
                settings_tab: SettingsTab::Language,
                look,
                launch_theme,
                confirm: None,
                tx: tx.clone(),
                rx,
                ctx: cc.egui_ctx.clone(),
            };
            app.reload();

            // Suit look.json : le fichier est remplacé par RustyFiles quand l'apparence change.
            let look_tx = tx.clone();
            let look_ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                let mut last: Option<std::time::SystemTime> = None;
                loop {
                    let m = look_path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
                    if m != last {
                        last = m;
                        if let Some(l) = read_look() {
                            if look_tx.send(Msg::Look(l)).is_err() {
                                break;
                            }
                            look_ctx.request_repaint();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });

            // Rafraîchissement léger des états toutes les 2 s (un seul appel système).
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(2));
                if let Ok(v) = scm::poll_states() {
                    if tx.send(Msg::States(v)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
            app
        }

        /// Page Paramètres : remplace toute l'interface (la liste garde son état en mémoire).
        fn show_settings(&mut self, ctx: &egui::Context) {
            // None = rien ; Some(None) = Auto ; Some(Some(code)) = langue imposée.
            let mut lang_pick: Option<Option<String>> = None;
            let mut appearance_pick: Option<Appearance> = None;

            egui::TopBottomPanel::top("settings_top").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button(tr("settings.back"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.page = Page::Services;
                    }
                    ui.separator();
                    ui.heading(tr("settings.title"));
                });
            });

            egui::SidePanel::left("settings_nav").resizable(false).exact_width(210.0).show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                ui.add_space(6.0);
                nav_item(ui, &mut self.settings_tab, SettingsTab::Language, tr("settings.nav.language"));
                nav_item(ui, &mut self.settings_tab, SettingsTab::Appearance, tr("settings.nav.appearance"));
                nav_item(ui, &mut self.settings_tab, SettingsTab::About, tr("settings.nav.about"));
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.add_space(6.0);
                    nav_item(ui, &mut self.settings_tab, SettingsTab::Coffee, tr("settings.nav.coffee"));
                    ui.separator();
                });
            });

            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                match self.settings_tab {
                    SettingsTab::Language => {
                        ui.heading(tr("settings.nav.language"));
                        ui.label(tr("settings.lang.help"));
                        ui.add_space(6.0);
                        if ui.radio(self.settings.language.is_none(), tr("settings.lang.auto")).clicked() {
                            lang_pick = Some(None);
                        }
                        for (code, name) in i18n::languages() {
                            if ui.radio(self.settings.language.as_deref() == Some(code), name).clicked() {
                                lang_pick = Some(Some(code.to_string()));
                            }
                        }
                        ui.add_space(6.0);
                        ui.small(tr("settings.lang.add"));
                    }
                    SettingsTab::Appearance => {
                        ui.heading(tr("settings.nav.appearance"));
                        ui.label(tr("appearance.help"));
                        ui.add_space(6.0);
                        for (a, key) in [
                            (Appearance::Auto, "appearance.auto"),
                            (Appearance::Dark, "appearance.dark"),
                            (Appearance::Light, "appearance.light"),
                        ] {
                            if ui.radio(self.settings.appearance == a, tr(key)).clicked() {
                                appearance_pick = Some(a);
                            }
                        }
                        ui.add_space(6.0);
                        ui.small(if self.look.is_some() { tr("appearance.found") } else { tr("appearance.not_found") });
                    }
                    SettingsTab::About => {
                        ui.horizontal(|ui| {
                            if let Some(t) = &self.icons.logo {
                                ui.add(egui::Image::new(t).fit_to_exact_size(egui::vec2(64.0, 64.0)));
                            }
                            ui.vertical(|ui| {
                                ui.heading("HyperServices");
                                ui.label(trf("about.version", &[("version", env!("CARGO_PKG_VERSION"))]));
                            });
                        });
                        ui.separator();
                        let issues = format!("{REPO_URL}/issues");
                        egui::Grid::new("about_grid").num_columns(2).spacing([20.0, 12.0]).show(ui, |ui| {
                            ui.label(tr("about.contact"));
                            ui.hyperlink_to(CONTACT_MAIL, format!("mailto:{CONTACT_MAIL}"));
                            ui.end_row();
                            ui.label(tr("about.github"));
                            ui.hyperlink_to(REPO_URL, REPO_URL);
                            ui.end_row();
                            ui.label(tr("about.report_bug"));
                            ui.hyperlink_to(&issues, &issues);
                            ui.end_row();
                            ui.label(tr("about.license"));
                            ui.label(license_name().unwrap_or(tr("about.license_none")));
                            ui.end_row();
                        });
                        if license_name().is_some() {
                            egui::CollapsingHeader::new(tr("about.license_full")).show(ui, |ui| {
                                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                                    ui.label(LICENSE_TEXT);
                                });
                            });
                        }
                    }
                    SettingsTab::Coffee => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(30.0);
                            ui.label(egui::RichText::new("☕").size(64.0));
                            ui.heading(tr("coffee.title"));
                            ui.label(tr("coffee.text"));
                            ui.add_space(8.0);
                            if ui
                                .add(egui::Button::new(tr("coffee.button")).min_size(egui::vec2(160.0, 32.0)))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                ctx.open_url(egui::OpenUrl::new_tab(KOFI_URL));
                            }
                        });
                    }
                }
            });

            if let Some(a) = appearance_pick {
                self.settings.appearance = a;
                self.settings.save();
                apply_look(ctx, self.look.as_ref(), a, self.launch_theme.clone());
            }

            if let Some(pick) = lang_pick {
                let ok = match &pick {
                    Some(code) => i18n::set_language(code),
                    None => {
                        i18n::use_auto(auto_code(self.look.as_ref()).as_deref());
                        true
                    }
                };
                if ok {
                    scm::set_ui_language(&i18n::windows_tag());
                    self.settings.language = pick;
                    self.settings.save();
                    self.reload();
                }
            }
        }

        fn reload(&mut self) {
            if self.loading {
                return;
            }
            self.loading = true;
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Msg::Loaded(scm::load_all()));
                ctx.request_repaint();
            });
        }

        fn run(&mut self, name: String, action: Action) {
            if self.busy {
                return;
            }
            self.busy = true;
            self.status = format!("{}…", trf(action.op_key(), &[("name", &name)]));
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let res = match action {
                    Action::Start => scm::start(&name),
                    Action::Stop => scm::stop(&name),
                    Action::Pause => scm::pause(&name),
                    Action::Resume => scm::resume(&name),
                    Action::Restart => scm::restart(&name),
                    Action::SetStart(k) => scm::set_start_kind(&name, k),
                };
                let _ = tx.send(Msg::Done { label: trf(action.op_key(), &[("name", &name)]), res });
                ctx.request_repaint();
            });
        }

        fn open_props(&mut self, name: String) {
            self.props = Some(PropsDialog {
                name: name.clone(),
                cur: scm::Props { name: name.clone(), ..Default::default() },
                ..Default::default()
            });
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let r = scm::load_props(&name).map(|p| (p, scm::dep_tree(&name), scm::dependents_tree(&name)));
                let _ = tx.send(Msg::PropsLoaded(name, r));
                ctx.request_repaint();
            });
        }

        /// Prépare la confirmation de désactivation. Renvoie false si l'action peut continuer sans question.
        fn ask_disable(&mut self, name: &str, from_props: bool, close: bool) -> bool {
            let critical = is_critical(name);
            if !critical && !self.settings.confirm_disable {
                return false;
            }
            let display = self
                .services
                .iter()
                .find(|s| s.name == name)
                .map(|s| s.display.clone())
                .unwrap_or_else(|| name.to_string());
            self.confirm = Some(Confirm { name: name.to_string(), display, critical, dont_ask: false, from_props, close });
            true
        }

        fn apply_props(&mut self, close: bool, confirmed: bool) {
            let Some(d) = self.props.as_mut() else { return };
            if !d.cur.local_system {
                if d.cur.account.trim().is_empty() {
                    d.error = tr("props.err_account").to_string();
                    return;
                }
                if d.password != d.confirm {
                    d.error = tr("props.err_password").to_string();
                    return;
                }
            }
            let ask = !confirmed && d.cur.start_kind == StartKind::Disabled && d.orig.start_kind != StartKind::Disabled;
            let nm = d.name.clone();
            if ask && self.ask_disable(&nm, true, close) {
                return;
            }
            let Some(d) = self.props.as_mut() else { return };
            d.error.clear();
            d.applying = true;
            let (old, new, pw) = (d.orig.clone(), d.cur.clone(), d.password.clone());
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let res = scm::apply(&old, &new, &pw);
                let _ = tx.send(Msg::Applied { res, close });
                ctx.request_repaint();
            });
        }

        fn start_with_args(&mut self, name: String, args: Vec<String>) {
            if self.busy {
                return;
            }
            self.busy = true;
            self.status = format!("{}…", trf("op.start", &[("name", &name)]));
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let res = scm::start_args(&name, &args);
                let _ = tx.send(Msg::Done { label: trf("op.start", &[("name", &name)]), res });
                ctx.request_repaint();
            });
        }

        fn show_props(&mut self, ctx: &egui::Context, action: &mut Option<(String, Action)>) {
            use egui::{Align, Color32, Layout};
            let Some(mut dlg) = self.props.take() else { return };

            let svc = self.services.iter().find(|s| s.name == dlg.name).cloned();
            let info: HashMap<String, (String, u32)> = self
                .services
                .iter()
                .map(|s| (s.name.to_lowercase(), (s.display.clone(), s.state)))
                .collect();
            let busy = self.busy;
            let copy_tex = self.icons.copy.clone();
            let mut did_copy = false;
            let mut confirm_p = if self.confirm.as_ref().map_or(false, |c| c.from_props) { self.confirm.take() } else { None };
            let mut confirm_res: Option<bool> = None;
            let copied_recent = dlg.copied_at.map_or(false, |t| t.elapsed().as_secs_f32() < 1.5);

            let mut close = false;
            let mut apply: Option<bool> = None;
            let mut start_args = false;
            let mut want_sig = false;

            let shown = if dlg.cur.display.is_empty() { dlg.name.clone() } else { dlg.cur.display.clone() };
            let title = trf("props.title", &[("name", &shown)]);

            let mut builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size([620.0, 600.0])
                .with_min_inner_size([600.0, 480.0])
                .with_max_inner_size([820.0, 840.0]);
            if let Some(i) = app_icon() {
                builder = builder.with_icon(i);
            }
            ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("props_viewport"), builder, |ctx, _class| {
                egui::TopBottomPanel::bottom("props_btns").show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                    ui.spacing_mut().button_padding = egui::vec2(10.0, 4.0);
                    ui.add_space(4.0);
                                        if !dlg.error.is_empty() {
                        ui.colored_label(Color32::from_rgb(200, 40, 40), &dlg.error);
                    }
                    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 30.0), Layout::right_to_left(Align::Center), |ui| {
                        let dirty = dlg.loaded && !dlg.applying && (dlg.cur != dlg.orig || !dlg.password.is_empty());
                        if ui.add_enabled(dirty, egui::Button::new(tr("common.apply"))).clicked() {
                            apply = Some(false);
                        }
                        if ui.button(tr("common.cancel")).clicked() {
                            close = true;
                        }
                        if ui.add_enabled(dlg.loaded && !dlg.applying, egui::Button::new(tr("common.ok"))).clicked() {
                            if dirty {
                                apply = Some(true);
                            } else {
                                close = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                });
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.style_mut().interaction.selectable_labels = true;
                    ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                    ui.spacing_mut().button_padding = egui::vec2(10.0, 4.0);
                    if dlg.tab == 4 && dlg.loaded && dlg.sig.is_none() && !dlg.sig_loading {
                        want_sig = true;
                    }
                    ui.horizontal(|ui| {
                        for (i, t) in [tr("tab.general"), tr("tab.logon"), tr("tab.recovery"), tr("tab.dependencies"), tr("tab.signatures")].iter().enumerate() {
                            ui.selectable_value(&mut dlg.tab, i, *t);
                        }
                    });
                    ui.separator();

                    if !dlg.loaded {
                        if dlg.error.is_empty() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(tr("common.loading"));
                            });
                        }
                    } else {
                        match dlg.tab {
                            0 => {
                                egui::Grid::new("g_general").num_columns(2).spacing([20.0, 16.0]).show(ui, |ui| {
                                    ui.label(tr("props.service_name"));
                                    ui.label(&dlg.cur.name);
                                    ui.end_row();
                                    ui.label(tr("props.display_name"));
                                    ui.label(&dlg.cur.display);
                                    ui.end_row();
                                    ui.label(tr("props.description"));
                                    egui::ScrollArea::vertical().id_salt("desc").max_height(96.0).show(ui, |ui| {
                                        ui.add(egui::Label::new(&dlg.cur.description).wrap());
                                    });
                                    ui.end_row();
                                });
                                ui.add_space(10.0);
                                ui.label(tr("props.path"));
                                ui.add(egui::Label::new(egui::RichText::new(&dlg.cur.path).size(13.0)).wrap());
                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    ui.label(tr("props.start_type"));
                                    egui::ComboBox::from_id_salt("p_start")
                                        .width(240.0)
                                        .selected_text(dlg.cur.start_kind.label())
                                        .show_ui(ui, |ui| {
                                            for k in [StartKind::Auto, StartKind::AutoDelayed, StartKind::Manual, StartKind::Disabled] {
                                                ui.selectable_value(&mut dlg.cur.start_kind, k, k.label());
                                            }
                                        });
                                });
                                ui.add_space(8.0);
                                ui.separator();
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.label(tr("props.state"));
                                    ui.strong(svc.as_ref().map_or("", |s| full_state(s.state)));
                                });
                                ui.horizontal(|ui| {
                                    for (txt, a) in [
                                        (tr("action.start"), Action::Start),
                                        (tr("action.stop"), Action::Stop),
                                        (tr("action.pause"), Action::Pause),
                                        (tr("action.resume"), Action::Resume),
                                    ] {
                                        let ok = !busy && svc.as_ref().map_or(false, |s| can(s, a));
                                        if ui.add_enabled(ok, egui::Button::new(txt)).clicked() {
                                            if matches!(a, Action::Start) && !dlg.args.trim().is_empty() {
                                                start_args = true;
                                            } else {
                                                *action = Some((dlg.name.clone(), a));
                                            }
                                        }
                                    }
                                });
                                ui.add_space(12.0);
                                ui.label(tr("props.args_help"));
                                ui.horizontal(|ui| {
                                    ui.label(tr("props.args"));
                                    ui.add(egui::TextEdit::singleline(&mut dlg.args).desired_width(f32::INFINITY));
                                });
                            }
                            1 => {
                                ui.label(tr("props.logon_as"));
                                ui.add_space(4.0);
                                if ui.radio(dlg.cur.local_system, tr("props.local_system")).clicked() {
                                    dlg.cur.local_system = true;
                                }
                                ui.indent("ind", |ui| {
                                    let en = dlg.cur.local_system;
                                    ui.add_enabled(
                                        en,
                                        egui::Checkbox::new(&mut dlg.cur.interactive, tr("props.interactive")),
                                    );
                                });
                                if ui.radio(!dlg.cur.local_system, tr("props.this_account")).clicked() {
                                    dlg.cur.local_system = false;
                                }
                                let en = !dlg.cur.local_system;
                                ui.add_enabled_ui(en, |ui| {
                                    ui.indent("ind2", |ui| {
                                        egui::Grid::new("g_acc").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                                            ui.label(tr("props.account"));
                                            ui.add(egui::TextEdit::singleline(&mut dlg.cur.account).desired_width(220.0));
                                            ui.end_row();
                                            ui.label(tr("props.password"));
                                            ui.add(egui::TextEdit::singleline(&mut dlg.password).password(true).desired_width(220.0));
                                            ui.end_row();
                                            ui.label(tr("props.password_confirm"));
                                            ui.add(egui::TextEdit::singleline(&mut dlg.confirm).password(true).desired_width(220.0));
                                            ui.end_row();
                                        });
                                    });
                                });
                            }
                            2 => {
                                ui.label(tr("rec.intro"));
                                ui.add_space(4.0);
                                let opts = [
                                    (0u32, tr("rec.none")),
                                    (1, tr("rec.restart_service")),
                                    (2, tr("rec.restart_computer")),
                                    (3, tr("rec.run_program")),
                                ];
                                egui::Grid::new("g_rec").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                                    for (i, lbl) in [tr("rec.first"), tr("rec.second"), tr("rec.next")].iter().enumerate() {
                                        ui.label(*lbl);
                                        let cur = dlg.cur.recovery.actions[i];
                                        let txt = opts.iter().find(|o| o.0 == cur).map_or("", |o| o.1);
                                        egui::ComboBox::from_id_salt(("rec", i)).width(220.0).selected_text(txt).show_ui(ui, |ui| {
                                            for (v, t) in opts {
                                                ui.selectable_value(&mut dlg.cur.recovery.actions[i], v, t);
                                            }
                                        });
                                        ui.end_row();
                                    }
                                    ui.label(tr("rec.reset"));
                                    ui.horizontal(|ui| {
                                        ui.add(egui::DragValue::new(&mut dlg.cur.recovery.reset_days).range(0..=9999));
                                        ui.label(tr("rec.days"));
                                    });
                                    ui.end_row();
                                    ui.label(tr("rec.restart_after"));
                                    ui.horizontal(|ui| {
                                        ui.add(egui::DragValue::new(&mut dlg.cur.recovery.restart_minutes).range(0..=9999));
                                        ui.label(tr("rec.minutes"));
                                    });
                                    ui.end_row();
                                });
                                ui.add_space(6.0);
                                ui.checkbox(&mut dlg.cur.recovery.on_non_crash, tr("rec.on_non_crash"));
                                ui.add_space(6.0);
                                let prog = dlg.cur.recovery.actions.iter().any(|&a| a == 3);
                                ui.add_enabled_ui(prog, |ui| {
                                    ui.group(|ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(tr("rec.run_program"));
                                        egui::Grid::new("g_prog").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                                            ui.label(tr("rec.program"));
                                            ui.add(egui::TextEdit::singleline(&mut dlg.cur.recovery.program).desired_width(260.0));
                                            ui.end_row();
                                            ui.label(tr("rec.params"));
                                            ui.add(egui::TextEdit::singleline(&mut dlg.cur.recovery.params).desired_width(260.0));
                                            ui.end_row();
                                        });
                                        ui.checkbox(&mut dlg.cur.recovery.append_fail, tr("rec.append_fail"));
                                    });
                                });
                            }
                            4 => {
                                match &dlg.sig {
                                    None => {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label(tr("sig.checking"));
                                        });
                                    }
                                    Some(Err(e)) => {
                                        ui.colored_label(Color32::from_rgb(200, 40, 40), e);
                                    }
                                    Some(Ok(rows)) => {
                                        let green = Color32::from_rgb(46, 170, 80);
                                        let red = Color32::from_rgb(220, 70, 70);
                                        ui.label(tr("sig.intro"));
                                        ui.add_space(6.0);
                                        egui::Grid::new("g_sig").num_columns(2).spacing([20.0, 14.0]).show(ui, |ui| {
                                            for (k, v) in rows {
                                                ui.label(format!("{} :", sig_label(k)));
                                                if k == "state" {
                                                    let col = if v == "valid" { green } else { red };
                                                    ui.add(egui::Label::new(egui::RichText::new(sig_value(k, v)).strong().color(col)).wrap());
                                                } else if k == "thumb" {
                                                    ui.horizontal(|ui| {
                                                        ui.add(egui::Label::new(egui::RichText::new(v).monospace().size(12.5)).wrap());
                                                        let clicked = match &copy_tex {
                                                            Some(t) => ui
                                                                .add(
                                                                    egui::ImageButton::new(
                                                                        egui::Image::new(t).fit_to_exact_size(egui::vec2(18.0, 18.0)),
                                                                    )
                                                                    .frame(false),
                                                                )
                                                                .on_hover_text(tr("sig.copy_thumb"))
                                                                .clicked(),
                                                            None => ui.small_button(tr("common.copy")).clicked(),
                                                        };
                                                        if clicked {
                                                            ui.ctx().copy_text(v.clone());
                                                            did_copy = true;
                                                        }
                                                        if copied_recent {
                                                            ui.weak(tr("common.copied"));
                                                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
                                                        }
                                                    });
                                                } else {
                                                    ui.add(egui::Label::new(sig_value(k, v)).wrap());
                                                }
                                                ui.end_row();
                                            }
                                        });
                                        if rows.iter().any(|(k, _)| k.starts_with("cert_")) {
                                            ui.add_space(4.0);
                                            ui.weak(tr("sig.cert_note"));
                                        }
                                    }
                                }
                            }
                            _ => {
                                ui.label(tr("deps.intro"));
                                let st = svc.as_ref().map_or(0, |s| s.state);
                                ui.horizontal(|ui| {
                                    dot(ui, state_color(st, true));
                                    ui.strong(&shown);
                                    ui.label(egui::RichText::new(format!("— {}", full_state(st))).color(state_color(st, true)));
                                });
                                ui.horizontal(|ui| {
                                    ui.weak(tr("deps.legend"));
                                    for (c, t) in [
                                        (state_color(4, true), tr("deps.running")),
                                        (state_color(1, true), tr("deps.stopped")),
                                        (state_color(7, true), tr("deps.paused")),
                                    ] {
                                        dot(ui, c);
                                        ui.weak(t);
                                    }
                                });
                                ui.separator();
                                // Chaque arbre prend la hauteur de son contenu (replié = compact) ; il grandit quand on déplie.
                                let avail = (ui.available_height() - 70.0).max(120.0);
                                let [c1, c2] = dlg.tree_h;
                                let m1 = if c2 <= avail * 0.5 { (avail - c2).max(avail * 0.5) } else { avail * 0.5 };
                                let m2 = if c1 <= avail * 0.5 { (avail - c1).max(avail * 0.5) } else { avail * 0.5 };
                                ui.label(tr("deps.depends_on"));
                                let o1 = egui::ScrollArea::vertical().id_salt("deps").max_height(m1).auto_shrink([false, true]).show(ui, |ui| {
                                    if dlg.deps.is_empty() {
                                        ui.weak(tr("deps.none"));
                                    }
                                    draw_tree(ui, &dlg.deps, &info, &format!("d/{}", dlg.name));
                                });
                                ui.add_space(6.0);
                                ui.label(tr("deps.dependents"));
                                let o2 = egui::ScrollArea::vertical().id_salt("depn").max_height(m2).auto_shrink([false, true]).show(ui, |ui| {
                                    if dlg.dependents.is_empty() {
                                        ui.weak(tr("deps.none"));
                                    }
                                    draw_tree(ui, &dlg.dependents, &info, &format!("p/{}", dlg.name));
                                });
                                let new_h = [o1.content_size.y, o2.content_size.y];
                                if (new_h[0] - c1).abs() > 1.0 || (new_h[1] - c2).abs() > 1.0 {
                                    dlg.tree_h = new_h;
                                    ui.ctx().request_repaint();
                                }
                            }
                        }
                    }

                });
                if let Some(c) = confirm_p.as_mut() {
                    confirm_res = confirm_dialog(ctx, c);
                }
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
            });

            if did_copy {
                dlg.copied_at = Some(std::time::Instant::now());
            }
            if want_sig {
                dlg.sig_loading = true;
                let (tx, ctx, name, path) = (self.tx.clone(), self.ctx.clone(), dlg.name.clone(), dlg.cur.path.clone());
                std::thread::spawn(move || {
                    let r = scm::signature(&name, &path);
                    let _ = tx.send(Msg::SigLoaded(name, r));
                    ctx.request_repaint();
                });
            }
            if start_args {
                let args: Vec<String> = dlg.args.split_whitespace().map(String::from).collect();
                self.start_with_args(dlg.name.clone(), args);
            }
            if close {
                return;
            }
            self.props = Some(dlg);
            match confirm_res {
                Some(true) => {
                    if let Some(c) = confirm_p.take() {
                        if c.dont_ask && !c.critical {
                            self.settings.confirm_disable = false;
                            self.settings.save();
                        }
                        self.apply_props(c.close, true);
                    }
                }
                Some(false) => {}
                None => self.confirm = confirm_p,
            }
            if let Some(c) = apply {
                self.apply_props(c, false);
            }
        }

        fn pump(&mut self) {
            while let Ok(m) = self.rx.try_recv() {
                match m {
                    Msg::Loaded(r) => {
                        self.loading = false;
                        match r {
                            Ok(v) => {
                                self.status = String::new();
                                self.services = v;
                                self.dirty = true;
                            }
                            Err(e) => self.status = e,
                        }
                    }
                    Msg::Look(l) => {
                        if self.look.as_ref() != Some(&l) {
                            self.look = Some(l);
                            apply_look(&self.ctx, self.look.as_ref(), self.settings.appearance, self.launch_theme.clone());
                            if self.settings.language.is_none() {
                                let before = i18n::current_code();
                                i18n::use_auto(auto_code(self.look.as_ref()).as_deref());
                                if i18n::current_code() != before {
                                    scm::set_ui_language(&i18n::windows_tag());
                                    self.reload();
                                }
                            }
                            self.ctx.request_repaint();
                        }
                    }
                    Msg::States(v) => {
                        let same = v.len() == self.services.len() && {
                            let idx: HashMap<&str, usize> =
                                self.services.iter().enumerate().map(|(i, s)| (s.name.as_str(), i)).collect();
                            v.iter().all(|(n, _, _)| idx.contains_key(n.as_str()))
                        };
                        if !same {
                            self.reload();
                        } else {
                            let idx: HashMap<String, usize> =
                                self.services.iter().enumerate().map(|(i, s)| (s.name.clone(), i)).collect();
                            for (n, st, ctl) in v {
                                let s = &mut self.services[idx[&n]];
                                s.state = st;
                                s.controls = ctl;
                            }
                            if self.sort_col == 2 {
                                self.dirty = true;
                            }
                        }
                    }
                    Msg::PropsLoaded(name, r) => {
                        if let Some(d) = self.props.as_mut() {
                            if d.name == name {
                                match r {
                                    Ok((p, deps, depn)) => {
                                        d.orig = p.clone();
                                        d.cur = p;
                                        d.deps = deps;
                                        d.dependents = depn;
                                        d.loaded = true;
                                    }
                                    Err(e) => d.error = e,
                                }
                            }
                        }
                    }
                    Msg::SigLoaded(name, r) => {
                        if let Some(d) = self.props.as_mut() {
                            if d.name == name {
                                d.sig = Some(r);
                                d.sig_loading = false;
                            }
                        }
                    }
                    Msg::Applied { res, close } => {
                        let mut ok = false;
                        if let Some(d) = self.props.as_mut() {
                            d.applying = false;
                            match &res {
                                Ok(()) => {
                                    ok = true;
                                    if !close {
                                        d.orig = d.cur.clone();
                                        d.password.clear();
                                        d.confirm.clear();
                                        d.error.clear();
                                    }
                                }
                                Err(e) => d.error = e.clone(),
                            }
                        }
                        if ok && close {
                            self.props = None;
                        }
                        self.status = match res {
                            Ok(()) => tr("status.props_applied").into(),
                            Err(e) => trf("status.change_failed", &[("error", &e)]),
                        };
                        self.loading = false;
                        self.reload();
                    }
                    Msg::Done { label, res } => {
                        self.busy = false;
                        self.status = match res {
                            Ok(()) => format!("{label} : {}", tr("status.done")),
                            Err(e) => format!("{label} : {e}"),
                        };
                        self.loading = false;
                        self.reload();
                    }
                }
            }
        }

        fn rebuild_view(&mut self) {
            let f = self.filter.trim().to_lowercase();
            let scope = self.scope;
            let mut v: Vec<usize> = (0..self.services.len())
                .filter(|&i| {
                    let s = &self.services[i];
                    let in_scope = match scope {
                        Scope::All => true,
                        Scope::WindowsOnly => s.system,
                        Scope::ThirdPartyOnly => !s.system,
                    };
                    in_scope && (f.is_empty() || s.key.contains(&f))
                })
                .collect();
            let s = &self.services;
            let col = self.sort_col;
            v.sort_by(|&a, &b| {
                let (x, y) = (&s[a], &s[b]);
                let o = match col {
                    1 => x.description.to_lowercase().cmp(&y.description.to_lowercase()),
                    2 => scm::state_label(x.state).cmp(scm::state_label(y.state)),
                    3 => x.start_label().cmp(y.start_label()),
                    4 => x.account.to_lowercase().cmp(&y.account.to_lowercase()),
                    5 => x.exists.cmp(&y.exists),
                    _ => x.display_lc.cmp(&y.display_lc),
                };
                if self.sort_asc { o } else { o.reverse() }
            });
            self.view = v;
            self.dirty = false;
        }

        /// Écrit `services.<langue>.json` (format plat) : noms et descriptions actuels, à faire traduire puis à
        /// déposer dans le dossier `locales/` à côté de l'exe sous le nom `services.<code de la langue cible>.json`.
        fn export_csv(&mut self) {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name("services.csv")
                .save_file()
            else {
                return;
            };
            let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            let head = [
                tr("col.name"),
                tr("csv.service_name"),
                tr("col.description"),
                tr("col.state"),
                tr("col.start_type"),
                tr("csv.account"),
                tr("col.file"),
                tr("csv.path"),
            ];
            let mut out = format!("\u{feff}{}\r\n", head.join(";"));
            for &i in &self.view {
                let s = &self.services[i];
                out.push_str(&format!(
                    "{};{};{};{};{};{};{};{}\r\n",
                    q(&s.display),
                    q(&s.name),
                    q(&s.description),
                    q(scm::state_label(s.state)),
                    q(s.start_label()),
                    q(&s.account),
                    q(if s.exists { tr("file.exists") } else { tr("file.absent") }),
                    q(&s.path)
                ));
            }
            self.status = match std::fs::write(&path, out) {
                Ok(()) => trf("status.exported", &[("path", &path.display().to_string())]),
                Err(e) => trf("status.export_failed", &[("error", &e.to_string())]),
            };
        }

        fn relaunch_admin() {
            use std::ptr::null_mut;
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            if let Ok(exe) = std::env::current_exe() {
                let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
                let verb = w("runas");
                let file = w(&exe.to_string_lossy());
                let r = unsafe {
                    ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1)
                };
                if (r as isize) > 32 {
                    std::process::exit(0);
                }
            }
        }
    }

    /// Bouton d'icône (PNG) ; texte de secours si l'image n'a pas pu être chargée.
    fn icon_button(ui: &mut egui::Ui, tex: Option<&egui::TextureHandle>, fallback: &str, tip: &str) -> egui::Response {
        let resp = match tex {
            Some(t) => ui.add(egui::ImageButton::new(egui::Image::new(t).fit_to_exact_size(egui::vec2(20.0, 20.0)))),
            None => ui.button(fallback),
        };
        resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    fn state_color(state: u32, known: bool) -> egui::Color32 {
        if !known {
            return egui::Color32::from_gray(130);
        }
        match state {
            4 => egui::Color32::from_rgb(46, 170, 80),
            7 => egui::Color32::from_rgb(235, 160, 30),
            _ => egui::Color32::from_gray(130),
        }
    }

    fn dot(ui: &mut egui::Ui, color: egui::Color32) {
        let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 14.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 5.0, color);
    }

    /// Arbre graphique de dépendances : pastille de couleur selon l'état, branches repliables.
    fn draw_tree(ui: &mut egui::Ui, nodes: &[scm::DepNode], info: &HashMap<String, (String, u32)>, path: &str) {
        ui.style_mut().interaction.selectable_labels = false;
        for (i, n) in nodes.iter().enumerate() {
            let known = info.get(&n.name.to_lowercase());
            let (label, color) = if n.is_group {
                (trf("deps.group", &[("name", &n.name)]), state_color(0, false))
            } else {
                match known {
                    Some((d, st)) => (d.clone(), state_color(*st, true)),
                    None => (n.name.clone(), state_color(0, false)),
                }
            };
            if n.children.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(ui.spacing().indent);
                    dot(ui, color);
                    ui.label(label);
                });
            } else {
                let id = ui.make_persistent_id((path, i));
                egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                    .show_header(ui, |ui| {
                        dot(ui, color);
                        ui.label(label);
                    })
                    .body(|ui| draw_tree(ui, &n.children, info, &format!("{path}/{i}")));
            }
        }
    }

    fn sig_label(k: &str) -> &'static str {
        match k {
            "file" => tr("sig.file"),
            "kind" => tr("sig.kind"),
            "host" => tr("sig.host"),
            "state" => tr("sig.state"),
            "sigtype" => tr("sig.sigtype"),
            "signer" => tr("sig.signer"),
            "issuer" => tr("sig.issuer"),
            "cert_from" => tr("sig.cert_from"),
            "cert_to" => tr("sig.cert_to"),
            "thumb" => tr("sig.thumb"),
            "timestamp" => tr("sig.timestamp"),
            "tsa" => tr("sig.tsa"),
            _ => "",
        }
    }

    fn sig_value(k: &str, v: &str) -> String {
        let key = match (k, v) {
            ("kind", "dll") => "sig.kind_dll",
            ("kind", "exe") => "sig.kind_exe",
            ("state", "valid") => "sig.state_valid",
            ("state", "unsigned") => "sig.state_unsigned",
            ("state", "hash_mismatch") => "sig.state_hash_mismatch",
            ("state", "untrusted") => "sig.state_untrusted",
            ("state", "missing") => "sig.state_missing",
            ("state", _) => "sig.state_unknown",
            ("sigtype", "authenticode") => "sig.type_authenticode",
            ("sigtype", "catalog") => "sig.type_catalog",
            _ => return v.to_string(),
        };
        tr(key).to_string()
    }

    fn can(s: &ServiceInfo, a: Action) -> bool {
        match a {
            Action::Start => s.state == scm::ST_STOPPED,
            Action::Stop => (s.state == scm::ST_RUNNING || s.state == scm::ST_PAUSED) && s.controls & scm::ACCEPT_STOP != 0,
            Action::Pause => s.state == scm::ST_RUNNING && s.controls & scm::ACCEPT_PAUSE != 0,
            Action::Resume => s.state == scm::ST_PAUSED,
            Action::Restart => s.state == scm::ST_RUNNING && s.controls & scm::ACCEPT_STOP != 0,
            Action::SetStart(_) => true,
        }
    }

    impl eframe::App for App {
        fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
            self.pump();
            if self.dirty {
                self.rebuild_view();
            }

            if self.page == Page::Settings {
                self.show_settings(ctx);
                let mut action: Option<(String, Action)> = None;
                self.show_props(ctx, &mut action);
                if let Some((n, a)) = action {
                    self.run(n, a);
                }
                return;
            }

            let mut action: Option<(String, Action)> = None;
            let mut do_reload = false;
            let mut open_settings = false;
            let mut do_export = false;
            let mut do_admin = false;
            let mut open_props: Option<String> = None;
            let mut filter_changed = false;
            let mut scope_changed = false;

            let sel: Option<ServiceInfo> = self
                .selected
                .as_ref()
                .and_then(|n| self.services.iter().find(|s| &s.name == n).cloned());

            egui::TopBottomPanel::top("bar").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if icon_button(ui, self.icons.refresh.as_ref(), tr("toolbar.refresh"), tr("toolbar.refresh")).clicked() {
                        do_reload = true;
                    }
                    if icon_button(ui, self.icons.export.as_ref(), tr("toolbar.export_short"), tr("toolbar.export")).clicked() {
                        do_export = true;
                    }
                    if icon_button(ui, self.icons.uac.as_ref(), tr("toolbar.admin_short"), tr("toolbar.admin")).clicked() {
                        do_admin = true;
                    }
                    ui.separator();
                    ui.label("🔍");
                    if ui
                        .add(egui::TextEdit::singleline(&mut self.filter).hint_text(tr("toolbar.filter")).desired_width(220.0))
                        .changed()
                    {
                        filter_changed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, self.icons.settings.as_ref(), "⚙", tr("settings.open")).clicked() {
                            open_settings = true;
                        }
                        let scope = &mut self.scope;
                        let settings = &mut self.settings;
                        let menu = |ui: &mut egui::Ui| {
                            ui.set_min_width(250.0);
                            ui.label(egui::RichText::new(tr("menu.view")).strong());
                            if ui.radio_value(scope, Scope::All, tr("menu.all")).changed() {
                                scope_changed = true;
                            }
                            if ui.radio_value(scope, Scope::WindowsOnly, tr("menu.windows")).changed() {
                                scope_changed = true;
                            }
                            if ui.radio_value(scope, Scope::ThirdPartyOnly, tr("menu.third_party")).changed() {
                                scope_changed = true;
                            }
                            ui.separator();
                            ui.separator();
                            if ui.checkbox(&mut settings.confirm_disable, tr("menu.confirm_disable")).changed() {
                                settings.save();
                            }
                        };
                        let r = match self.icons.more.as_ref() {
                            Some(t) => ui.menu_image_button(
                                egui::Image::new(t).fit_to_exact_size(egui::vec2(20.0, 20.0)),
                                menu,
                            ),
                            None => ui.menu_button("...", menu),
                        };
                        r.response.on_hover_text(tr("menu.more"));
                    });
                });
            });

            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if self.busy || self.loading {
                        ui.spinner();
                    }
                    let count = if self.view.len() == self.services.len() {
                        trf("status.shown", &[("count", &self.view.len().to_string())])
                    } else {
                        trf("status.shown_of", &[("count", &self.view.len().to_string()), ("total", &self.services.len().to_string())])
                    };
                    let count = match self.scope {
                        Scope::All => count,
                        Scope::WindowsOnly => format!("{count} — {}", tr("status.scope_windows")),
                        Scope::ThirdPartyOnly => format!("{count} — {}", tr("status.scope_third")),
                    };
                    if self.status.is_empty() {
                        ui.label(count);
                    } else {
                        ui.label(format!("{}   |   {}", self.status, count));
                    }
                });
            });

            egui::TopBottomPanel::bottom("details").resizable(false).show(ctx, |ui| {
                // Ici on peut sélectionner le texte (glisser, puis Ctrl+C) : rien d'autre à cliquer.
                ui.style_mut().interaction.selectable_labels = true;
                ui.add_space(4.0);
                match &sel {
                    None => {
                        ui.label(tr("details.select"));
                    }
                    Some(s) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&s.display);
                            ui.label(format!("({})", s.name));
                        });
                        ui.label(&s.description);
                        ui.small(&s.path);
                        ui.horizontal(|ui| {
                            ui.label(tr("props.start_type"));
                            let cur = StartKind::from_info(s.start_type, s.delayed);
                            let mut pick = cur;
                            egui::ComboBox::from_id_salt("start_kind")
                                .selected_text(cur.label())
                                .show_ui(ui, |ui| {
                                    for k in [StartKind::Auto, StartKind::AutoDelayed, StartKind::Manual, StartKind::Disabled] {
                                        ui.selectable_value(&mut pick, k, k.label());
                                    }
                                });
                            if pick != cur && !self.busy {
                                action = Some((s.name.clone(), Action::SetStart(pick)));
                            }
                        });
                    }
                }
                ui.add_space(4.0);
            });

            let mut clicked: Option<String> = None;
            egui::CentralPanel::default().show(ctx, |ui| {
                let services = &self.services;
                let view = &self.view;
                let selected = &self.selected;
                let mut new_sort: Option<usize> = None;

                TableBuilder::new(ui)
                    .striped(true)
                    .resizable(true)
                    .sense(egui::Sense::click())
                    .column(Column::initial(260.0).clip(true))
                    .column(Column::initial(300.0).clip(true))
                    .column(Column::initial(150.0).clip(true))
                    .column(Column::initial(230.0).clip(true))
                    .column(Column::initial(240.0).clip(true))
                    .column(Column::remainder().clip(true))
                    .header(24.0, |mut h| {
                        for (i, t) in HEADERS.iter().enumerate() {
                            h.col(|ui| {
                                let arrow = if i == self.sort_col {
                                    if self.sort_asc { " ▲" } else { " ▼" }
                                } else {
                                    ""
                                };
                                if ui.add(egui::Label::new(egui::RichText::new(format!("{}{arrow}", tr(*t))).strong()).sense(egui::Sense::click())).clicked() {
                                    new_sort = Some(i);
                                }
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(22.0, view.len(), |mut row| {
                            let s = &services[view[row.index()]];
                            row.set_selected(selected.as_deref() == Some(s.name.as_str()));
                            row.col(|ui| {
                                ui.label(&s.display);
                            });
                            row.col(|ui| {
                                ui.label(&s.description);
                            });
                            row.col(|ui| {
                                ui.label(scm::state_label(s.state));
                            });
                            row.col(|ui| {
                                ui.label(s.start_label());
                            });
                            row.col(|ui| {
                                ui.label(&s.account);
                            });
                            row.col(|ui| {
                                if s.exists {
                                    ui.label(egui::RichText::new(tr("file.exists")).color(egui::Color32::from_rgb(46, 170, 80)));
                                } else {
                                    ui.label(egui::RichText::new(tr("file.absent")).color(egui::Color32::from_rgb(220, 70, 70)));
                                }
                            });
                            let resp = row.response();
                            if resp.clicked() || resp.secondary_clicked() {
                                clicked = Some(s.name.clone());
                            }
                            if resp.double_clicked() {
                                open_props = Some(s.name.clone());
                            }
                            resp.context_menu(|ui| {
                                for (txt, a) in [
                                    (tr("action.start"), Action::Start),
                                    (tr("action.stop"), Action::Stop),
                                    (tr("action.pause"), Action::Pause),
                                    (tr("action.resume"), Action::Resume),
                                    (tr("action.restart"), Action::Restart),
                                ] {
                                    if ui.add_enabled(can(s, a), egui::Button::new(txt)).clicked() {
                                        action = Some((s.name.clone(), a));
                                        ui.close_menu();
                                    }
                                }
                                ui.separator();
                                if ui.button(tr("menu.properties")).clicked() {
                                    open_props = Some(s.name.clone());
                                    ui.close_menu();
                                }
                            });
                        });
                    });

                if let Some(c) = new_sort {
                    if c == self.sort_col {
                        self.sort_asc = !self.sort_asc;
                    } else {
                        self.sort_col = c;
                        self.sort_asc = true;
                    }
                    self.dirty = true;
                }
            });

            if let Some(c) = clicked {
                self.selected = Some(c);
            }
            if let Some(n) = open_props {
                self.open_props(n);
            }
            self.show_props(ctx, &mut action);
            if open_settings {
                self.page = Page::Settings;
            }
            if filter_changed || scope_changed {
                self.dirty = true;
            }
            if do_reload {
                self.reload();
            }
            if do_export {
                self.export_csv();
            }
            if do_admin {
                App::relaunch_admin();
            }
            if let Some((n, Action::SetStart(StartKind::Disabled))) = &action {
                let n = n.clone();
                action = None;
                if !self.ask_disable(&n, false, false) {
                    action = Some((n, Action::SetStart(StartKind::Disabled)));
                }
            }
            if self.confirm.as_ref().map_or(false, |c| !c.from_props) {
                if let Some(mut c) = self.confirm.take() {
                    match confirm_dialog(ctx, &mut c) {
                        Some(true) => {
                            if c.dont_ask && !c.critical {
                                self.settings.confirm_disable = false;
                                self.settings.save();
                            }
                            action = Some((c.name.clone(), Action::SetStart(StartKind::Disabled)));
                        }
                        Some(false) => {}
                        None => self.confirm = Some(c),
                    }
                }
            }
            if let Some((n, a)) = action {
                self.run(n, a);
            }
        }
    }
}

#[cfg(windows)]
fn main() -> eframe::Result {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1150.0, 680.0])
        .with_min_inner_size([780.0, 420.0])
        .with_title("HyperServices");
    if let Some(i) = app::app_icon() {
        viewport = viewport.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("HyperServices", opts, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

#[cfg(not(windows))]
fn main() {}
