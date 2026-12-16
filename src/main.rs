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
    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1150.0, 680.0])
            .with_title("Services"),
        ..Default::default()
    };
    eframe::run_native("Services", opts, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

#[cfg(not(windows))]
fn main() {}
