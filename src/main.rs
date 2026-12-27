#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("services-rs ne fonctionne que sous Windows.");

#[cfg(windows)]
mod scm;

#[cfg(windows)]
mod app {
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
            1 => "Arrêté",
            4 => "En cours d’exécution",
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
        fn label(self) -> &'static str {
            match self {
                Action::Start => "Démarrage",
                Action::Stop => "Arrêt",
                Action::Pause => "Suspension",
                Action::Resume => "Reprise",
                Action::Restart => "Redémarrage",
                Action::SetStart(_) => "Modification du type de démarrage",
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

    fn load_copy_icon(ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let img = image::load_from_memory(include_bytes!("../icon/copy.png")).ok()?.into_rgba8();
        let (w, h) = img.dimensions();
        let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
        Some(ctx.load_texture("copy_icon", ci, egui::TextureOptions::LINEAR))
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
        copy_tex: Option<egui::TextureHandle>,
        tx: Sender<Msg>,
        rx: Receiver<Msg>,
        ctx: egui::Context,
    }

    const HEADERS: [&str; 5] = ["Nom", "Description", "État", "Type de démarrage", "Ouvrir une session en tant que"];

    impl App {
        pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
            // Texte non sélectionnable : un clic sur un libellé sélectionne la ligne du service.
            cc.egui_ctx.style_mut(|s| s.interaction.selectable_labels = false);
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
                copy_tex: None,
                tx: tx.clone(),
                rx,
                ctx: cc.egui_ctx.clone(),
            };
            app.reload();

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
            self.status = format!("{} de « {} »…", action.label(), name);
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
                let _ = tx.send(Msg::Done { label: format!("{} de « {} »", action.label(), name), res });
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

        fn apply_props(&mut self, close: bool) {
            let Some(d) = self.props.as_mut() else { return };
            if !d.cur.local_system {
                if d.cur.account.trim().is_empty() {
                    d.error = "Indiquez le nom du compte.".into();
                    return;
                }
                if d.password != d.confirm {
                    d.error = "Les mots de passe ne correspondent pas.".into();
                    return;
                }
            }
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
            self.status = format!("Démarrage de « {name} »…");
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let res = scm::start_args(&name, &args);
                let _ = tx.send(Msg::Done { label: format!("Démarrage de « {name} »"), res });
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
            if self.copy_tex.is_none() {
                self.copy_tex = load_copy_icon(ctx);
            }
            let copy_tex = self.copy_tex.clone();
            let mut did_copy = false;
            let copied_recent = dlg.copied_at.map_or(false, |t| t.elapsed().as_secs_f32() < 1.5);

            let mut close = false;
            let mut apply: Option<bool> = None;
            let mut start_args = false;
            let mut want_sig = false;

            let shown = if dlg.cur.display.is_empty() { dlg.name.clone() } else { dlg.cur.display.clone() };
            let title = format!("Propriétés de {shown} (Ordinateur local)");

            let mut builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size([540.0, 560.0])
                .with_min_inner_size([480.0, 380.0]);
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
                        if ui.add_enabled(dirty, egui::Button::new("Appliquer")).clicked() {
                            apply = Some(false);
                        }
                        if ui.button("Annuler").clicked() {
                            close = true;
                        }
                        if ui.add_enabled(dlg.loaded && !dlg.applying, egui::Button::new("OK")).clicked() {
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
                    ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                    ui.spacing_mut().button_padding = egui::vec2(10.0, 4.0);
                    if dlg.tab == 4 && dlg.loaded && dlg.sig.is_none() && !dlg.sig_loading {
                        want_sig = true;
                    }
                    ui.horizontal(|ui| {
                        for (i, t) in ["Général", "Connexion", "Récupération", "Dépendances", "Signatures numériques"].iter().enumerate() {
                            ui.selectable_value(&mut dlg.tab, i, *t);
                        }
                    });
                    ui.separator();

                    if !dlg.loaded {
                        if dlg.error.is_empty() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Chargement…");
                            });
                        }
                    } else {
                        match dlg.tab {
                            0 => {
                                egui::Grid::new("g_general").num_columns(2).spacing([20.0, 16.0]).show(ui, |ui| {
                                    ui.label("Nom du service :");
                                    ui.label(&dlg.cur.name);
                                    ui.end_row();
                                    ui.label("Nom complet :");
                                    ui.label(&dlg.cur.display);
                                    ui.end_row();
                                    ui.label("Description :");
                                    egui::ScrollArea::vertical().id_salt("desc").max_height(96.0).show(ui, |ui| {
                                        ui.add(egui::Label::new(&dlg.cur.description).wrap());
                                    });
                                    ui.end_row();
                                });
                                ui.add_space(10.0);
                                ui.label("Chemin d’accès des fichiers exécutables :");
                                ui.add(egui::Label::new(egui::RichText::new(&dlg.cur.path).size(13.0)).wrap());
                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    ui.label("Type de démarrage :");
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
                                    ui.label("État du service :");
                                    ui.strong(svc.as_ref().map_or("", |s| full_state(s.state)));
                                });
                                ui.horizontal(|ui| {
                                    for (txt, a) in [
                                        ("Démarrer", Action::Start),
                                        ("Arrêter", Action::Stop),
                                        ("Suspendre", Action::Pause),
                                        ("Reprendre", Action::Resume),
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
                                ui.label("Vous pouvez spécifier les paramètres qui s’appliquent au démarrage du service.");
                                ui.horizontal(|ui| {
                                    ui.label("Paramètres de démarrage :");
                                    ui.add(egui::TextEdit::singleline(&mut dlg.args).desired_width(f32::INFINITY));
                                });
                            }
                            1 => {
                                ui.label("Ouvrir une session en tant que :");
                                ui.add_space(4.0);
                                if ui.radio(dlg.cur.local_system, "Compte système local").clicked() {
                                    dlg.cur.local_system = true;
                                }
                                ui.indent("ind", |ui| {
                                    let en = dlg.cur.local_system;
                                    ui.add_enabled(
                                        en,
                                        egui::Checkbox::new(&mut dlg.cur.interactive, "Autoriser le service à interagir avec le Bureau"),
                                    );
                                });
                                if ui.radio(!dlg.cur.local_system, "Ce compte :").clicked() {
                                    dlg.cur.local_system = false;
                                }
                                let en = !dlg.cur.local_system;
                                ui.add_enabled_ui(en, |ui| {
                                    ui.indent("ind2", |ui| {
                                        egui::Grid::new("g_acc").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                                            ui.label("Compte :");
                                            ui.add(egui::TextEdit::singleline(&mut dlg.cur.account).desired_width(220.0));
                                            ui.end_row();
                                            ui.label("Mot de passe :");
                                            ui.add(egui::TextEdit::singleline(&mut dlg.password).password(true).desired_width(220.0));
                                            ui.end_row();
                                            ui.label("Confirmer le mot de passe :");
                                            ui.add(egui::TextEdit::singleline(&mut dlg.confirm).password(true).desired_width(220.0));
                                            ui.end_row();
                                        });
                                    });
                                });
                            }
                            2 => {
                                ui.label("Sélectionnez la réponse de l’ordinateur en cas de défaillance de ce service.");
                                ui.add_space(4.0);
                                let opts = [
                                    (0u32, "Ne rien faire"),
                                    (1, "Redémarrer le service"),
                                    (2, "Redémarrer l’ordinateur"),
                                    (3, "Exécuter un programme"),
                                ];
                                egui::Grid::new("g_rec").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                                    for (i, lbl) in ["Première défaillance :", "Deuxième défaillance :", "Défaillances suivantes :"].iter().enumerate() {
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
                                    ui.label("Réinitialiser le compteur de défaillances après :");
                                    ui.horizontal(|ui| {
                                        ui.add(egui::DragValue::new(&mut dlg.cur.recovery.reset_days).range(0..=9999));
                                        ui.label("jours");
                                    });
                                    ui.end_row();
                                    ui.label("Redémarrer le service après :");
                                    ui.horizontal(|ui| {
                                        ui.add(egui::DragValue::new(&mut dlg.cur.recovery.restart_minutes).range(0..=9999));
                                        ui.label("minutes");
                                    });
                                    ui.end_row();
                                });
                                ui.add_space(6.0);
                                ui.checkbox(&mut dlg.cur.recovery.on_non_crash, "Activer les actions en cas d’arrêt avec erreur.");
                                ui.add_space(6.0);
                                let prog = dlg.cur.recovery.actions.iter().any(|&a| a == 3);
                                ui.add_enabled_ui(prog, |ui| {
                                    ui.group(|ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label("Exécuter un programme");
                                        egui::Grid::new("g_prog").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                                            ui.label("Programme :");
                                            ui.add(egui::TextEdit::singleline(&mut dlg.cur.recovery.program).desired_width(260.0));
                                            ui.end_row();
                                            ui.label("Paramètres de ligne de commande :");
                                            ui.add(egui::TextEdit::singleline(&mut dlg.cur.recovery.params).desired_width(260.0));
                                            ui.end_row();
                                        });
                                        ui.checkbox(&mut dlg.cur.recovery.append_fail, "Placer le nombre d’erreurs en fin de ligne de commande (/fail=%1%)");
                                    });
                                });
                            }
                            4 => {
                                match &dlg.sig {
                                    None => {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label("Vérification de la signature…");
                                        });
                                    }
                                    Some(Err(e)) => {
                                        ui.colored_label(Color32::from_rgb(200, 40, 40), e);
                                    }
                                    Some(Ok(rows)) => {
                                        let green = Color32::from_rgb(46, 170, 80);
                                        let red = Color32::from_rgb(220, 70, 70);
                                        ui.label("Signature numérique du fichier qui fait tourner ce service :");
                                        ui.add_space(6.0);
                                        egui::Grid::new("g_sig").num_columns(2).spacing([20.0, 14.0]).show(ui, |ui| {
                                            for (k, v) in rows {
                                                ui.label(format!("{k} :"));
                                                if k == "État" {
                                                    let col = if v.starts_with("Signature valide") { green } else { red };
                                                    ui.add(egui::Label::new(egui::RichText::new(v).strong().color(col)).wrap());
                                                } else if k == "Empreinte" {
                                                    ui.horizontal(|ui| {
                                                        ui.add(egui::Label::new(egui::RichText::new(v).monospace().size(12.5)).wrap());
                                                        let clicked = match &copy_tex {
                                                            Some(t) => ui
                                                                .add(egui::ImageButton::new(
                                                                    egui::Image::new(t).fit_to_exact_size(egui::vec2(16.0, 16.0)),
                                                                ))
                                                                .on_hover_text("Copier l’empreinte")
                                                                .clicked(),
                                                            None => ui.small_button("Copier").clicked(),
                                                        };
                                                        if clicked {
                                                            ui.ctx().copy_text(v.clone());
                                                            did_copy = true;
                                                        }
                                                        if copied_recent {
                                                            ui.weak("Copié");
                                                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
                                                        }
                                                    });
                                                } else {
                                                    ui.add(egui::Label::new(v).wrap());
                                                }
                                                ui.end_row();
                                            }
                                        });
                                        if rows.iter().any(|(k, _)| k.starts_with("Certificat")) {
                                            ui.add_space(4.0);
                                            ui.weak("Les dates « Certificat valide… » concernent le certificat du signataire, pas la signature : une signature horodatée reste valide après l’expiration du certificat.");
                                        }
                                    }
                                }
                            }
                            _ => {
                                ui.label("Certains services dépendent d’autres services, pilotes système ou groupes d’ordre de chargement. Si un composant système est arrêté ou ne fonctionne pas correctement, les services dépendants peuvent être affectés.");
                                let st = svc.as_ref().map_or(0, |s| s.state);
                                ui.horizontal(|ui| {
                                    dot(ui, state_color(st, true));
                                    ui.strong(&shown);
                                    ui.label(egui::RichText::new(format!("— {}", full_state(st))).color(state_color(st, true)));
                                });
                                ui.horizontal(|ui| {
                                    ui.weak("Légende des pastilles :");
                                    for (c, t) in [
                                        (state_color(4, true), "en cours"),
                                        (state_color(1, true), "arrêté"),
                                        (state_color(7, true), "suspendu"),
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
                                ui.label("Ce service dépend des composants suivants :");
                                let o1 = egui::ScrollArea::vertical().id_salt("deps").max_height(m1).auto_shrink([false, true]).show(ui, |ui| {
                                    if dlg.deps.is_empty() {
                                        ui.weak("<Pas de dépendances>");
                                    }
                                    draw_tree(ui, &dlg.deps, &info, &format!("d/{}", dlg.name));
                                });
                                ui.add_space(6.0);
                                ui.label("Les composants suivants dépendent de ce service :");
                                let o2 = egui::ScrollArea::vertical().id_salt("depn").max_height(m2).auto_shrink([false, true]).show(ui, |ui| {
                                    if dlg.dependents.is_empty() {
                                        ui.weak("<Pas de dépendances>");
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
            if let Some(c) = apply {
                self.apply_props(c);
            }
        }

        fn pump(&mut self) {
            while let Ok(m) = self.rx.try_recv() {
                match m {
                    Msg::Loaded(r) => {
                        self.loading = false;
                        match r {
                            Ok(v) => {
                                self.status = format!("{} services", v.len());
                                self.services = v;
                                self.dirty = true;
                            }
                            Err(e) => self.status = e,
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
                            Ok(()) => "Propriétés appliquées.".into(),
                            Err(e) => format!("Modification impossible : {e}"),
                        };
                        self.loading = false;
                        self.reload();
                    }
                    Msg::Done { label, res } => {
                        self.busy = false;
                        self.status = match res {
                            Ok(()) => format!("{label} : terminé."),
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
            let mut v: Vec<usize> = (0..self.services.len())
                .filter(|&i| f.is_empty() || self.services[i].key.contains(&f))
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
                    _ => x.display_lc.cmp(&y.display_lc),
                };
                if self.sort_asc { o } else { o.reverse() }
            });
            self.view = v;
            self.dirty = false;
        }

        fn export_csv(&mut self) {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name("services.csv")
                .save_file()
            else {
                return;
            };
            let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            let mut out = String::from("\u{feff}Nom;Nom du service;Description;État;Type de démarrage;Compte;Chemin\r\n");
            for &i in &self.view {
                let s = &self.services[i];
                out.push_str(&format!(
                    "{};{};{};{};{};{};{}\r\n",
                    q(&s.display),
                    q(&s.name),
                    q(&s.description),
                    q(scm::state_label(s.state)),
                    q(s.start_label()),
                    q(&s.account),
                    q(&s.path)
                ));
            }
            self.status = match std::fs::write(&path, out) {
                Ok(()) => format!("Liste exportée : {}", path.display()),
                Err(e) => format!("Export impossible : {e}"),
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

    #[derive(Clone, Copy)]
    enum Icon {
        Refresh,
        Notebook,
        Shield,
    }

    /// Bouton avec une icône dessinée en couleur (egui n'affiche pas les emoji en couleur).
    fn icon_button(ui: &mut egui::Ui, icon: Icon, tip: &str) -> egui::Response {
        use egui::{pos2, vec2, Color32, Shape, Stroke};

        let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 26.0), egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let v = ui.style().interact(&resp);
            ui.painter().rect(rect, 4.0, v.weak_bg_fill, v.bg_stroke);
            let r = egui::Rect::from_center_size(rect.center(), vec2(18.0, 18.0));
            let p = |x: f32, y: f32| pos2(r.min.x + x * r.width(), r.min.y + y * r.height());
            let painter = ui.painter();
            match icon {
                Icon::Refresh => {
                    let green = Color32::from_rgb(46, 160, 67);
                    let c = r.center();
                    let rad = r.width() * 0.38;
                    let (a0, a1) = (-1.0f32, 4.4f32);
                    let pts: Vec<_> = (0..=28)
                        .map(|i| {
                            let a = a0 + (a1 - a0) * i as f32 / 28.0;
                            c + vec2(a.cos(), a.sin()) * rad
                        })
                        .collect();
                    painter.add(Shape::line(pts, Stroke::new(2.4, green)));
                    // pointe de flèche à la fin de l'arc
                    let end = c + vec2(a1.cos(), a1.sin()) * rad;
                    let t = vec2(-a1.sin(), a1.cos());
                    let n = vec2(a1.cos(), a1.sin());
                    painter.add(Shape::convex_polygon(
                        vec![end + t * 6.0, end + n * 4.5, end - n * 4.5],
                        green,
                        Stroke::NONE,
                    ));
                }
                Icon::Notebook => {
                    let body = egui::Rect::from_min_max(p(0.22, 0.04), p(0.88, 0.96));
                    painter.rect_filled(body, 2.0, Color32::from_rgb(52, 120, 220));
                    for y in [0.28, 0.5, 0.72] {
                        painter.line_segment([p(0.42, y), p(0.74, y)], Stroke::new(1.4, Color32::WHITE));
                    }
                    for y in [0.16, 0.38, 0.62, 0.84] {
                        painter.circle(p(0.22, y), 2.2, Color32::from_rgb(250, 200, 60), Stroke::new(1.0, Color32::from_gray(90)));
                    }
                }
                Icon::Shield => {
                    // Bouclier UAC : quatre quartiers bleu / jaune.
                    let blue = Color32::from_rgb(0, 120, 215);
                    let yellow = Color32::from_rgb(255, 185, 0);
                    let gap = Stroke::new(1.0, ui.visuals().panel_fill);
                    let quad = |pts: Vec<egui::Pos2>, col: Color32| Shape::convex_polygon(pts, col, gap);
                    painter.add(quad(vec![p(0.08, 0.12), p(0.5, 0.0), p(0.5, 0.5), p(0.08, 0.5)], blue));
                    painter.add(quad(vec![p(0.5, 0.0), p(0.92, 0.12), p(0.92, 0.5), p(0.5, 0.5)], yellow));
                    painter.add(quad(vec![p(0.08, 0.5), p(0.5, 0.5), p(0.5, 1.0)], yellow));
                    painter.add(quad(vec![p(0.5, 0.5), p(0.92, 0.5), p(0.5, 1.0)], blue));
                }
            }
        }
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
        for (i, n) in nodes.iter().enumerate() {
            let known = info.get(&n.name.to_lowercase());
            let (label, color) = if n.is_group {
                (format!("Groupe : {}", n.name), state_color(0, false))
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

            let mut action: Option<(String, Action)> = None;
            let mut do_reload = false;
            let mut do_export = false;
            let mut do_admin = false;
            let mut open_props: Option<String> = None;
            let mut filter_changed = false;

            let sel: Option<ServiceInfo> = self
                .selected
                .as_ref()
                .and_then(|n| self.services.iter().find(|s| &s.name == n).cloned());

            egui::TopBottomPanel::top("bar").show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if icon_button(ui, Icon::Refresh, "Actualiser").clicked() {
                        do_reload = true;
                    }
                    if icon_button(ui, Icon::Notebook, "Exporter la liste…").clicked() {
                        do_export = true;
                    }
                    if icon_button(ui, Icon::Shield, "Relancer en administrateur").clicked() {
                        do_admin = true;
                    }
                    ui.separator();
                    ui.label("🔍");
                    if ui
                        .add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filtrer…").desired_width(220.0))
                        .changed()
                    {
                        filter_changed = true;
                    }
                });
            });

            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if self.busy || self.loading {
                        ui.spinner();
                    }
                    ui.label(format!("{}   |   {} affichés", self.status, self.view.len()));
                });
            });

            egui::TopBottomPanel::bottom("details").resizable(false).show(ctx, |ui| {
                ui.add_space(4.0);
                match &sel {
                    None => {
                        ui.label("Sélectionnez un élément pour obtenir une description.");
                    }
                    Some(s) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&s.display);
                            ui.label(format!("({})", s.name));
                        });
                        ui.label(&s.description);
                        ui.small(&s.path);
                        ui.horizontal(|ui| {
                            ui.label("Type de démarrage :");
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
                    .column(Column::remainder().clip(true))
                    .header(24.0, |mut h| {
                        for (i, t) in HEADERS.iter().enumerate() {
                            h.col(|ui| {
                                let arrow = if i == self.sort_col {
                                    if self.sort_asc { " ▲" } else { " ▼" }
                                } else {
                                    ""
                                };
                                if ui.add(egui::Label::new(egui::RichText::new(format!("{t}{arrow}")).strong()).sense(egui::Sense::click())).clicked() {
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
                            let resp = row.response();
                            if resp.clicked() || resp.secondary_clicked() {
                                clicked = Some(s.name.clone());
                            }
                            if resp.double_clicked() {
                                open_props = Some(s.name.clone());
                            }
                            resp.context_menu(|ui| {
                                for (txt, a) in [
                                    ("Démarrer", Action::Start),
                                    ("Arrêter", Action::Stop),
                                    ("Suspendre", Action::Pause),
                                    ("Reprendre", Action::Resume),
                                    ("Redémarrer", Action::Restart),
                                ] {
                                    if ui.add_enabled(can(s, a), egui::Button::new(txt)).clicked() {
                                        action = Some((s.name.clone(), a));
                                        ui.close_menu();
                                    }
                                }
                                ui.separator();
                                if ui.button("Propriétés").clicked() {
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
            if filter_changed {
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
        .with_title("Services");
    if let Some(i) = app::app_icon() {
        viewport = viewport.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("Services", opts, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

#[cfg(not(windows))]
fn main() {}
