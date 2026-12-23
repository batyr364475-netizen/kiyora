//! Оконный интерфейс (eframe/egui). Логика берётся из библиотеки: аналитика, SQLite,
//! цикл сканирования. Здесь только отображение и действия пользователя.
use crate::analysis::Verdict;
use crate::parse::parse_money;
use crate::profit::{evaluate, Trade, MARKETPLACE_FEE_RATE};
use crate::scanner::{vehicle_recommendations, VehicleRecommendation};
use crate::settings::ScanKind;
use crate::scanner::{assess_identity, IngestReport};
use crate::settings::Settings;
use crate::storage::{ReviewItem, Store, StoredListing};
use crate::overlay::OverlayState;
use crate::worker::{self, FrameSource, PngSource, ScanEvent, ScanHandle, unix_now};
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use eframe::egui::{self, Color32, RichText, Sense, ViewportCommand};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Scanner,
    Marketplace,
    Calculator,
    History,
    Favorites,
    Settings,
}

const TABS: [(Tab, &str); 6] = [
    (Tab::Scanner, "Сканер"),
    (Tab::Marketplace, "Маркетплейс"),
    (Tab::Calculator, "Калькулятор"),
    (Tab::History, "История"),
    (Tab::Favorites, "Избранное"),
    (Tab::Settings, "Настройки"),
];

/// Строка вкладки «Маркетплейс» с вердиктом, рассчитанным по проверенным аналогам.
struct Row {
    listing: StoredListing,
    verdict: String,
    color: Color32,
    deviation: Option<f64>,
    samples: usize,
}

/// Группировка цифр пробелами: 11500000 → "11 500 000".
pub fn fmt_money(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Unix-время → «ДД.ММ.ГГГГ ЧЧ:ММ UTC» (алгоритм «civil from days»).
pub fn fmt_ts(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:02}.{:02}.{} {:02}:{:02} UTC", d, m, y, secs / 3600, (secs % 3600) / 60)
}

fn verdict_view(store: &Store, l: &StoredListing, now: i64) -> (String, Color32, Option<f64>, usize) {
    let usable = l.quality == "trusted" || l.quality == "manual";
    if !usable {
        return ("на проверку".into(), Color32::from_rgb(230, 200, 60), None, 0);
    }
    match assess_identity(store, &l.identity, l.price, now) {
        Ok(Some(a)) => {
            let (text, color) = match a.verdict {
                Verdict::Good => ("выгодно", Color32::from_rgb(90, 200, 110)),
                Verdict::Doubtful => ("сомнительно", Color32::from_rgb(230, 200, 60)),
                Verdict::Bad => ("невыгодно", Color32::from_rgb(230, 90, 90)),
            };
            (format!("{text}, ликвидность {}", a.liquidity.score), color, Some(a.deviation_percent), a.summary.count)
        }
        Ok(None) => ("мало данных".into(), Color32::GRAY, None, 0),
        Err(e) => (format!("ошибка БД: {e}"), Color32::RED, None, 0),
    }
}

pub struct App {
    overlay: OverlayState,
    /// Какое состояние уже передано окну (чтобы не слать команду каждый кадр).
    applied_passthrough: Option<bool>,
    /// Менеджер горячих клавиш живёт всё время работы: при drop клавиши снимаются.
    hotkeys: Option<GlobalHotKeyManager>,
    hotkey_ids: Option<(u32, u32)>,
    hotkey_status: String,
    settings: Settings,
    settings_path: PathBuf,
    store: Option<Store>,
    tab: Tab,
    scan: Option<ScanHandle>,
    scan_status: String,
    log: VecDeque<String>,
    last_report: Option<(i64, IngestReport)>,
    frame_path: String,
    rows: Vec<Row>,
    review: Vec<ReviewItem>,
    favorites: Vec<StoredListing>,
    favorite_ids: HashSet<u64>,
    last_refresh: Option<Instant>,
    filter: String,
    price_edits: HashMap<u64, String>,
    title_edits: HashMap<u64, String>,
    hist_id: String,
    history: Vec<(i64, u64)>,
    calc_buy: String,
    calc_sell: String,
    calc_result: String,
    market_kind: ScanKind,
    recs: Vec<VehicleRecommendation>,
    message: String,
}

impl App {
    pub fn new(settings: Settings, settings_path: PathBuf) -> Self {
        let store = match Store::open(&settings.db_path) {
            Ok(s) => Some(s),
            Err(_) => None,
        };
        let (hotkeys, hotkey_ids, hotkey_status) = register_hotkeys();
        let mut app = Self {
            overlay: OverlayState::Interactive,
            applied_passthrough: None,
            hotkeys,
            hotkey_ids,
            hotkey_status,
            frame_path: "screen.png".into(),
            settings,
            settings_path,
            store,
            tab: Tab::Scanner,
            scan: None,
            scan_status: "Не запущено".into(),
            log: VecDeque::new(),
            last_report: None,
            rows: Vec::new(),
            review: Vec::new(),
            favorites: Vec::new(),
            favorite_ids: HashSet::new(),
            last_refresh: None,
            filter: String::new(),
            price_edits: HashMap::new(),
            title_edits: HashMap::new(),
            hist_id: String::new(),
            history: Vec::new(),
            calc_buy: "280000".into(),
            calc_sell: "500000".into(),
            calc_result: String::new(),
            market_kind: ScanKind::Clothing,
            recs: Vec::new(),
            message: String::new(),
        };
        app.refresh();
        app
    }

    /// Обработка F8/F9 из глобального потока событий (работают и поверх игры).
    /// Если регистрация не удалась, используется запасной вариант: клавиши,
    /// нажатые при активном окне Overlay.
    fn poll_hotkeys(&mut self, ctx: &egui::Context) {
        let mut presses: Vec<u32> = Vec::new();
        if self.hotkeys.is_some() {
            while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                if ev.state == HotKeyState::Pressed {
                    presses.push(ev.id);
                }
            }
        } else {
            let (f8, f9) = (ctx.input(|i| i.key_pressed(egui::Key::F8)), ctx.input(|i| i.key_pressed(egui::Key::F9)));
            if f8 {
                presses.push(8);
            }
            if f9 {
                presses.push(9);
            }
        }
        let (id8, id9) = self.hotkey_ids.unwrap_or((8, 9));
        for id in presses {
            let before = self.overlay;
            if id == id8 {
                self.overlay = self.overlay.on_toggle_visible();
            } else if id == id9 {
                self.overlay = self.overlay.on_toggle_click_through();
            }
            if std::env::var_os("MF_DEBUG_OVERLAY").is_some() {
                eprintln!("[overlay] клавиша id={id}: {before:?} -> {:?}", self.overlay);
            }
        }
    }

    /// Передаёт окну режим прохождения мыши только при изменении состояния.
    fn apply_overlay_state(&mut self, ctx: &egui::Context) {
        let pass = self.overlay.mouse_passthrough();
        if self.applied_passthrough != Some(pass) {
            ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(pass));
            self.applied_passthrough = Some(pass);
        }
    }

    fn push_log(&mut self, line: String) {
        self.log.push_back(line);
        while self.log.len() > 200 {
            self.log.pop_front();
        }
    }

    /// Обычный режим — реальный экран. PNG используется только если в настройках
    /// задан файл отладки (поле «Отладка: PNG вместо экрана»).
    fn make_source(&self) -> Box<dyn FrameSource> {
        match self.settings.debug_frame_file.as_ref().filter(|p| !p.trim().is_empty()) {
            Some(path) => Box::new(PngSource { path: PathBuf::from(path) }),
            None => Box::new(worker::ScreenSource { monitor: self.settings.monitor }),
        }
    }

    fn start_scan(&mut self) {
        let source = self.make_source();
        self.scan = Some(worker::spawn(self.settings.clone(), source));
        self.scan_status = "Запуск...".into();
    }

    fn stop_scan(&mut self) {
        if let Some(h) = &self.scan {
            h.stop.store(true, Ordering::Relaxed);
        }
        self.scan_status = "Остановка...".into();
    }

    fn poll_scan(&mut self) {
        let events: Vec<ScanEvent> = match &self.scan {
            Some(h) => h.events.try_iter().collect(),
            None => Vec::new(),
        };
        let mut finished = false;
        for ev in events {
            match ev {
                ScanEvent::Started => {
                    self.scan_status = "Сканирование идёт".into();
                    self.push_log("запуск цикла".into());
                }
                ScanEvent::Cycle { at, report, panel_used } => {
                    self.push_log(format!(
                        "цикл: добавлено {}, обновлено {}, на проверку {}, панель {}",
                        report.inserted,
                        report.updated,
                        report.review,
                        if panel_used { "да" } else { "нет" }
                    ));
                    self.last_report = Some((at, report));
                    self.refresh();
                }
                ScanEvent::Failed(e) => self.push_log(format!("ошибка цикла: {e}")),
                ScanEvent::Stopped => finished = true,
            }
        }
        if finished {
            if let Some(h) = self.scan.take() {
                let _ = h.join.join();
            }
            self.scan_status = "Остановлено".into();
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        self.last_refresh = Some(Instant::now());
        let Some(store) = &self.store else { return };
        let now = unix_now();
        self.rows = store
            .all_listings(300)
            .unwrap_or_default()
            .into_iter()
            .map(|l| {
                let (verdict, color, deviation, samples) = verdict_view(store, &l, now);
                Row { listing: l, verdict, color, deviation, samples }
            })
            .collect();
        self.review = store.review_queue().unwrap_or_default();
        self.favorites = store.favorites().unwrap_or_default();
        self.favorite_ids = self.favorites.iter().map(|f| f.listing_id).collect();
        self.recs = vehicle_recommendations(store, &self.settings.rule, now).unwrap_or_default();
    }

    fn save_settings(&mut self) {
        match self.settings.save(&self.settings_path) {
            Ok(()) => {
                self.message = "Настройки сохранены. Интервал применится при следующем запуске сканирования.".into();
                match Store::open(&self.settings.db_path) {
                    Ok(s) => self.store = Some(s),
                    Err(e) => self.message = format!("БД не открыта: {e}"),
                }
                self.refresh();
            }
            Err(e) => self.message = format!("Не сохранено: {e}"),
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 32.0).max(40.0);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 22.0), Sense::drag());
            ui.painter().text(
                rect.left_center(),
                egui::Align2::LEFT_CENTER,
                "Majestic Flip",
                egui::FontId::proportional(14.0),
                Color32::WHITE,
            );
            if resp.dragged() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            if ui.button("✕").clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Скрыть (F8)").clicked() {
                self.overlay = self.overlay.on_toggle_visible();
            }
            if ui.button("Сквозной режим (F9)").clicked() {
                self.overlay = self.overlay.on_toggle_click_through();
            }
        });
        ui.label(RichText::new(self.overlay.label()).small());
        if !self.hotkey_status.is_empty() {
            ui.label(RichText::new(&self.hotkey_status).small().color(Color32::from_rgb(230, 200, 60)));
        }
        ui.horizontal_wrapped(|ui| {
            for (t, label) in TABS {
                if ui.selectable_label(self.tab == t, label).clicked() {
                    self.tab = t;
                }
            }
        });
    }

    fn tab_scanner(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(&self.scan_status).strong());
        ui.horizontal(|ui| {
            ui.label("Что сканировать:");
            let mut kind = self.settings.kind;
            ui.selectable_value(&mut kind, ScanKind::Clothing, "Одежда");
            ui.selectable_value(&mut kind, ScanKind::Vehicle, "Транспорт");
            if kind != self.settings.kind && self.scan.is_none() {
                self.settings.kind = kind;
            }
        });
        ui.horizontal(|ui| {
            if self.scan.is_some() {
                if ui.button("Остановить").clicked() {
                    self.stop_scan();
                }
            } else if ui.button("Запустить сканирование").clicked() {
                self.start_scan();
            }
            ui.label(format!("интервал {} с", self.settings.interval()));
        });

        if let Some((at, r)) = &self.last_report {
            ui.label(format!(
                "Последний цикл {}: добавлено {}, обновлено {}, изменилась цена {}, на проверку {}, отклонено {}",
                fmt_ts(*at),
                r.inserted,
                r.updated,
                r.price_changed,
                r.review,
                r.rejected.len()
            ));
        }
        ui.separator();
        ui.label("Журнал");
        egui::ScrollArea::vertical().id_source("log").max_height(110.0).show(ui, |ui| {
            for l in &self.log {
                ui.label(RichText::new(l).small());
            }
        });
        ui.separator();
        ui.label(RichText::new("Проверка: исправьте цену или название, либо исключите объявление").strong());
        let review = self.review.clone();
        let mut action: Option<(u64, &'static str)> = None;
        egui::ScrollArea::vertical().id_source("review").show(ui, |ui| {
            if review.is_empty() {
                ui.label("Очередь пуста");
            }
            for item in &review {
                ui.group(|ui| {
                    ui.label(format!("{} · {} · {}", item.listing_id, item.title, fmt_money(item.price)));
                    ui.label(RichText::new(&item.reasons).small().color(Color32::from_rgb(230, 200, 60)));
                    ui.horizontal(|ui| {
                        let p = self.price_edits.entry(item.listing_id).or_default();
                        ui.add(egui::TextEdit::singleline(p).hint_text("цена").desired_width(110.0));
                        if ui.button("Исправить цену").clicked() {
                            action = Some((item.listing_id, "price"));
                        }
                        let t = self.title_edits.entry(item.listing_id).or_default();
                        ui.add(egui::TextEdit::singleline(t).hint_text("название").desired_width(160.0));
                        if ui.button("Исправить название").clicked() {
                            action = Some((item.listing_id, "title"));
                        }
                        if ui.button("Исключить").clicked() {
                            action = Some((item.listing_id, "exclude"));
                        }
                    });
                });
            }
        });
        if let Some((id, what)) = action {
            self.apply_review(id, what);
        }
    }

    fn apply_review(&mut self, id: u64, what: &str) {
        let now = unix_now();
        let price_text = self.price_edits.get(&id).cloned().unwrap_or_default();
        let title_text = self.title_edits.get(&id).cloned().unwrap_or_default();
        let Some(store) = &self.store else { return };
        let result = match what {
            "price" => match parse_money(&price_text) {
                Some(p) => store.correct_price(id, p, now).map(|_| "цена исправлена".to_string()),
                None => Ok("цена не распознана: введите, например, 11 500 000".to_string()),
            },
            "title" if !title_text.trim().is_empty() => {
                store.correct_title(id, title_text.trim()).map(|_| "название исправлено".to_string())
            }
            "title" => Ok("введите название".to_string()),
            _ => store.set_excluded(id, true).map(|_| "объявление исключено".to_string()),
        };
        self.message = match result {
            Ok(m) => m,
            Err(e) => format!("ошибка БД: {e}"),
        };
        self.refresh();
    }

    fn tab_marketplace(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.market_kind, ScanKind::Clothing, "Одежда и аксессуары");
            ui.selectable_value(&mut self.market_kind, ScanKind::Vehicle, "Транспорт");
        });
        if self.market_kind == ScanKind::Vehicle {
            self.tab_vehicles(ui);
            return;
        }
        ui.horizontal(|ui| {
            ui.label("Фильтр по названию:");
            ui.text_edit_singleline(&mut self.filter);
        });
        ui.label(RichText::new("Вердикт считается только по проверенным объявлениям одинакового предмета (мин. 3 аналога).").small());
        let needle = self.filter.trim().to_lowercase();
        let mut toggle: Option<(u64, bool)> = None;
        egui::ScrollArea::vertical().id_source("market").show(ui, |ui| {
            egui::Grid::new("market_grid").striped(true).num_columns(6).show(ui, |ui| {
                ui.strong("Название");
                ui.strong("Цена");
                ui.strong("Вердикт");
                ui.strong("Отклонение");
                ui.strong("Аналогов");
                ui.strong("★");
                ui.end_row();
                for r in &self.rows {
                    if !needle.is_empty() && !r.listing.title.to_lowercase().contains(&needle) {
                        continue;
                    }
                    ui.label(&r.listing.title);
                    ui.label(fmt_money(r.listing.price));
                    ui.colored_label(r.color, &r.verdict);
                    ui.label(r.deviation.map(|d| format!("{d:+.1}%")).unwrap_or_else(|| "—".into()));
                    ui.label(r.samples.to_string());
                    let fav = self.favorite_ids.contains(&r.listing.listing_id);
                    if ui.button(if fav { "★" } else { "☆" }).clicked() {
                        toggle = Some((r.listing.listing_id, !fav));
                    }
                    ui.end_row();
                }
            });
        });
        if let Some((id, add)) = toggle {
            if let Some(store) = &self.store {
                let _ = if add { store.add_favorite(id, unix_now()) } else { store.remove_favorite(id) };
            }
            self.refresh();
        }
    }

    fn tab_vehicles(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(format!(
            "Рекомендации: двигатель {}, КПП {}, турбо {}, тормоза любые. Только автомобили с распознанным тюнингом.",
            self.settings.rule.engine, self.settings.rule.transmission, self.settings.rule.turbo
        )).small());
        egui::ScrollArea::vertical().id_source("veh").show(ui, |ui| {
            if self.recs.is_empty() {
                ui.label("Подходящих автомобилей пока нет. Откройте автомобиль в списке при работающем сканировании транспорта.");
            }
            for r in &self.recs {
                ui.group(|ui| {
                    ui.label(RichText::new(&r.listing.title).strong());
                    ui.label(format!("Цена лота: {} $", fmt_money(r.listing.price)));
                    ui.label(format!(
                        "Двигатель {} · Тормоза {} · КПП {} · Турбо {} · Прочее {}",
                        r.tuning.engine.map_or("?".into(), |v| v.to_string()),
                        r.tuning.brakes.map_or("?".into(), |v| v.to_string()),
                        r.tuning.transmission.map_or("?".into(), |v| v.to_string()),
                        r.tuning.turbo.map_or("?".into(), |v| v.to_string()),
                        r.tuning.other.map_or("?".into(), |v| v.to_string()),
                    ));
                });
            }
        });
    }

    fn tab_calculator(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("calc").num_columns(2).show(ui, |ui| {
            ui.label("Цена покупки, $");
            ui.text_edit_singleline(&mut self.calc_buy);
            ui.end_row();
            ui.label("Цена продажи, $");
            ui.text_edit_singleline(&mut self.calc_sell);
            ui.end_row();
            ui.label("Комиссия маркетплейса");
            ui.label(format!("{:.0}% от цены продажи (фиксировано)", MARKETPLACE_FEE_RATE * 100.0));
            ui.end_row();
        });
        if ui.button("Рассчитать").clicked() {
            let buy = self.calc_buy.replace([' ', '\u{a0}'], "").parse::<u64>();
            let sell = self.calc_sell.replace([' ', '\u{a0}'], "").parse::<u64>();
            self.calc_result = match (buy, sell) {
                (Ok(b), Ok(s)) => match evaluate(&Trade::marketplace(b, s)) {
                    Ok(r) => format!(
                        "Цена покупки: {} $\nЦена продажи: {} $\nКомиссия (3%): {:.0} $\nЧистая прибыль: {:.0} $\nROI: {:.1}%\nБезубыточная цена продажи: {:.0} $",
                        fmt_money(b),
                        fmt_money(s),
                        r.fee,
                        r.net_profit,
                        r.roi_percent,
                        r.breakeven_sell
                    ),
                    Err(e) => e.to_string(),
                },
                _ => "Введите целые суммы в долларах, например 280000".to_string(),
            };
        }
        ui.label(&self.calc_result);
    }

    fn tab_history(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("ID объявления:");
            ui.text_edit_singleline(&mut self.hist_id);
            if ui.button("Показать").clicked() {
                if let (Some(store), Ok(id)) = (&self.store, self.hist_id.trim().parse::<u64>()) {
                    self.history = store.price_history(id).unwrap_or_default();
                }
            }
        });
        ui.label(RichText::new("Время по UTC. Записи появляются при первом обнаружении и при изменении цены.").small());
        egui::ScrollArea::vertical().id_source("hist").show(ui, |ui| {
            for (ts, price) in self.history.iter().rev() {
                ui.label(format!("{}   {} $", fmt_ts(*ts), fmt_money(*price)));
            }
        });
    }

    fn tab_favorites(&mut self, ui: &mut egui::Ui) {
        let favs = self.favorites.clone();
        let mut remove: Option<u64> = None;
        if favs.is_empty() {
            ui.label("Избранных объявлений нет. Добавьте их звёздочкой во вкладке «Маркетплейс».");
        }
        egui::ScrollArea::vertical().id_source("favs").show(ui, |ui| {
            for f in &favs {
                ui.horizontal(|ui| {
                    ui.label(format!("{} · {} · {} $", f.listing_id, f.title, fmt_money(f.price)));
                    if ui.button("Убрать").clicked() {
                        remove = Some(f.listing_id);
                    }
                });
            }
        });
        if let Some(id) = remove {
            if let Some(store) = &self.store {
                let _ = store.remove_favorite(id);
            }
            self.refresh();
        }
    }

    fn tab_settings(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("settings").num_columns(2).show(ui, |ui| {
            ui.label("Интервал сканирования, с (30–60)");
            ui.add(egui::DragValue::new(&mut self.settings.interval_secs).clamp_range(30..=60));
            ui.end_row();
            ui.label("Строк таблицы на экране");
            ui.add(egui::DragValue::new(&mut self.settings.rows).clamp_range(1..=9));
            ui.end_row();
            ui.label("Файл базы данных");
            ui.text_edit_singleline(&mut self.settings.db_path);
            ui.end_row();
            ui.label("Путь к tesseract");
            ui.text_edit_singleline(&mut self.settings.tesseract);
            ui.end_row();
            ui.label("Папка tessdata (пусто — TESSDATA_PREFIX)");
            let mut td = self.settings.tessdata.clone().unwrap_or_default();
            if ui.text_edit_singleline(&mut td).changed() {
                self.settings.tessdata = Some(td);
            }
            ui.end_row();
            ui.label("Монитор (0 — основной)");
            ui.add(egui::DragValue::new(&mut self.settings.monitor).clamp_range(0..=7));
            ui.end_row();
            ui.label("Отладка: PNG вместо экрана (пусто — обычный режим)");
            let mut dbg = self.settings.debug_frame_file.clone().unwrap_or_default();
            if ui.text_edit_singleline(&mut dbg).changed() {
                self.settings.debug_frame_file = if dbg.trim().is_empty() { None } else { Some(dbg) };
            }
            ui.end_row();
            ui.label("Правило: двигатель (ур.)");
            ui.add(egui::DragValue::new(&mut self.settings.rule.engine).clamp_range(0..=9));
            ui.end_row();
            ui.label("Правило: КПП (ур.)");
            ui.add(egui::DragValue::new(&mut self.settings.rule.transmission).clamp_range(0..=9));
            ui.end_row();
            ui.label("Правило: турбо (ур.)");
            ui.add(egui::DragValue::new(&mut self.settings.rule.turbo).clamp_range(0..=9));
            ui.end_row();
        });
        ui.label(RichText::new("Тормоза в правило не входят: любой уровень допустим.").small());
        if ui.button("Сохранить").clicked() {
            self.save_settings();
        }
        ui.label(&self.message);
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_hotkeys(ctx);
        self.apply_overlay_state(ctx);
        self.poll_scan();
        if self.last_refresh.map_or(true, |t| t.elapsed() > Duration::from_secs(2)) {
            self.refresh();
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        if !self.overlay.draws_ui() {
            // Скрыт: ничего не рисуем, окно пропускает мышь (см. apply_overlay_state).
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |_| {});
            return;
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgba_unmultiplied(20, 20, 24, 225))
                    .rounding(8.0)
                    .inner_margin(8.0),
            )
            .show(ctx, |ui| {
                self.top_bar(ui, ctx);
                ui.separator();
                match self.tab {
                    Tab::Scanner => self.tab_scanner(ui),
                    Tab::Marketplace => self.tab_marketplace(ui),
                    Tab::Calculator => self.tab_calculator(ui),
                    Tab::History => self.tab_history(ui),
                    Tab::Favorites => self.tab_favorites(ui),
                    Tab::Settings => self.tab_settings(ui),
                }
            });
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}

/// Регистрирует F8 и F9 один раз. Ошибку возвращает текстом, приложение продолжает работать.
fn register_hotkeys() -> (Option<GlobalHotKeyManager>, Option<(u32, u32)>, String) {
    let manager = match GlobalHotKeyManager::new() {
        Ok(m) => m,
        Err(e) => return (None, None, format!("горячие клавиши недоступны: {e}")),
    };
    let f8 = HotKey::new(None, Code::F8);
    let f9 = HotKey::new(None, Code::F9);
    let mut errors = Vec::new();
    if let Err(e) = manager.register(f8) {
        errors.push(format!("F8 не зарегистрирована ({e}), клавиша может быть занята другой программой"));
    }
    if let Err(e) = manager.register(f9) {
        errors.push(format!("F9 не зарегистрирована ({e})"));
    }
    if errors.is_empty() {
        (Some(manager), Some((f8.id(), f9.id())), String::new())
    } else {
        // Менеджер оставляем: зарегистрированная часть клавиш продолжает работать.
        (Some(manager), Some((f8.id(), f9.id())), errors.join("; "))
    }
}

/// Окно поверх игры: без рамки, прозрачный фон, поверх других окон, с изменяемым размером.
pub fn run(settings: Settings, settings_path: PathBuf) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 720.0])
            .with_min_inner_size([420.0, 320.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_resizable(true),
        ..Default::default()
    };
    eframe::run_native(
        "Majestic Flip",
        options,
        Box::new(move |_cc| Box::new(App::new(settings, settings_path))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_grouping() {
        assert_eq!(fmt_money(11_500_000), "11 500 000");
        assert_eq!(fmt_money(500), "500");
        assert_eq!(fmt_money(1000), "1 000");
    }

    #[test]
    fn timestamp_formatting() {
        assert_eq!(fmt_ts(0), "01.01.1970 00:00 UTC");
        assert_eq!(fmt_ts(1_798_027_551), "23.12.2026 12:05 UTC");
    }
}
